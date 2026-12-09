//! «Включи радио» в режиме edge: колонка говорит короткое подтверждение,
//! кладёт трубку (reason media_started, без окна follow_up), закрывает
//! микрофон, а радио играет дальше без приглушения.

use axum::Json;
use axum::Router;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use dotvoice::config::{Config, EdgeSection};
use dotvoice::runtime::Runtime;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

type Log = Arc<Mutex<Vec<String>>>;
type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

static ENV: Once = Once::new();
fn env() {
    ENV.call_once(|| unsafe {
        std::env::set_var("DV_TEST_KEY", "test-key");
    });
}

/// Поддельные STT/TTS/LLM и «радиостанция» (mp3 ~30 с).
async fn fake_http() -> (String, Log) {
    let log: Log = Arc::default();
    let mp3 = std::fs::read(format!(
        "{}/tests/fixtures/tone.mp3",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
    .repeat(10);
    let (l1, l2, l3) = (Arc::clone(&log), Arc::clone(&log), Arc::clone(&log));
    let app = Router::new()
        .route(
            "/oa/audio/transcriptions",
            post(move || {
                let l = Arc::clone(&l1);
                async move {
                    l.lock().unwrap().push("stt".into());
                    Json(json!({"text": "Включи радио."}))
                }
            }),
        )
        .route(
            "/oa/audio/speech",
            post(move |Json(v): Json<Value>| {
                let l = Arc::clone(&l2);
                async move {
                    l.lock()
                        .unwrap()
                        .push(format!("tts:{}", v["input"].as_str().unwrap_or("")));
                    dotvoice::proto::pcm_to_le(&dotvoice::dsp::tone(300.0, 500, 24_000, 0.3))
                }
            }),
        )
        .route(
            "/oa/chat/completions",
            post(move || {
                let l = Arc::clone(&l3);
                async move {
                    l.lock().unwrap().push("llm".into());
                    "data: [DONE]\n\n"
                }
            }),
        )
        .route(
            "/radio.mp3",
            get(move || {
                let body = mp3.clone();
                async move { ([(header::CONTENT_TYPE, "audio/mpeg")], body).into_response() }
            }),
        );
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (base, log)
}

async fn recv(ws: &mut Ws, pred: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    if pred(&v) {
                        return v;
                    }
                }
                Some(Ok(_)) => {}
                other => panic!("control закрыт: {other:?}"),
            }
        }
    })
    .await
    .expect("не дождался сообщения")
}

#[tokio::test(flavor = "multi_thread")]
async fn play_radio_hangs_up_after_confirmation() {
    env();
    let (base, log) = fake_http().await;
    let d = std::env::temp_dir().join(format!("dotvoice-mc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let d = d.display();
    // follow_up и idle длинные: без media_started звонок висел бы 30+ с.
    let toml = format!(
        r#"
engine = "pipeline"
[assistant]
state_dir = "{d}"
timezone = "America/Los_Angeles"
follow_up_s = 30
[control]
mode_file = "{d}/mode"
[pipeline]
silence_ms = 400
[pipeline.stt]
provider = "openai"
base_url = "{base}/oa"
api_key_env = "DV_TEST_KEY"
[pipeline.llm]
base_url = "{base}/oa"
model = "test-model"
api_key_env = "DV_TEST_KEY"
[pipeline.tts]
provider = "openai"
base_url = "{base}/oa"
api_key_env = "DV_TEST_KEY"
[media]
builtin_radio = false
radio_catalog = false
[[media.radio]]
name = "Тестовое"
url = "{base}/radio.mp3"
"#
    );
    let rt = Runtime::in_memory(Config::parse(&toml).unwrap());

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let section = EdgeSection {
        listen: format!("127.0.0.1:{port}"),
        idle_s: 30,
        ..Default::default()
    };
    tokio::spawn(dotvoice::edge::serve(Arc::new(section), Arc::clone(&rt)));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (mut ctl, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/control"))
        .await
        .unwrap();
    ctl.send(Message::text(
        json!({"type": "register", "device_id": "echo-mc",
            "capabilities": ["oww_local_only", "audio_mix"]})
        .to_string(),
    ))
    .await
    .unwrap();
    recv(&mut ctl, |v| v["type"] == "config").await;
    let (data, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/data"))
        .await
        .unwrap();
    let (mut data_tx, mut data_rx) = data.split();
    tokio::time::sleep(Duration::from_millis(100)).await;

    ctl.send(Message::text(
        json!({"type": "oww_wake", "session": 9, "score": 0.9}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(
        recv(&mut ctl, |v| v["type"] == "listen_ack").await["session"],
        9
    );
    let started = tokio::time::Instant::now();

    // «Включи радио» (0.6 с голоса), затем тишина.
    tokio::spawn(async move {
        let mut audio = dotvoice::dsp::tone(440.0, 600, 16_000, 0.3);
        audio.extend(vec![0i16; 16_000 * 2]);
        for (seq, c) in audio.chunks(320).enumerate() {
            let mut f = vec![0x07];
            f.extend_from_slice(&9u32.to_be_bytes());
            f.extend_from_slice(&(seq as u16).to_be_bytes());
            f.extend_from_slice(&dotvoice::proto::pcm_to_le(c));
            if data_tx.send(Message::binary(f)).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });

    // Голос (0x02) с подтверждением, затем EOS 0x03; музыка идёт кадрами 0x04.
    let mut loud_voice = 0usize;
    let mut music_frames = 0usize;
    let mut voice_eos = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline && !voice_eos {
        match tokio::time::timeout(Duration::from_secs(1), data_rx.next()).await {
            Ok(Some(Ok(Message::Binary(b)))) => match b[0] {
                0x02 => {
                    let pcm = dotvoice::proto::pcm_from_le(&b[1..]);
                    if dotvoice::dsp::rms(&pcm) > 0.05 {
                        loud_voice += 1;
                    }
                }
                0x03 => voice_eos = true,
                0x04 => music_frames += 1,
                _ => {}
            },
            Ok(None) => break,
            _ => {}
        }
    }
    let log_now = log.lock().unwrap().clone();
    assert!(voice_eos, "звонок не закончился; лог {log_now:?}");
    assert!(
        started.elapsed() < Duration::from_secs(12),
        "трубка положена поздно ({:?}): ждали follow_up/idle",
        started.elapsed()
    );
    // 500 мс подтверждения ≈ 11 периодов по 42.7 мс.
    assert!(loud_voice >= 8, "подтверждение не прозвучало: {loud_voice}");
    assert!(music_frames > 0, "радио не заиграло во время звонка");
    assert!(
        log_now.iter().any(|l| l.starts_with("tts:Включаю Тестовое")),
        "{log_now:?}"
    );
    assert!(
        !log_now.iter().any(|l| l == "llm"),
        "локальная команда ушла в LLM: {log_now:?}"
    );

    // Control: duck(true) при старте музыки, затем микрофон закрыт
    // (listen_close по сессии) и приглушение снято.
    let duck_on = recv(&mut ctl, |v| v["type"] == "duck").await;
    assert_eq!(duck_on["on"], true, "{duck_on}");
    let close = recv(&mut ctl, |v| v["type"] == "listen_close").await;
    assert_eq!(close["session"], 9);
    assert_eq!(close["reason"], "call_end");
    let duck_off = recv(&mut ctl, |v| v["type"] == "duck").await;
    assert_eq!(duck_off["on"], false, "{duck_off}");

    // После звонка радио играет дальше, микрофон не открывается снова
    // с lock_mic (ждём слово пробуждения).
    let mut after = 0usize;
    let until = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < until {
        if let Ok(Some(Ok(Message::Binary(b)))) =
            tokio::time::timeout(Duration::from_millis(500), data_rx.next()).await
        {
            assert_ne!(b[0], 0x02, "после звонка снова голос");
            if b[0] == 0x04 {
                after += 1;
            }
        }
    }
    assert!(after > 10, "радио не играет после звонка: {after}");
    assert_eq!(rt.media.now().map(|n| n.kind), Some("radio".into()));
    // Журнал: услышанное, команда и ответ.
    let j = rt.journal.list(10);
    assert_eq!(j.len(), 1, "{j:?}");
    assert_eq!(j[0].heard, "Включи радио.");
    assert_eq!(j[0].route, "local");
    assert!(j[0].intent.as_deref().unwrap_or("").contains("PlayRadio"), "{j:?}");
    assert!(j[0].reply.starts_with("Включаю Тестовое"), "{j:?}");
    assert!(j[0].audio_ms > 500 && j[0].stt_ms > 0, "{j:?}");
    while let Ok(Some(Ok(Message::Text(t)))) =
        tokio::time::timeout(Duration::from_millis(200), ctl.next()).await
    {
        let v: Value = serde_json::from_str(t.as_str()).unwrap();
        assert!(
            !(v["type"] == "duck" && v["on"] == true),
            "музыку снова приглушили: {v}"
        );
        assert!(
            !(v["type"] == "mic_start" && v["lock_mic"] == true),
            "микрофон снова открыт: {v}"
        );
        assert_ne!(v["type"], "listen_ack", "новая сессия без слова: {v}");
    }
}
