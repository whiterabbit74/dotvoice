//! Проверка движка chatgpt без OpenAI: поддельный сервер на 127.0.0.1
//! отвечает на /realtime/wm своим SDP answer, отражает наш звук обратно
//! и шлёт state_update по DataChannel negotiated id 0.
//! Проверяет: offer/answer, ICE+DTLS, Opus туда и обратно, DataChannel.

use base64::Engine as _;
use dotvoice::auth::AuthKind;
use dotvoice::engine::chatgpt::{ChatGptConfig, run};
use dotvoice::engine::{CallParams, EngineIo};
use dotvoice::proto::ServerMsg;
use dotvoice::signaling::SessionOptions;
use rtc::media_stream::MediaStreamTrack;
use rtc::rtp_transceiver::rtp_sender::{
    RTCRtpCodec, RTCRtpCodecParameters, RTCRtpCodingParameters, RTCRtpEncodingParameters,
    RtpCodecKind,
};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};
use webrtc::data_channel::{DataChannelEvent, RTCDataChannelInit};
use webrtc::media_stream::track_local::TrackLocal;
use webrtc::media_stream::track_local::static_rtp::TrackLocalStaticRTP;
use webrtc::media_stream::track_remote::{TrackRemote, TrackRemoteEvent};
use webrtc::peer_connection::{
    MediaEngine, PeerConnection, PeerConnectionBuilder, PeerConnectionEventHandler,
    RTCConfigurationBuilder, RTCIceGatheringState, RTCSessionDescription, Registry,
    register_default_interceptors,
};

fn opus() -> RTCRtpCodec {
    RTCRtpCodec {
        mime_type: "audio/opus".into(),
        clock_rate: 48_000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
        rtcp_feedback: vec![],
    }
}

struct FakeHandler {
    gather_tx: mpsc::UnboundedSender<()>,
    track_tx: mpsc::UnboundedSender<Arc<dyn TrackRemote>>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for FakeHandler {
    async fn on_ice_gathering_state_change(&self, s: RTCIceGatheringState) {
        if s == RTCIceGatheringState::Complete {
            let _ = self.gather_tx.send(());
        }
    }
    async fn on_track(&self, t: Arc<dyn TrackRemote>) {
        let _ = self.track_tx.send(t);
    }
}

/// Поддельный «chatgpt»: принимает offer, отдаёт answer, эхо звука.
async fn fake_answer(offer: String) -> String {
    let mut media = MediaEngine::default();
    media
        .register_codec(
            RTCRtpCodecParameters {
                rtp_codec: opus(),
                payload_type: 111,
            },
            RtpCodecKind::Audio,
        )
        .unwrap();
    let registry = register_default_interceptors(Registry::new(), &mut media).unwrap();
    let (gather_tx, mut gather_rx) = mpsc::unbounded_channel();
    let (track_tx, mut track_rx) = mpsc::unbounded_channel();
    let pc = PeerConnectionBuilder::new()
        .with_configuration(RTCConfigurationBuilder::new().build())
        .with_media_engine(media)
        .with_interceptor_registry(registry)
        .with_handler(Arc::new(FakeHandler {
            gather_tx,
            track_tx,
        }))
        .with_runtime(webrtc::runtime::default_runtime().unwrap())
        .with_udp_addrs(vec!["127.0.0.1:0".to_string()])
        .build()
        .await
        .unwrap();
    let out: Arc<TrackLocalStaticRTP> = Arc::new(TrackLocalStaticRTP::new(MediaStreamTrack::new(
        "srv".into(),
        "srv-audio".into(),
        "srv-audio".into(),
        RtpCodecKind::Audio,
        vec![RTCRtpEncodingParameters {
            rtp_coding_parameters: RTCRtpCodingParameters {
                ssrc: Some(4242),
                ..Default::default()
            },
            codec: opus(),
            ..Default::default()
        }],
    )));
    pc.add_track(Arc::clone(&out) as Arc<dyn TrackLocal>)
        .await
        .unwrap();
    let dc = pc
        .create_data_channel(
            "oai-events",
            Some(RTCDataChannelInit {
                negotiated: Some(0),
                ..Default::default()
            }),
        )
        .await
        .unwrap();
    pc.set_remote_description(RTCSessionDescription::offer(offer).unwrap())
        .await
        .unwrap();
    let answer = pc.create_answer(None).await.unwrap();
    pc.set_local_description(answer).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), gather_rx.recv())
        .await
        .unwrap();
    let sdp = pc.local_description().await.unwrap().sdp;

    // DataChannel: на открытии сообщаем state_update speaking.
    tokio::spawn(async move {
        while let Some(ev) = dc.poll().await {
            if let DataChannelEvent::OnOpen = ev {
                let inner = r#"{"type":"state_update","payload":{"new_state":"speaking"}}"#;
                let msg = serde_json::json!({"type":"data_message","data":inner}).to_string();
                let _ = dc.send_text(&msg).await;
            }
        }
    });
    // Эхо: каждый входящий RTP пакет отправляем обратно.
    tokio::spawn(async move {
        let _keep = pc;
        while let Some(track) = track_rx.recv().await {
            let out = Arc::clone(&out);
            tokio::spawn(async move {
                while let Some(ev) = track.poll().await {
                    if let TrackRemoteEvent::OnRtpPacket(mut p) = ev {
                        p.header.ssrc = 4242;
                        let _ = out.write_rtp(p).await;
                    }
                }
            });
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    });
    sdp
}

fn sdp_from_multipart(body: &str) -> String {
    let start =
        body.find("name=\"sdp\"\r\n\r\n").expect("sdp field") + "name=\"sdp\"\r\n\r\n".len();
    let end = body[start..].find("\r\n--").unwrap() + start;
    body[start..end].to_string()
}

type Log = Arc<std::sync::Mutex<Vec<String>>>;

/// Минимальный HTTP-сервер. Обычный режим: POST /realtime/wm (multipart).
/// Режим Dot: POST /backend-api/tbo/{dot}/voice/calls (JSON) -> 201 + Location,
/// затем POST .../calls/rtc_test/attach и /stop. Первые строки запросов пишет в лог.
async fn fake_upstream(dot: Option<&'static str>) -> (String, Log) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let log: Log = Arc::default();
    let log2 = Arc::clone(&log);
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let log = Arc::clone(&log2);
            tokio::spawn(async move {
                loop {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 8192];
                    let (head_end, len) = loop {
                        let n = s.read(&mut tmp).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                            let len = head
                                .lines()
                                .find_map(|l| {
                                    l.strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap())
                                })
                                .unwrap_or(0);
                            break (i + 4, len);
                        }
                    };
                    while buf.len() < head_end + len {
                        let n = s.read(&mut tmp).await.unwrap();
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let first = head.lines().next().unwrap_or_default().to_string();
                    log.lock().unwrap().push(first.clone());
                    assert!(head.to_lowercase().contains("authorization: bearer "));
                    let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
                    let resp = match dot {
                        None => {
                            assert!(
                                first.starts_with("POST /realtime/wm?dcid=0"),
                                "unexpected request: {head}"
                            );
                            assert!(body.contains("name=\"session\""));
                            let answer = fake_answer(sdp_from_multipart(&body)).await;
                            format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: application/sdp\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                                answer.len(),
                                answer
                            )
                        }
                        Some(dot) => {
                            let calls = format!("POST /backend-api/tbo/{dot}/voice/calls");
                            let account = dot.split('~').next().unwrap();
                            assert!(
                                head.to_lowercase()
                                    .contains(&format!("chatgpt-account-id: {account}")),
                                "нет Chatgpt-Account-Id: {head}"
                            );
                            if first.starts_with(&format!("{calls} ")) {
                                let v: serde_json::Value = serde_json::from_str(&body).unwrap();
                                assert_eq!(v["instant_connect"], true);
                                let answer =
                                    fake_answer(v["sdp"].as_str().unwrap().to_string()).await;
                                format!(
                                    "HTTP/1.1 201 Created\r\ncontent-type: application/sdp\r\nlocation: /v1/realtime/calls/rtc_test\r\ncontent-length: {}\r\n\r\n{}",
                                    answer.len(),
                                    answer
                                )
                            } else if first.starts_with(&format!("{calls}/rtc_test/attach "))
                                || first.starts_with(&format!("{calls}/rtc_test/stop "))
                            {
                                "HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n".to_string()
                            } else {
                                panic!("unexpected request: {head}");
                            }
                        }
                    };
                    if s.write_all(resp.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (format!("http://{addr}"), log)
}

async fn loopback(dot: Option<&'static str>) -> Vec<String> {
    let (upstream, log) = fake_upstream(dot).await;
    let dir = std::env::temp_dir().join(format!(
        "dotvoice-loop-{}-{}",
        std::process::id(),
        dot.is_some()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let jwt = format!(
        "a.{}.s",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{exp}}}"#))
    );
    let auth_path = dir.join("web-session.json");
    std::fs::write(
        &auth_path,
        format!(r#"{{"access_token":"{jwt}","cookies":{{}}}}"#),
    )
    .unwrap();

    let cfg = Arc::new(ChatGptConfig {
        auth_kind: AuthKind::Web,
        auth_path,
        session: SessionOptions {
            upstream,
            ..Default::default()
        },
        stun: "stun:127.0.0.1:9".into(),
        dot_id: dot.map(String::from),
    });
    let (mic_tx, mic_rx) = mpsc::channel(64);
    let (spk_tx, mut spk_rx) = mpsc::channel(256);
    let (evt_tx, mut evt_rx) = mpsc::channel(64);
    let (_cmd_tx, cmd_rx) = mpsc::channel(8);
    let (stop_tx, stop_rx) = watch::channel(false);
    let mut io = EngineIo {
        mic_rx,
        spk_tx,
        evt_tx,
        cmd_rx,
        stop_rx,
    };
    let rt = dotvoice::runtime::Runtime::in_memory(
        dotvoice::config::Config::parse("engine = \"mock\"").unwrap(),
    );
    let params = CallParams::new(rt, "test");
    let engine = tokio::spawn(async move { run(cfg, params, &mut io).await });

    // Ждём Ready.
    let ready = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match evt_rx.recv().await {
                Some(ServerMsg::Ready { .. }) => return true,
                Some(ServerMsg::End { reason }) => panic!("ended early: {reason}"),
                Some(ServerMsg::Error { message }) => panic!("error: {message}"),
                Some(_) => {}
                None => return false,
            }
        }
    })
    .await
    .expect("Ready timeout");
    assert!(ready);

    // 2 секунды тона 440 Гц, по 80 мс, как шлёт Echo.
    let tone = dotvoice::dsp::tone(440.0, 2000, 16_000, 0.3);
    let feeder = tokio::spawn(async move {
        for chunk in tone.chunks(1280) {
            if mic_tx.send(chunk.to_vec()).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    });

    let mut got_state = false;
    let mut loud_samples = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && !(got_state && loud_samples > 48_000) {
        tokio::select! {
            Some(pcm) = spk_rx.recv() => {
                if dotvoice::dsp::rms(&pcm) > 0.05 { loud_samples += pcm.len(); }
            }
            Some(ev) = evt_rx.recv() => {
                if ev == (ServerMsg::State { state: "speaking".into() }) { got_state = true; }
            }
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
    let _ = stop_tx.send(true);
    feeder.abort();
    let _ = tokio::time::timeout(Duration::from_secs(5), engine).await;
    std::fs::remove_dir_all(&dir).ok();
    assert!(got_state, "state_update по DataChannel не дошёл");
    assert!(
        loud_samples > 48_000,
        "эхо звука не вернулось: {loud_samples} громких сэмплов"
    );

    log.lock().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn chatgpt_engine_loopback() {
    let log = loopback(None).await;
    assert_eq!(log.len(), 1, "{log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn chatgpt_dot_loopback() {
    let log = loopback(Some("acct-1~dot-2")).await;
    let joined = log.join("\n");
    assert!(joined.contains("/voice/calls/rtc_test/attach"), "{joined}");
    assert!(joined.contains("/voice/calls/rtc_test/stop"), "{joined}");
}
