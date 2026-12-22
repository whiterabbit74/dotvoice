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
                                // Настоящий stop отвечает 3–6 с.
                                if first.contains("/stop ") {
                                    tokio::time::sleep(Duration::from_secs(4)).await;
                                }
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

/// stop уходит в фоне, уже после конца звонка.
async fn wait_stop(log: &Log) {
    for _ in 0..50 {
        if log.lock().unwrap().iter().any(|l| l.contains("/rtc_test/stop")) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no stop: {:?}", log.lock().unwrap());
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
    // Звонок кончается сразу, не дожидаясь ответа на stop.
    tokio::time::timeout(Duration::from_secs(2), engine)
        .await
        .expect("hangup waits for stop")
        .unwrap()
        .unwrap();
    if dot.is_some() {
        wait_stop(&log).await;
    }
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

/// «Позвони dots» целиком: конвейер распознаёт фразу, отвечает «Звоню» и
/// отдаёт этот же звонок движку chatgpt_dot; трубка между ними не кладётся.
#[tokio::test(flavor = "multi_thread")]
async fn call_dots_hands_the_call_over() {
    use axum::{Json, Router, routing::post};
    let app = Router::new()
        .route(
            "/oa/audio/transcriptions",
            post(|| async { Json(serde_json::json!({"text": "Позвони dots"})) }),
        )
        .route(
            "/oa/audio/speech",
            post(|| async { vec![0u8; 4800] }),
        );
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let oa = format!("http://{}/oa", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let (upstream, log) = fake_upstream(Some("acct-1~dot-2")).await;

    let dir = std::env::temp_dir().join(format!("dotvoice-handoff-{}", std::process::id()));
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
    let auth = dir.join("web-session.json");
    std::fs::write(&auth, format!(r#"{{"access_token":"{jwt}"}}"#)).unwrap();
    // SAFETY: этот тест один читает и пишет эту переменную.
    unsafe { std::env::set_var("DV_HANDOFF_KEY", "k") };
    let rt = dotvoice::runtime::Runtime::in_memory(
        dotvoice::config::Config::parse(&format!(
            r#"
engine = "pipeline"
[chatgpt]
auth_kind = "web"
auth_file = "{}"
dot_id = "acct-1~dot-2"
stun = "stun:127.0.0.1:9"
upstream = "{upstream}"
[pipeline.stt]
provider = "openai"
base_url = "{oa}"
api_key_env = "DV_HANDOFF_KEY"
[pipeline.llm]
provider = "openai"
base_url = "{oa}"
api_key_env = "DV_HANDOFF_KEY"
[pipeline.tts]
provider = "openai"
base_url = "{oa}"
api_key_env = "DV_HANDOFF_KEY"
"#,
            auth.display()
        ))
        .unwrap(),
    );
    let (io, mut ch) = dotvoice::engine::channels();
    let call = dotvoice::engine::spawn(CallParams::new(Arc::clone(&rt), "test"), io);
    let mic = ch.mic_tx.clone();
    let feeder = tokio::spawn(async move {
        let mut pcm = dotvoice::dsp::tone(440.0, 1000, 16_000, 0.3);
        pcm.extend(vec![0i16; 16_000 * 60]);
        for c in pcm.chunks(1280) {
            if mic.send(c.to_vec()).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    });
    let mut spk = ch.spk_rx;
    tokio::spawn(async move { while spk.recv().await.is_some() {} });

    let mut seen = vec![];
    tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            let ev = ch.evt_rx.recv().await.expect("events closed");
            assert!(!matches!(ev, ServerMsg::End { .. }), "hung up: {seen:?}");
            let done = matches!(&ev, ServerMsg::FollowUp { .. })
                && seen.iter().any(|e| matches!(e, ServerMsg::Ready { engine } if engine == "chatgpt_dot"));
            seen.push(ev);
            if done {
                break;
            }
        }
    })
    .await
    .expect("no chatgpt_dot");
    assert_eq!(
        seen.last(),
        Some(&ServerMsg::FollowUp { seconds: 60, question: 60 })
    );
    let _ = ch.stop_tx.send(true);
    tokio::time::timeout(Duration::from_secs(10), call).await.unwrap().unwrap();
    feeder.abort();
    wait_stop(&log).await;
    std::fs::remove_dir_all(&dir).ok();
    let log = log.lock().unwrap().join("\n");
    assert!(log.contains("/rtc_test/attach") && log.contains("/rtc_test/stop"), "{log}");
    // Следующий разговор снова ведёт обычный движок.
    assert_eq!(rt.engine_override(), None);
}

/// Чем кладут трубку.
#[derive(Debug, Clone, Copy)]
enum Hangup {
    Button,
    /// Слово внутри потока разговора (`in_turn`, прошивка dot2.4).
    WordInTurn,
    /// Слово из паузы, когда Echo уже открыла под него сессию.
    WordWithSession,
}

/// Разговор с Dots на колонке: синее кольцо, пока соединяемся, зелёное в
/// разговоре; после кнопки свет гаснет сразу и звучит сигнал «трубка положена».
async fn dots_call_ends(by: Hangup) {
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio_tungstenite::{connect_async, tungstenite::Message};
    let (upstream, log) = fake_upstream(Some("acct-1~dot-2")).await;
    let dir = std::env::temp_dir().join(format!("dotvoice-ring-{by:?}-{}", std::process::id()));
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
    let auth = dir.join("web-session.json");
    std::fs::write(&auth, format!(r#"{{"access_token":"{jwt}"}}"#)).unwrap();
    let rt = dotvoice::runtime::Runtime::in_memory(
        dotvoice::config::Config::parse(&format!(
            "engine = \"chatgpt_dot\"\n[assistant]\nstate_dir = \"{d}\"\n[control]\nmode_file = \"{d}/mode\"\n\
             [chatgpt]\nauth_kind = \"web\"\nauth_file = \"{}\"\ndot_id = \"acct-1~dot-2\"\n\
             stun = \"stun:127.0.0.1:9\"\nupstream = \"{upstream}\"\n",
            auth.display(),
            d = dir.display()
        ))
        .unwrap(),
    );
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let section = dotvoice::config::EdgeSection {
        listen: format!("127.0.0.1:{port}"),
        ..Default::default()
    };
    tokio::spawn(dotvoice::edge::serve(Arc::new(section), rt));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (mut ctl, _) = connect_async(format!("ws://127.0.0.1:{port}/control")).await.unwrap();
    ctl.send(Message::text(
        json!({"type": "register", "device_id": "echo5", "capabilities": ["oww_local_only"]}).to_string(),
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (mut data, _) = connect_async(format!("ws://127.0.0.1:{port}/data")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let (ctl_tx, mut ctl_rx) = ctl.split();
    let mut ctl_tx = ctl_tx;
    let mut anim = async |what: &str, ok: &dyn Fn(&Value) -> bool| -> Value {
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let Some(Ok(Message::Text(t))) = ctl_rx.next().await {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    if v["type"] == "led_anim" && ok(&v["anim"]) {
                        return v["anim"].clone();
                    }
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no ring: {what}"))
    };
    let press = |down: bool| Message::text(json!({"type": "button", "down": down}).to_string());
    for d in [true, false] {
        ctl_tx.send(press(d)).await.unwrap();
    }
    anim("blue", &|a| a["pattern"] == "solid" && a["colors"][0][2] == 255).await;
    let green = anim("green", &|a| a["colors"][0][1] == 200).await;
    assert_eq!(green["pattern"], "solid", "свой сигнал — не речь");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    // Кадры до отбоя (сигнал соединения и тишина) не считаем.
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(5), data.next()).await {}

    let t = std::time::Instant::now();
    let score = json!({"type": "oww_wake", "score": 0.99, "threshold": 0.9});
    match by {
        Hangup::Button => {
            for d in [true, false] {
                ctl_tx.send(press(d)).await.unwrap();
            }
        }
        Hangup::WordInTurn => {
            let mut w = score;
            w["in_turn"] = json!(true);
            // Второе срабатывание, пока трубка кладётся, нового звонка не начинает.
            for _ in 0..2 {
                ctl_tx.send(Message::text(w.to_string())).await.unwrap();
            }
            // Третий микрофон — уже с сессией: так 21.12.2026 после отбоя сам
            // начался новый разговор.
            w["in_turn"] = json!(false);
            w["session"] = json!(8);
            ctl_tx.send(Message::text(w.to_string())).await.unwrap();
        }
        Hangup::WordWithSession => {
            let mut w = score;
            w["session"] = json!(7);
            ctl_tx.send(Message::text(w.to_string())).await.unwrap();
        }
    }
    anim("off", &|a| a["pattern"] == "off").await;
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    // Сигнал конца, потом EOS (0x03).
    let mut loud = 0;
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(m)) = data.next().await {
            if let Message::Binary(b) = m {
                if b[0] == 0x03 {
                    break;
                }
                let pcm: Vec<i16> =
                    b[1..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
                loud += usize::from(b[0] == 0x02 && dotvoice::dsp::rms(&pcm) > 0.005);
            }
        }
    })
    .await
    .expect("no EOS");
    assert!(loud >= 3, "нет сигнала конца: {loud}");
    wait_stop(&log).await;
    let again = tokio::time::timeout(
        Duration::from_millis(700),
        anim("again", &|a| a["pattern"] != "off"),
    );
    assert!(again.await.is_err(), "после отбоя начался новый звонок");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn dots_call_ends_by_button() {
    dots_call_ends(Hangup::Button).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dots_call_ends_by_the_wake_word_in_turn() {
    dots_call_ends(Hangup::WordInTurn).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dots_call_ends_by_the_wake_word_with_a_session() {
    dots_call_ends(Hangup::WordWithSession).await;
}
