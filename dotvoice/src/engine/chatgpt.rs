//! Движок ChatGPT Voice через веб-сессию подписки (WebRTC).
//!
//! Схема (как у Alisa 0.3.11 voice_call.hpp:240-390 и codex-voice):
//! 1. PeerConnection: STUN stun.l.google.com:19302, аудио sendrecv Opus PT 111
//!    "minptime=10;useinbandfec=1", DataChannel "oai-events" negotiated id 0.
//! 2. Ждём полного сбора ICE (до 12 с), отправляем offer через signaling::exchange.
//! 3. Ставим answer, ждём открытия DataChannel (до 20 с).
//! 4. Микрофон 16 kHz -> Opus 16 kHz mono VOIP 32 kbps, кадры 20 мс.
//! 5. Входящий Opus -> 48 kHz mono -> контроллеру.
//!
//! НЕ СДЕЛАНО (см. ROADMAP): джиттер-буфер (Alisa использует WebRTC NetEq),
//! маскировка потерь кроме FEC, продление токена посреди звонка.

use super::{CallParams, Command, EngineIo};
use crate::auth::{Auth, AuthKind};
use crate::events::{self, DcEvent};
use crate::proto::ServerMsg;
use crate::signaling::{self, SessionOptions};
use anyhow::{Context, Result, anyhow};
use audiopus::coder::{Decoder, Encoder};
use audiopus::{Application, Bitrate, Channels, SampleRate};
use bytes::Bytes;
use rtc::media::Sample;
use rtc::media_stream::MediaStreamTrack;
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
    RtpCodecKind,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use webrtc::data_channel::{DataChannelEvent, RTCDataChannelInit};
use webrtc::media_stream::track_local::TrackLocal;
use webrtc::media_stream::track_local::static_sample::TrackLocalStaticSample;
use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};
use webrtc::peer_connection::{
    MediaEngine, PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler,
    RTCConfigurationBuilder, RTCIceGatheringState, RTCIceServer, RTCPeerConnectionState,
    RTCSessionDescription, Registry, register_default_interceptors,
};

const OPUS_PT: u8 = 111;
const ICE_GATHER_TIMEOUT: Duration = Duration::from_secs(12);
const DC_OPEN_TIMEOUT: Duration = Duration::from_secs(20);
const MIC_FRAME: usize = 320; // 20 мс при 16 kHz

#[derive(Debug, Clone)]
pub struct ChatGptConfig {
    pub auth_kind: AuthKind,
    pub auth_path: PathBuf,
    pub session: SessionOptions,
    pub stun: String,
    /// Режим ChatGPT Dot: "<account_id>~<dot_id>". None = основной ассистент.
    pub dot_id: Option<String>,
}

fn opus_codec() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: "audio/opus".to_owned(),
        clock_rate: 48_000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
        rtcp_feedback: vec![],
    }
}

struct Handler {
    gather_tx: mpsc::UnboundedSender<()>,
    state_tx: mpsc::UnboundedSender<RTCPeerConnectionState>,
    track_tx: mpsc::UnboundedSender<Arc<dyn TrackRemote>>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_gathering_state_change(&self, state: RTCIceGatheringState) {
        if state == RTCIceGatheringState::Complete {
            let _ = self.gather_tx.send(());
        }
    }
    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.state_tx.send(state);
    }
    async fn on_track(&self, track: Arc<dyn TrackRemote>) {
        let _ = self.track_tx.send(track);
    }
}

/// Готовый к offer PeerConnection с микрофонной дорожкой и DataChannel.
pub struct Peer {
    pc: Box<dyn PeerConnection>,
    mic_track: Arc<TrackLocalStaticSample>,
    sender: Arc<dyn webrtc::rtp_transceiver::RtpSender>,
    dc: Arc<dyn webrtc::data_channel::DataChannel>,
    ssrc: u32,
    gather_rx: mpsc::UnboundedReceiver<()>,
    state_rx: mpsc::UnboundedReceiver<RTCPeerConnectionState>,
    track_rx: mpsc::UnboundedReceiver<Arc<dyn TrackRemote>>,
}

impl Peer {
    pub async fn new(stun: &str) -> Result<Self> {
        let mut media = MediaEngine::default();
        media.register_codec(
            RTCRtpCodecParameters {
                rtp_codec: opus_codec(),
                payload_type: OPUS_PT,
            },
            RtpCodecKind::Audio,
        )?;
        let registry = register_default_interceptors(Registry::new(), &mut media)?;
        let config = RTCConfigurationBuilder::new()
            .with_ice_servers(vec![RTCIceServer {
                urls: vec![stun.to_string()],
                ..Default::default()
            }])
            .build();
        let (gather_tx, gather_rx) = mpsc::unbounded_channel();
        let (state_tx, state_rx) = mpsc::unbounded_channel();
        let (track_tx, track_rx) = mpsc::unbounded_channel();
        let runtime =
            webrtc::runtime::default_runtime().ok_or_else(|| anyhow!("no webrtc runtime"))?;
        let pc = PeerConnectionBuilder::new()
            .with_configuration(config)
            .with_media_engine(media)
            .with_interceptor_registry(registry)
            .with_handler(Arc::new(Handler {
                gather_tx,
                state_tx,
                track_tx,
            }))
            .with_runtime(runtime)
            .with_udp_addrs(vec!["0.0.0.0:0".to_string()])
            .build()
            .await?;
        let ssrc: u32 = rand::random();
        let mic_track = Arc::new(TrackLocalStaticSample::new(
            Instant::now(),
            MediaStreamTrack::new(
                "dotvoice".to_owned(),
                "dotvoice-mic".to_owned(),
                "dotvoice-mic".to_owned(),
                RtpCodecKind::Audio,
                vec![RTCRtpEncodingParameters {
                    rtp_coding_parameters: RTCRtpCodingParameters {
                        ssrc: Some(ssrc),
                        ..Default::default()
                    },
                    codec: opus_codec(),
                    ..Default::default()
                }],
            ),
        )?);
        let sender = pc
            .add_track(Arc::clone(&mic_track) as Arc<dyn TrackLocal>)
            .await?;
        let dc = pc
            .create_data_channel(
                "oai-events",
                Some(RTCDataChannelInit {
                    negotiated: Some(0),
                    ..Default::default()
                }),
            )
            .await?;
        Ok(Self {
            pc: Box::new(pc),
            mic_track,
            sender,
            dc,
            ssrc,
            gather_rx,
            state_rx,
            track_rx,
        })
    }

    /// Создать offer, дождаться полного сбора ICE, вернуть SDP.
    pub async fn offer(&mut self) -> Result<String> {
        let offer = self.pc.create_offer(None).await?;
        self.pc.set_local_description(offer).await?;
        tokio::time::timeout(ICE_GATHER_TIMEOUT, self.gather_rx.recv())
            .await
            .context("ICE gathering timeout")?;
        let local = self
            .pc
            .local_description()
            .await
            .ok_or_else(|| anyhow!("no local description"))?;
        Ok(local.sdp)
    }
}

pub async fn run(cfg: Arc<ChatGptConfig>, params: CallParams, io: &mut EngineIo) -> Result<()> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(40))
        .connect_timeout(Duration::from_secs(8))
        .build()?;
    let mut auth = Auth::load(cfg.auth_kind, &cfg.auth_path)?;
    if auth.wants_refresh() {
        tracing::info!("access token expiring or unreadable, refreshing");
        if let Err(e) = auth.refresh(&http).await {
            // Обновляли заранее, а токен ещё жив: звонок важнее.
            if !auth.is_fresh() {
                return Err(e);
            }
            tracing::warn!("token refresh failed, the current token still works: {e:#}");
        }
    }
    let mut session = cfg.session.clone();
    if let Some(v) = &params.voice {
        session.voice = v.clone();
    }
    if let Some(l) = &params.language {
        session.language = l.clone();
    }

    let mut peer = Peer::new(&cfg.stun).await?;
    let offer_sdp = peer.offer().await?;

    // Основной ассистент или Dot.
    let (answer_sdp, dot_call) = match &cfg.dot_id {
        None => {
            let a = signaling::exchange(&http, &auth, &session, &offer_sdp).await?;
            tracing::info!(voice_session_id = %a.voice_session_id, "signaling ok");
            (a.sdp, None)
        }
        Some(dot) => {
            let a = signaling::exchange_dot(&http, &auth, &session, dot, &offer_sdp).await?;
            tracing::info!("dot signaling ok");
            (a.sdp, Some((dot.clone(), a.call_url)))
        }
    };
    let Peer {
        pc,
        mic_track,
        sender,
        dc,
        ssrc,
        mut state_rx,
        mut track_rx,
        ..
    } = peer;
    pc.set_remote_description(RTCSessionDescription::answer(answer_sdp)?)
        .await?;

    // DataChannel: ждём открытия, дальше события в отдельной задаче.
    let (dc_evt_tx, mut dc_evt_rx) = mpsc::unbounded_channel::<DcEvent>();
    let (dc_open_tx, mut dc_open_rx) = mpsc::unbounded_channel::<()>();
    {
        let dc = Arc::clone(&dc);
        tokio::spawn(async move {
            while let Some(ev) = dc.poll().await {
                match ev {
                    DataChannelEvent::OnOpen => {
                        let _ = dc_open_tx.send(());
                    }
                    DataChannelEvent::OnMessage(msg) => {
                        if let Ok(text) = std::str::from_utf8(&msg.data)
                            && let Some(e) = events::parse(text)
                        {
                            let _ = dc_evt_tx.send(e);
                        }
                    }
                    DataChannelEvent::OnClose => break,
                    _ => {}
                }
            }
        });
    }
    tokio::time::timeout(DC_OPEN_TIMEOUT, dc_open_rx.recv())
        .await
        .context(crate::trs!(
            "webrtc_connect_timeout: DataChannel не открылся за 20 с",
            "webrtc_connect_timeout: DataChannel did not open within 20 s"
        ))?;
    // Dot: attach строго после открытия соединения (раньше — 502).
    if let Some((dot, call)) = &dot_call {
        let st = signaling::dot_post(&http, &auth, &session, dot, call, "attach").await?;
        if st != 200 {
            let _ = signaling::dot_post(&http, &auth, &session, dot, call, "stop").await;
            let _ = pc.close().await;
            anyhow::bail!("dot_attach_{st}");
        }
    }
    let _ = io
        .evt_tx
        .send(ServerMsg::Ready {
            engine: if dot_call.is_some() {
                "chatgpt_dot"
            } else {
                "chatgpt"
            }
            .into(),
        })
        .await;

    // Входящий звук: Opus -> PCM 48 kHz mono.
    let spk_tx = io.spk_tx.clone();
    tokio::spawn(async move {
        while let Some(track) = track_rx.recv().await {
            let spk_tx = spk_tx.clone();
            tokio::spawn(async move {
                let mut dec = match Decoder::new(SampleRate::Hz48000, Channels::Mono) {
                    Ok(d) => d,
                    Err(e) => {
                        tracing::error!("opus decoder: {e}");
                        return;
                    }
                };
                let mut pcm = vec![0i16; 5760];
                while let Some(ev) = track.poll().await {
                    if let TrackRemoteEvent::OnRtpPacket(pkt) = ev {
                        if pkt.payload.is_empty() {
                            continue;
                        }
                        let payload: &[u8] = &pkt.payload;
                        match dec.decode(Some(payload), &mut pcm[..], false) {
                            Ok(n) => {
                                if spk_tx.send(pcm[..n].to_vec()).await.is_err() {
                                    return;
                                }
                            }
                            Err(e) => tracing::debug!("opus decode: {e}"),
                        }
                    }
                }
            });
        }
    });

    // Исходящий звук: PCM 16 kHz -> Opus.
    let mut enc = Encoder::new(SampleRate::Hz16000, Channels::Mono, Application::Voip)?;
    enc.set_bitrate(Bitrate::BitsPerSecond(32_000))?;
    enc.set_complexity(4)?;
    enc.set_inband_fec(true)?;
    let pt = sender
        .get_parameters()
        .await?
        .rtp_parameters
        .codecs
        .first()
        .map(|c| c.payload_type)
        .unwrap_or(OPUS_PT);
    let mut pending: Vec<i16> = Vec::with_capacity(MIC_FRAME * 8);
    let mut opus_buf = vec![0u8; 1500];
    let mut end_reason = "client_request".to_string();

    // Эхо ответа в микрофоне перебивает модель: приглушаем его.
    let mut gate = crate::echo::MicGate::default();
    loop {
        tokio::select! {
            changed = io.stop_rx.changed() => {
                if changed.is_err() || *io.stop_rx.borrow() { break; }
            }
            Some(cmd) = io.cmd_rx.recv() => {
                if let Command::Speaker { playing, echo_rms } = cmd {
                    gate.on_speaker(playing, echo_rms);
                }
                if cmd == Command::Interrupt {
                    let _ = dc.send_text(&events::stop_speaking()).await;
                    let _ = io.evt_tx.send(ServerMsg::Interrupt).await;
                }
            }
            Some(state) = state_rx.recv() => {
                if matches!(state, RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed) {
                    end_reason = format!("webrtc_{state}");
                    break;
                }
            }
            Some(ev) = dc_evt_rx.recv() => match ev {
                DcEvent::State(s) => { let _ = io.evt_tx.send(ServerMsg::State { state: s }).await; }
                DcEvent::Goodbye { reason, detail } => {
                    end_reason = format!("{reason}:{detail}");
                    break;
                }
                DcEvent::Error(kind) => { let _ = io.evt_tx.send(ServerMsg::Error { message: kind }).await; }
                DcEvent::Other(_) => {}
            },
            frame = io.mic_rx.recv() => {
                let Some(mut frame) = frame else { break };
                gate.process(&mut frame);
                pending.extend_from_slice(&frame);
                while pending.len() >= MIC_FRAME {
                    let chunk: Vec<i16> = pending.drain(..MIC_FRAME).collect();
                    let n = enc.encode(&chunk, &mut opus_buf)?;
                    let sample = Sample {
                        data: Bytes::copy_from_slice(&opus_buf[..n]),
                        duration: Duration::from_millis(20),
                        ..Sample::new(Instant::now())
                    };
                    if let Err(e) = mic_track.sample_writer(ssrc, pt).write_sample(&sample).await {
                        tracing::debug!("write_sample: {e}");
                    }
                }
            }
        }
    }
    if let Some((dot, call)) = &dot_call {
        // stop идёт 3–6 с: в фоне, иначе колонка всё это время горит, будто
        // звонок ещё идёт, и человек жмёт кнопку снова.
        let (dot, call) = (dot.clone(), call.clone());
        tokio::spawn(async move {
            match signaling::dot_post(&http, &auth, &session, &dot, &call, "stop").await {
                Ok(st) => tracing::info!(status = st, "dot stop"),
                Err(e) => tracing::warn!("dot stop: {e:#}"),
            }
            let _ = pc.close().await;
        });
    } else {
        let _ = pc.close().await;
    }
    let _ = io.evt_tx.send(ServerMsg::End { reason: end_reason }).await;
    Ok(())
}
