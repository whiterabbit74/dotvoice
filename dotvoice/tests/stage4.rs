//! Этап 4 на заглушках, без ключей и сети: запасной движок, оповещения,
//! лимит трат, Gemini Live, события /events, HTTP-управление, музыка через
//! HA, Piper, громкость и будильник в edge.

use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::routing::post;
use dotvoice::config::{Config, EdgeSection, EngineKind};
use dotvoice::engine::{self, CallParams};
use dotvoice::proto::ServerMsg;
use dotvoice::runtime::{DeviceEvent, Runtime};
use dotvoice::tools::Toolbox;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

type Log = Arc<Mutex<Vec<String>>>;

static ENV: Once = Once::new();
fn env() {
    ENV.call_once(|| unsafe {
        std::env::set_var("DV_TEST_KEY", "test-key");
        std::env::set_var("DV_TEST_HA", "ha-token");
        std::env::set_var("DV_TEST_TOPIC", "secret-topic");
        std::env::set_var("DV_TEST_CTL", "0123456789abcdef0123");
    });
}

fn tmpdir(name: &str) -> String {
    let d = std::env::temp_dir().join(format!("dotvoice-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.display().to_string()
}

/// Общие куски конфига: состояние во временной папке.
fn base_toml(name: &str) -> String {
    let d = tmpdir(name);
    format!(
        "[assistant]\nstate_dir = \"{d}\"\ntimezone = \"America/Los_Angeles\"\n[control]\nmode_file = \"{d}/mode\"\ntoken_env = \"DV_TEST_CTL\"\n"
    )
}

async fn ntfy(State(log): State<Log>, Json(v): Json<Value>) -> &'static str {
    log.lock().unwrap().push(format!(
        "ntfy:{}:{}",
        v["topic"].as_str().unwrap_or(""),
        v["title"].as_str().unwrap_or("")
    ));
    "ok"
}

async fn service(
    State(log): State<Log>,
    Path((d, s)): Path<(String, String)>,
    Json(v): Json<Value>,
) -> Json<Value> {
    log.lock().unwrap().push(format!(
        "svc:{d}.{s}:{}:{}",
        v["entity_id"].as_str().unwrap_or(""),
        v["media_id"].as_str().unwrap_or("")
    ));
    Json(json!([]))
}

async fn piper(State(log): State<Log>, Json(v): Json<Value>) -> Vec<u8> {
    log.lock().unwrap().push(format!(
        "piper:{}:{}",
        v["text"].as_str().unwrap_or(""),
        v["voice"].as_str().unwrap_or("")
    ));
    dotvoice::dsp::wav_encode(&dotvoice::dsp::tone(300.0, 300, 22_050, 0.3), 22_050)
}

async fn fake_http() -> (String, Log) {
    let log: Log = Arc::default();
    let app = Router::new()
        .route("/", post(ntfy))
        .route("/api/services/{d}/{s}", post(service))
        .route("/synthesize", post(piper))
        .with_state(Arc::clone(&log));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (base, log)
}

fn has(log: &Log, prefix: &str) -> bool {
    log.lock().unwrap().iter().any(|l| l.starts_with(prefix))
}

async fn wait_log(log: &Log, prefix: &str) {
    for _ in 0..50 {
        if has(log, prefix) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("нет {prefix} в {:?}", log.lock().unwrap());
}

/// Звонок на runtime; вернуть все события до End (или до таймаута) и сэмплы динамика.
async fn call(rt: Arc<Runtime>, feed_mic: bool) -> (Vec<ServerMsg>, usize) {
    let (io, mut ch) = engine::channels();
    let task = engine::spawn(CallParams::new(rt, "dot1"), io);
    let mic = ch.mic_tx.clone();
    if feed_mic {
        tokio::spawn(async move {
            for _ in 0..10 {
                if mic
                    .send(dotvoice::dsp::tone(440.0, 80, 16_000, 0.3))
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
    }
    let mut evts = vec![];
    let mut samples = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => break,
            Some(p) = ch.spk_rx.recv() => samples += p.len(),
            e = ch.evt_rx.recv() => match e {
                Some(e) => {
                    let ready = matches!(e, ServerMsg::Ready { .. });
                    let end = matches!(e, ServerMsg::End { .. });
                    evts.push(e);
                    if ready {
                        // Дали поговорить — кладём трубку.
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        let _ = ch.stop_tx.send(true);
                    }
                    if end { break; }
                }
                None => break,
            }
        }
    }
    // Звук и события идут разными каналами: дочитать звук, ушедший до End.
    while let Ok(Some(p)) = tokio::time::timeout(Duration::from_millis(200), ch.spk_rx.recv()).await
    {
        samples += p.len();
    }
    let _ = ch.stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
    (evts, samples)
}

#[tokio::test(flavor = "multi_thread")]
async fn fallback_notice_and_notify() {
    env();
    let (base, log) = fake_http().await;
    let cfg = Config::parse(&format!(
        r#"engine = "openai_realtime"
fallback = ["mock"]
[openai_realtime]
url = "ws://127.0.0.1:1/v1/realtime"
api_key_env = "DV_TEST_KEY"
[notices]
voice = "tones"
[notify]
provider = "ntfy"
ntfy_server = "{base}"
ntfy_topic_env = "DV_TEST_TOPIC"
{}"#,
        base_toml("fallback")
    ))
    .unwrap();
    let rt = Runtime::in_memory(cfg);
    let (evts, samples) = call(Arc::clone(&rt), true).await;
    assert!(
        evts.iter()
            .any(|e| matches!(e, ServerMsg::Ready { engine } if engine == "mock")),
        "запасной mock не поднялся: {evts:?}"
    );
    assert!(samples > 0, "нет сигнала о переходе на запасной");
    // Продолжение разговора: после Ready сервер говорит, сколько ждать.
    assert!(
        evts.iter()
            .any(|e| matches!(e, ServerMsg::FollowUp { seconds: 8, .. })),
        "нет follow_up: {evts:?}"
    );
    assert!(rt.is_down(EngineKind::OpenaiRealtime));
    wait_log(&log, "ntfy:secret-topic:").await;
    // Следующий звонок: упавший движок в конце цепочки.
    assert_eq!(rt.chain(EngineKind::OpenaiRealtime)[0], EngineKind::Mock);
}

#[tokio::test(flavor = "multi_thread")]
async fn budget_skips_paid_engines() {
    env();
    let toml = |fb: &str| {
        format!(
            "engine = \"openai_realtime\"\n{fb}\n[openai_realtime]\napi_key_env = \"DV_TEST_KEY\"\n[notices]\nvoice = \"tones\"\n[budget]\nenabled = true\ndaily_usd = 0.0\nmonthly_usd = 0.0\n{}",
            base_toml("budget")
        )
    };
    // С бесплатным запасным — отвечает он.
    let rt = Runtime::in_memory(Config::parse(&toml("fallback = [\"mock\"]")).unwrap());
    let (evts, _) = call(rt, true).await;
    assert!(
        evts.iter()
            .any(|e| matches!(e, ServerMsg::Ready { engine } if engine == "mock")),
        "{evts:?}"
    );
    // Без запасного — голосовой отказ и End{budget}.
    let rt = Runtime::in_memory(Config::parse(&toml("")).unwrap());
    let (evts, samples) = call(rt, false).await;
    assert!(
        evts.iter()
            .any(|e| matches!(e, ServerMsg::End { reason } if reason == "budget")),
        "{evts:?}"
    );
    assert!(samples > 0, "нет голосового отказа");
}

async fn fake_gemini(log: Log) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let (s, _) = l.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
        // setup
        let Some(Ok(Message::Text(t))) = ws.next().await else {
            panic!("нет setup")
        };
        let v: Value = serde_json::from_str(t.as_str()).unwrap();
        log.lock()
            .unwrap()
            .push(format!("setup:{}", v["setup"]["model"].as_str().unwrap()));
        if let Some(l) = v.pointer("/setup/generationConfig/thinkingConfig/thinkingLevel") {
            log.lock()
                .unwrap()
                .push(format!("think:{}", l.as_str().unwrap()));
        }
        if let Some(b) = v.pointer("/setup/tools/1/functionDeclarations/0/behavior") {
            log.lock()
                .unwrap()
                .push(format!("behavior:{}", b.as_str().unwrap()));
        }
        // Поиск Google на стороне Gemini — первым, наши функции — следом.
        assert_eq!(v["setup"]["tools"][0], json!({"googleSearch": {}}));
        let names: Vec<String> = v["setup"]["tools"][1]["functionDeclarations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["name"].as_str().unwrap().to_string())
            .collect();
        assert!(names.contains(&"set_timer".to_string()), "{names:?}");
        // Gemini шлёт JSON бинарными кадрами.
        ws.send(Message::binary(
            json!({"setupComplete": {}}).to_string().into_bytes(),
        ))
        .await
        .unwrap();
        // Ждём немного звука от колонки.
        let mut audio = 0;
        while audio < 2 {
            if let Some(Ok(Message::Text(t))) = ws.next().await {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["realtimeInput"]["audio"]["mimeType"] == "audio/pcm;rate=16000" {
                    audio += 1;
                }
            }
        }
        log.lock().unwrap().push("audio_in".into());
        let pcm = dotvoice::proto::pcm_to_le(&dotvoice::dsp::tone(300.0, 200, 24_000, 0.3));
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(pcm);
        ws.send(Message::text(json!({"serverContent": {"modelTurn": {"parts": [{"inlineData": {"mimeType": "audio/pcm;rate=24000", "data": data}}]}}}).to_string())).await.unwrap();
        ws.send(Message::text(json!({"toolCall": {"functionCalls": [{"id": "c1", "name": "set_timer", "args": {"seconds": 120}}]}}).to_string())).await.unwrap();
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    if let Some(r) = v.pointer("/toolResponse/functionResponses/0") {
                        if let Some(sc) = r["response"]["scheduling"].as_str() {
                            log.lock().unwrap().push(format!("sched:{sc}"));
                        }
                        log.lock().unwrap().push(format!(
                            "tool:{}:{}",
                            r["id"].as_str().unwrap(),
                            r["response"]["result"].as_str().unwrap()
                        ));
                        ws.send(Message::text(
                            json!({"serverContent": {"turnComplete": true}}).to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                }
                Some(Ok(_)) => {}
                _ => break,
            }
        }
    });
    format!("ws://{addr}/ws")
}

/// Заглушка REST Gemini: список моделей ключа (GET /models).
async fn fake_gemini_rest() -> String {
    let app = Router::new().route(
        "/v1beta/models",
        axum::routing::get(|h: axum::http::HeaderMap| async move {
            assert_eq!(
                h.get("x-goog-api-key").and_then(|v| v.to_str().ok()),
                Some("test-key")
            );
            Json(json!({"models": [
                {"name": "models/gemini-3.8-live", "supportedGenerationMethods": ["bidiGenerateContent"]},
                {"name": "models/gemini-4-live", "supportedGenerationMethods": ["bidiGenerateContent", "countTokens"]},
                {"name": "models/gemini-4-live-translate", "supportedGenerationMethods": ["bidiGenerateContent"]},
                {"name": "models/gemini-5-pro", "supportedGenerationMethods": ["generateContent"]}
            ]}))
        }),
    );
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}/v1beta")
}

#[tokio::test]
async fn gemini_model_fallback() {
    // Список моделей недоступен -> fallback_model.
    let s = dotvoice::config::GeminiSection {
        api_base: "http://127.0.0.1:1/v1beta".into(),
        ..Default::default()
    };
    assert_eq!(
        dotvoice::engine::gemini::resolve_model(&s, "k").await,
        "gemini-3.8-live"
    );
    let s = dotvoice::config::GeminiSection {
        model: "models/gemini-3.8-live-extended-thinking".into(),
        ..Default::default()
    };
    assert_eq!(
        dotvoice::engine::gemini::resolve_model(&s, "k").await,
        "gemini-3.8-live-extended-thinking"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn gemini_live_fake() {
    env();
    let log: Log = Arc::default();
    let url = fake_gemini(Arc::clone(&log)).await;
    let rest = fake_gemini_rest().await;
    let cfg = Config::parse(&format!(
        "engine = \"gemini_live\"\n[gemini_live]\nurl = \"{url}\"\napi_key_env = \"DV_TEST_KEY\"\n\
         api_base = \"{rest}\"\nthinking_level = \"medium\"\nasync_tools = true\n{}",
        base_toml("gemini")
    ))
    .unwrap();
    let rt = Runtime::in_memory(cfg);
    let (io, mut ch) = engine::channels();
    let task = engine::spawn(CallParams::new(Arc::clone(&rt), "dot1"), io);
    let mic = ch.mic_tx.clone();
    tokio::spawn(async move {
        while mic
            .send(dotvoice::dsp::tone(440.0, 80, 16_000, 0.3))
            .await
            .is_ok()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let mut samples = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && !has(&log, "tool:") {
        tokio::select! {
            Some(p) = ch.spk_rx.recv() => samples += p.len(),
            Some(_) = ch.evt_rx.recv() => {}
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
    while let Ok(p) = ch.spk_rx.try_recv() {
        samples += p.len();
    }
    let _ = ch.stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
    assert!(
        has(&log, "setup:models/gemini-4-live"),
        "{:?}",
        log.lock().unwrap()
    );
    assert!(has(&log, "think:MEDIUM"), "{:?}", log.lock().unwrap());
    assert!(has(&log, "behavior:NON_BLOCKING"));
    // Глубокий режим gemini-4-live: scheduling не поддерживается.
    assert!(!has(&log, "sched:"), "{:?}", log.lock().unwrap());
    assert!(has(&log, "audio_in"));
    assert!(
        has(&log, "tool:c1:Таймер на 2 минуты"),
        "{:?}",
        log.lock().unwrap()
    );
    assert!(samples > 9_000, "мало звука из Gemini: {samples}");
    assert_eq!(rt.timers.list().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn control_http_api() {
    env();
    let base = base_toml("control");
    let cfg = Config::parse(&format!("engine = \"mock\"\n{base}")).unwrap();
    let mode_file = cfg.control.mode_file.clone();
    let rt = Runtime::in_memory(cfg);
    let app = dotvoice::control::router(Arc::clone(&rt), "0123456789abcdef0123".into());
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            l,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let http = reqwest::Client::new();
    let r = http.get(format!("{url}/api/status")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let auth = "Bearer 0123456789abcdef0123";
    let post = |path: &str, body: Value| {
        http.post(format!("{url}{path}"))
            .header("authorization", auth)
            .json(&body)
            .send()
    };
    let v: Value = post("/api/mode", json!({"mode": "off"}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["mode"], "off");
    assert_eq!(std::fs::read_to_string(&mode_file).unwrap().trim(), "off");
    assert!(!rt.mode_on());
    let v: Value = post("/api/mode", json!({"mode": "toggle"}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["mode"], "on");
    let v: Value = post("/api/engine", json!({"engine": "mock"}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["engine"], "mock");
    let r = post("/api/engine", json!({"engine": "nope"}))
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let v: Value = post("/api/timers", json!({"seconds": 30, "label": "яйца"}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v.as_array().unwrap().len(), 1);
    let v: Value = post("/api/timers", json!({"time": "7:30", "daily": true}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);
    let v: Value = http
        .delete(format!("{url}/api/timers"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["cancelled"], 2);
    let v: Value = http
        .get(format!("{url}/api/status"))
        .header("authorization", auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["mode"], "on");
    assert_eq!(v["engine"]["engine"], "mock");
}

#[tokio::test(flavor = "multi_thread")]
async fn music_through_home_assistant() {
    env();
    let (base, log) = fake_http().await;
    let cfg = Config::parse(&format!(
        r#"engine = "mock"
[home_assistant]
enabled = true
url = "{base}"
token_env = "DV_TEST_HA"
[music]
enabled = true
default_player = "media_player.echo_kitchen"
players = {{ bedroom = "media_player.echo_bedroom" }}
{}"#,
        base_toml("music")
    ))
    .unwrap();
    let rt = Runtime::in_memory(cfg);
    let tb = Toolbox::new(Arc::clone(&rt), "dot1", true);
    assert!(
        tb.chat_tools()
            .iter()
            .any(|t| t["function"]["name"] == "play_music")
    );
    assert_eq!(
        tb.call("play_music", r#"{"query":"Queen"}"#, "ru").await,
        "Включаю Queen."
    );
    assert!(
        has(
            &log,
            "svc:music_assistant.play_media:media_player.echo_kitchen:Queen"
        ),
        "{:?}",
        log.lock().unwrap()
    );
    let tb2 = Toolbox::new(Arc::clone(&rt), "bedroom", true);
    let intent = dotvoice::intents::parse("поставь на паузу музыку").unwrap();
    assert_eq!(tb2.run(intent, "ru").await, "Пауза.");
    assert!(has(
        &log,
        "svc:media_player.media_pause:media_player.echo_bedroom"
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn piper_tts() {
    env();
    let (base, log) = fake_http().await;
    let cfg = Config::parse(&format!(
        "engine = \"mock\"\n[pipeline.tts]\nprovider = \"piper\"\nbase_url = \"{base}\"\nvoice = \"ru_RU-irina-medium\"\nvoices = {{ en = \"en_US-amy-medium\" }}\n"
    ))
    .unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let http = reqwest::Client::new();
    let tts = dotvoice::engine::providers::tts_for_lang(&cfg.pipeline.tts, "en");
    dotvoice::engine::providers::speak(&http, &tts, "en", "Hello", &tx)
        .await
        .unwrap();
    drop(tx);
    let mut n = 0;
    while let Some(p) = rx.recv().await {
        n += p.len();
    }
    // 300 мс при 48 kHz.
    assert!(n > 12_000, "мало звука из Piper: {n}");
    assert!(
        has(&log, "piper:Hello:en_US-amy-medium"),
        "{:?}",
        log.lock().unwrap()
    );
}

async fn recv_type(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    pred: impl Fn(&Value) -> bool,
) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(Ok(Message::Text(t))) = ws.next().await {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if pred(&v) {
                    return v;
                }
            }
        }
    })
    .await
    .expect("не дождался сообщения")
}

#[tokio::test(flavor = "multi_thread")]
async fn edge_volume_ring_and_off_mode() {
    env();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let section = EdgeSection {
        listen: format!("127.0.0.1:{port}"),
        ..Default::default()
    };
    let rt = Runtime::in_memory(
        Config::parse(&format!("engine = \"mock\"\n{}", base_toml("edge4"))).unwrap(),
    );
    tokio::spawn(dotvoice::edge::serve(Arc::new(section), Arc::clone(&rt)));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (mut ctl, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/control"))
        .await
        .unwrap();
    ctl.send(Message::text(
        json!({"type": "register", "device_id": "echo4", "capabilities": ["oww_local_only"]})
            .to_string(),
    ))
    .await
    .unwrap();
    recv_type(&mut ctl, |v| v["type"] == "config").await;
    // Будильник звенит только при обеих плоскостях Echo (84b31d4).
    let (_data, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/data"))
        .await
        .unwrap();

    // Громкость: 100% -> 127, затем шаг вниз.
    rt.events
        .send(DeviceEvent::Volume {
            device_id: "echo4".into(),
            level: Some(1.0),
            step: 0,
        })
        .unwrap();
    assert_eq!(
        recv_type(&mut ctl, |v| v["type"] == "volume_set").await["level"],
        127
    );
    rt.events
        .send(DeviceEvent::Volume {
            device_id: String::new(),
            level: None,
            step: -1,
        })
        .unwrap();
    let l = recv_type(&mut ctl, |v| v["type"] == "volume_set").await["level"]
        .as_u64()
        .unwrap();
    assert!((100..127).contains(&l), "{l}");

    // Ночь: громче ночного уровня — убавить; тише — не трогать.
    // Утро: тише дневного — прибавить; громче — не трогать.
    rt.events
        .send(DeviceEvent::VolumeLimit {
            min: None,
            max: Some(0.2),
        })
        .unwrap();
    let night = dotvoice::edge::ha_volume_to_device(0.2);
    assert_eq!(
        recv_type(&mut ctl, |v| v["type"] == "volume_set").await["level"],
        night
    );
    rt.events
        .send(DeviceEvent::Volume {
            device_id: String::new(),
            level: Some(0.1),
            step: 0,
        })
        .unwrap();
    recv_type(&mut ctl, |v| v["type"] == "volume_set").await;
    rt.events
        .send(DeviceEvent::VolumeLimit {
            min: None,
            max: Some(0.2),
        })
        .unwrap();
    // Следующий volume_set — от этой команды, а не от ночи.
    rt.events
        .send(DeviceEvent::Volume {
            device_id: String::new(),
            level: Some(0.0),
            step: 0,
        })
        .unwrap();
    assert_eq!(
        recv_type(&mut ctl, |v| v["type"] == "volume_set").await["level"],
        dotvoice::edge::ha_volume_to_device(0.0)
    );
    rt.events
        .send(DeviceEvent::VolumeLimit {
            min: Some(0.5),
            max: None,
        })
        .unwrap();
    assert_eq!(
        recv_type(&mut ctl, |v| v["type"] == "volume_set").await["level"],
        dotvoice::edge::ha_volume_to_device(0.5)
    );
    rt.events
        .send(DeviceEvent::Volume {
            device_id: String::new(),
            level: Some(0.8),
            step: 0,
        })
        .unwrap();
    recv_type(&mut ctl, |v| v["type"] == "volume_set").await;
    rt.events
        .send(DeviceEvent::VolumeLimit {
            min: Some(0.5),
            max: None,
        })
        .unwrap();
    rt.events
        .send(DeviceEvent::Volume {
            device_id: String::new(),
            level: Some(0.7),
            step: 0,
        })
        .unwrap();
    assert_eq!(
        recv_type(&mut ctl, |v| v["type"] == "volume_set").await["level"],
        dotvoice::edge::ha_volume_to_device(0.7)
    );

    // Будильник: красный свет, wake гасит без звонка ассистента.
    rt.events
        .send(DeviceEvent::Ring {
            device_id: String::new(),
            kind: "alarm".into(),
            label: String::new(),
            volume: None,
            tone: String::new(),
        })
        .unwrap();
    recv_type(&mut ctl, |v| {
        v["type"] == "led_anim" && v["anim"]["pattern"] == "pulse"
    })
    .await;
    // Второй звонок поверх первого: первый, уходя, не должен стереть второй
    // (иначе его не погасить словом).
    rt.events
        .send(DeviceEvent::Ring {
            device_id: String::new(),
            kind: "timer".into(),
            label: String::new(),
            volume: None,
            tone: String::new(),
        })
        .unwrap();
    recv_type(&mut ctl, |v| {
        v["type"] == "led_anim" && v["anim"]["pattern"] == "pulse"
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    ctl.send(Message::text(
        json!({"type": "oww_wake", "session": 3}).to_string(),
    ))
    .await
    .unwrap();
    let c = recv_type(&mut ctl, |v| v["type"] == "listen_close").await;
    assert_eq!(c["reason"], "ring_dismissed");

    // Выключенный ассистент: wake закрывает сессию, звонка нет.
    rt.set_mode(false).unwrap();
    ctl.send(Message::text(
        json!({"type": "oww_wake", "session": 4}).to_string(),
    ))
    .await
    .unwrap();
    let c = recv_type(&mut ctl, |v| {
        v["type"] == "listen_close" || v["type"] == "listen_ack"
    })
    .await;
    assert_eq!(c["type"], "listen_close");
    assert_eq!(c["reason"], "assistant_off");
    rt.set_mode(true).unwrap();
}

fn bundle(c: &Config, kind: EngineKind) -> dotvoice::bundles::Bundle {
    dotvoice::bundles::Bundle::from_config(c, kind)
}

/// Связки со страницы: у основной нет ключа — отвечает запасная, на
/// странице видно, какая отвечает и почему.
#[tokio::test(flavor = "multi_thread")]
async fn bundle_backup_when_primary_has_no_key() {
    env();
    let cfg = Config::parse(&format!(
        "engine = \"mock\"\n[pipeline.stt]\napi_key_env = \"DV_NO_SUCH_KEY_1\"\n[notices]\nvoice = \"tones\"\n{}",
        base_toml("bundle-key")
    ))
    .unwrap();
    let rt = Runtime::in_memory(cfg.clone());
    rt.set_bundles(Some(dotvoice::bundles::Bundles {
        primary: bundle(&cfg, EngineKind::Pipeline),
        backup: Some(bundle(&cfg, EngineKind::Mock)),
    }))
    .unwrap();
    // Ещё до звонка страница знает, что основной не хватает ключа.
    let st = rt.bundle_status();
    assert_eq!(st["active"], "backup", "{st}");
    assert_eq!(st["primary"]["reason"], "нет ключа DV_NO_SUCH_KEY_1");

    let (evts, samples) = call(Arc::clone(&rt), false).await;
    assert!(
        evts.iter()
            .any(|e| matches!(e, ServerMsg::Ready { engine } if engine == "mock")),
        "запасная не ответила: {evts:?}"
    );
    assert!(samples > 0, "нет сигнала о переходе на запасную");
    let st = rt.bundle_status();
    assert_eq!(st["primary"]["down"], true);
    assert_eq!(
        st["last_switch"]["reason"], "нет ключа DV_NO_SUCH_KEY_1",
        "{st}"
    );
    assert!(
        st["last_switch"]["to"]
            .as_str()
            .unwrap()
            .starts_with("запасная"),
        "{st}"
    );
    // Следующий звонок сразу с запасной.
    assert_eq!(
        rt.chain_slots(dotvoice::runtime::Slot::Primary)[0],
        dotvoice::runtime::Slot::Backup
    );
    // Сохранение связок снимает отметку «недоступна»: новые настройки
    // пробуются сразу.
    rt.set_bundles(Some(dotvoice::bundles::Bundles {
        primary: bundle(&cfg, EngineKind::Mock),
        backup: None,
    }))
    .unwrap();
    assert_eq!(rt.bundle_status()["active"], "primary");
}

/// Сборка готова, но первый ход не удался (распознавание не отвечает) —
/// звонок переходит на запасную, а не извиняется на каждый ход.
#[tokio::test(flavor = "multi_thread")]
async fn bundle_backup_when_first_turn_fails() {
    env();
    let cfg = Config::parse(&format!(
        "engine = \"mock\"\n[pipeline.stt]\nbase_url = \"http://127.0.0.1:1\"\n[pipeline.llm]\nbase_url = \"http://127.0.0.1:1\"\n[pipeline.tts]\nbase_url = \"http://127.0.0.1:1\"\n[notices]\nvoice = \"tones\"\n{}",
        base_toml("bundle-turn")
    ))
    .unwrap();
    let rt = Runtime::in_memory(cfg.clone());
    rt.set_bundles(Some(dotvoice::bundles::Bundles {
        primary: bundle(&cfg, EngineKind::Pipeline),
        backup: Some(bundle(&cfg, EngineKind::Mock)),
    }))
    .unwrap();
    let (io, mut ch) = engine::channels();
    let task = engine::spawn(CallParams::new(Arc::clone(&rt), "dot1"), io);
    let mic = ch.mic_tx.clone();
    tokio::spawn(async move {
        // Фраза 0.8 с, потом тишина: конвейер отправит её на распознавание.
        for i in 0..60 {
            let f = if i < 10 {
                dotvoice::dsp::tone(440.0, 80, 16_000, 0.3)
            } else {
                vec![0i16; 1280]
            };
            if mic.send(f).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let mut ready = vec![];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while let Ok(Some(e)) = tokio::time::timeout_at(deadline, ch.evt_rx.recv()).await {
        if let ServerMsg::Ready { engine } = &e {
            ready.push(engine.clone());
            if engine == "mock" {
                break;
            }
        }
    }
    let _ = ch.stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
    assert_eq!(
        ready,
        vec!["pipeline", "mock"],
        "звонок не перешёл на запасную"
    );
    let st = rt.bundle_status();
    assert_eq!(st["last_switch"]["reason"], "нет связи с сервисом", "{st}");
}

/// Громкость переживает перезапуск: ночь после рестарта сравнивает с настоящей,
/// а не с серединой шкалы, и тихую громкость не поднимает.
#[tokio::test(flavor = "multi_thread")]
async fn edge_volume_survives_restart() {
    env();
    let toml = format!("engine = \"mock\"\n{}", base_toml("edgevol"));
    for (round, expect) in [(0, None), (1, Some(0.0f32))] {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let section = EdgeSection {
            listen: format!("127.0.0.1:{port}"),
            ..Default::default()
        };
        let rt = Runtime::new(Config::parse(&toml).unwrap()).unwrap();
        tokio::spawn(dotvoice::edge::serve(Arc::new(section), Arc::clone(&rt)));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let (mut ctl, _) =
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/control"))
                .await
                .unwrap();
        ctl.send(Message::text(
            json!({"type": "register", "device_id": "echovol", "capabilities": ["oww_local_only"]})
                .to_string(),
        ))
        .await
        .unwrap();
        recv_type(&mut ctl, |v| v["type"] == "config").await;
        if round == 0 {
            // До рестарта: человек сделал совсем тихо.
            rt.events
                .send(DeviceEvent::Volume {
                    device_id: String::new(),
                    level: Some(0.1),
                    step: 0,
                })
                .unwrap();
            recv_type(&mut ctl, |v| v["type"] == "volume_set").await;
            continue;
        }
        // После рестарта: начало ночи (не громче 0,2) ничего не шлёт.
        rt.events
            .send(DeviceEvent::VolumeLimit {
                min: None,
                max: Some(0.2),
            })
            .unwrap();
        rt.events
            .send(DeviceEvent::Volume {
                device_id: String::new(),
                level: expect,
                step: 0,
            })
            .unwrap();
        assert_eq!(
            recv_type(&mut ctl, |v| v["type"] == "volume_set").await["level"],
            dotvoice::edge::ha_volume_to_device(0.0)
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn edge_volume_buttons_below_floor_and_seed() {
    env();
    let toml = format!("engine = \"mock\"\n{}", base_toml("edgebtn"));
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let section = EdgeSection {
        listen: format!("127.0.0.1:{port}"),
        ..Default::default()
    };
    let rt = Runtime::new(Config::parse(&toml).unwrap()).unwrap();
    rt.state.save("volume-v2.json", &Some(0.2f32));
    tokio::spawn(dotvoice::edge::serve(Arc::new(section), Arc::clone(&rt)));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (mut ctl, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/control"))
        .await
        .unwrap();
    ctl.send(Message::text(
        json!({"type": "register", "device_id": "echobtn", "capabilities": ["oww_local_only"]})
            .to_string(),
    ))
    .await
    .unwrap();
    // Перезагрузка Echo: громкость берётся у dotvoice, а не из startupVolume конфига.
    let cfg = recv_type(&mut ctl, |v| v["type"] == "config").await;
    let quiet = dotvoice::volume::scale_to_level(0.2);
    assert_eq!(cfg["startupVolume"], quiet);
    assert!(quiet < dotvoice::volume::BUTTON_FLOOR);
    let state = |l: u8| Message::text(json!({"type": "volume_state", "level": l}).to_string());
    // Echo применила наш уровень: эхо не считается кнопкой.
    ctl.send(state(quiet)).await.unwrap();
    // «Тише»: Echo прыгает на порог 57, следом 55 — значит, оба нажатия вниз.
    ctl.send(state(57)).await.unwrap();
    ctl.send(state(55)).await.unwrap();
    let l = recv_type(&mut ctl, |v| v["type"] == "volume_set").await["level"]
        .as_u64()
        .unwrap();
    assert_eq!(l, (quiet - 8) as u64);
    ctl.send(state(l as u8)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let v: Option<f32> = rt.state.load("volume-v2.json");
    assert_eq!(dotvoice::volume::scale_to_level(v.unwrap()), l as u8);
}
