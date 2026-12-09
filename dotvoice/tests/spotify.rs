//! Spotify (S5 + S6):
//! - S5: приёмник пишет PCM в fifo -> dotvoice запускает поток «Spotify» (0x04)
//!   и заканчивает после `idle_s` тишины; при одновременной работе AirPlay и
//!   Spotify играет начавший позже.
//! - S6: Spotify Web API (OAuth refresh + кэш, 401 refresh, поиск, выбор
//!   устройства, старт, пауза, дальше, назад, «что играет», отсутствие
//!   устройства -> перезапуск и повтор).

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use dotvoice::config::{Config, EdgeSection};
use dotvoice::intents::{self, Intent, MusicAction};
use dotvoice::runtime::Runtime;
use dotvoice::spotify::{PlayOutcome, SpotifyClient, SpotifyControl};
use dotvoice::tools::Toolbox;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn tmp_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("dotvoice-sp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn edge(rt: &Arc<Runtime>) -> Ws {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let section = EdgeSection {
        listen: format!("127.0.0.1:{port}"),
        ..Default::default()
    };
    tokio::spawn(dotvoice::edge::serve(Arc::new(section), Arc::clone(rt)));
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (mut ctl, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/control"))
        .await
        .unwrap();
    ctl.send(Message::text(
        json!({"type": "register", "device_id": "echo-sp",
               "capabilities": ["oww_local_only", "audio_mix"]})
        .to_string(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(m)) = ctl.next().await {
            if let Message::Text(t) = m {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["type"] == "config" {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    tokio::spawn(async move { while ctl.next().await.is_some() {} });
    let (data, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/data"))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    data
}

async fn wait_frame(ws: &mut Ws, kind: u8) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(Ok(Message::Binary(b))) = ws.next().await
                && b.first() == Some(&kind)
            {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("нет кадра {kind:#x}"))
}

async fn open_writer(pipe: &str) -> std::fs::File {
    for _ in 0..50 {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(pipe) {
            return f;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("fifo {pipe} не появился");
}

async fn write_pcm(f: std::fs::File, ms: u64) -> std::fs::File {
    tokio::task::spawn_blocking(move || {
        let mut f = f;
        let frame: Vec<u8> = (0..882u32)
            .flat_map(|i| {
                let v = ((i as f32 * 0.05).sin() * 6000.0) as i16;
                let b = v.to_le_bytes();
                [b[0], b[1], b[0], b[1]]
            })
            .collect();
        for _ in 0..ms / 20 {
            let _ = f.write_all(&frame);
            std::thread::sleep(Duration::from_millis(20));
        }
        f
    })
    .await
    .unwrap()
}

/// S5: поддельный приёмник (процесс `command`) пишет PCM в fifo -> dotvoice
/// начинает поток «Spotify» (кадры 0x04) и заканчивает его (0x05) после `idle_s` тишины.
#[tokio::test(flavor = "multi_thread")]
async fn fake_receiver_starts_spotify_stream_and_ends_on_idle() {
    let d = tmp_dir("s5-fake");
    let pipe = format!("{}/spotify.fifo", d.display());
    // Поддельный процесс: пишет ~0.5 с сырого PCM в $PULSE_FIFO_PATH и затем молчит 5 с.
    let script = format!(
        "dd if=/dev/zero bs=3528 count=25 2>/dev/null > \"$PULSE_FIFO_PATH\"; sleep 5"
    );
    let dd = d.display();
    let cfg = Config::parse(&format!(
        r#"engine = "mock"
[assistant]
state_dir = "{dd}"
[control]
mode_file = "{dd}/mode"
[spotify]
enabled = true
pipe = "{pipe}"
command = "/bin/sh"
args = ["-c", '{script}']
idle_s = 1
"#
    ))
    .unwrap();
    let rt = Runtime::in_memory(cfg);
    let mut data = edge(&rt).await;
    let runner = tokio::spawn(dotvoice::spotify::run(
        rt.cfg.spotify.clone(),
        Arc::clone(&rt.media),
        rt.spotify_ctrl.clone(),
    ));

    wait_frame(&mut data, 0x04).await;
    let now = rt.media.now().expect("должен играть Spotify");
    assert_eq!(now.kind, "spotify");
    assert_eq!(now.title, "Spotify");

    // После тишины > idle_s поток заканчивается (EOS 0x05).
    tokio::time::sleep(Duration::from_millis(1600)).await;
    wait_frame(&mut data, 0x05).await;
    assert!(rt.media.now().is_none());
    runner.abort();
}

/// S5: AirPlay и Spotify одновременно — играет тот, кто начал позже.
#[tokio::test(flavor = "multi_thread")]
async fn airplay_and_spotify_later_wins() {
    let d = tmp_dir("s5-preempt");
    let ap_pipe = format!("{}/airplay.fifo", d.display());
    let sp_pipe = format!("{}/spotify.fifo", d.display());
    let dd = d.display();
    let cfg = Config::parse(&format!(
        r#"engine = "mock"
[assistant]
state_dir = "{dd}"
[control]
mode_file = "{dd}/mode"
[airplay]
enabled = true
pipe = "{ap_pipe}"
idle_s = 1
[spotify]
enabled = true
pipe = "{sp_pipe}"
idle_s = 1
"#
    ))
    .unwrap();
    let rt = Runtime::in_memory(cfg);
    let _data = edge(&rt).await;
    tokio::spawn(dotvoice::airplay::run(
        rt.cfg.airplay.clone(),
        Arc::clone(&rt.media),
    ));
    tokio::spawn(dotvoice::spotify::run(
        rt.cfg.spotify.clone(),
        Arc::clone(&rt.media),
        rt.spotify_ctrl.clone(),
    ));
    let ap_w = open_writer(&ap_pipe).await;
    let sp_w = open_writer(&sp_pipe).await;

    // 1. Начинает Spotify.
    let sp_w = write_pcm(sp_w, 300).await;
    assert_eq!(rt.media.now().unwrap().kind, "spotify");

    // 2. Поверх начинает AirPlay -> побеждает AirPlay.
    let ap_w = write_pcm(ap_w, 300).await;
    assert_eq!(rt.media.now().unwrap().kind, "airplay");

    // 3. Пока Spotify продолжает писать без паузы, он уступает AirPlay.
    let sp_w = write_pcm(sp_w, 200).await;
    assert_eq!(rt.media.now().unwrap().kind, "airplay");

    // 4. Явный старт Spotify (например, голосом через Web API -> unmute) перебивает AirPlay.
    rt.spotify_ctrl.unmute.store(true, Ordering::SeqCst);
    let _sp_w = write_pcm(sp_w, 300).await;
    assert_eq!(rt.media.now().unwrap().kind, "spotify");
    let _ap_w = ap_w;
}

// ---------------------------------------------------------------- S6 fake Web API

#[derive(Default)]
struct FakeSpotify {
    token_calls: AtomicUsize,
    valid_token: Mutex<String>,
    fail_next_with_401: AtomicBool,
    devices_available: AtomicBool,
    appear_after_devices_call: AtomicUsize,
    devices_calls: AtomicUsize,
    now_playing: Mutex<Option<Value>>,
    log: Mutex<Vec<String>>,
}

async fn fake_token(State(st): State<Arc<FakeSpotify>>) -> (StatusCode, Json<Value>) {
    let n = st.token_calls.fetch_add(1, Ordering::SeqCst) + 1;
    let tok = format!("tok-{n}");
    *st.valid_token.lock().unwrap() = tok.clone();
    st.log.lock().unwrap().push(format!("token:{n}"));
    (
        StatusCode::OK,
        Json(json!({
            "access_token": tok,
            "token_type": "Bearer",
            "expires_in": 3600
        })),
    )
}

fn check_auth(st: &FakeSpotify, headers: &HeaderMap) -> bool {
    if st.fail_next_with_401.swap(false, Ordering::SeqCst) {
        return false;
    }
    let want = format!("Bearer {}", st.valid_token.lock().unwrap());
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| h == want)
}

async fn fake_search(
    State(st): State<Arc<FakeSpotify>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    if !check_auth(&st, &headers) {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "expired"})));
    }
    let query = q.get("q").cloned().unwrap_or_default();
    let limit: u32 = q
        .get("limit")
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    assert!(limit <= 10, "Spotify 2026 Dev Mode max limit is 10, got {limit}");
    st.log.lock().unwrap().push(format!("search:{query}"));
    if query.to_lowercase().contains("nonexistent") {
        return (
            StatusCode::OK,
            Json(json!({"artists": {"items": []}, "tracks": {"items": []}})),
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "artists": {
                "items": [{
                    "name": "Queen",
                    "uri": "spotify:artist:1dfeR4HaWDbWqFHLkxsg1d"
                }]
            },
            "tracks": {
                "items": [{
                    "name": "Bohemian Rhapsody",
                    "uri": "spotify:track:4u7EnebtmKWzUH433cf5Qv",
                    "artists": [{"name": "Queen"}]
                }]
            }
        })),
    )
}

async fn fake_devices(
    State(st): State<Arc<FakeSpotify>>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    if !check_auth(&st, &headers) {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "expired"})));
    }
    let call = st.devices_calls.fetch_add(1, Ordering::SeqCst) + 1;
    let appear = st.appear_after_devices_call.load(Ordering::SeqCst);
    let visible = st.devices_available.load(Ordering::SeqCst) || (appear > 0 && call >= appear);
    st.log
        .lock()
        .unwrap()
        .push(format!("devices:{call}:{visible}"));
    if visible {
        (
            StatusCode::OK,
            Json(json!({
                "devices": [
                    {"id": "other-phone", "name": "iPhone", "is_active": false},
                    {"id": "echo-dev-42", "name": "Echo", "is_active": false}
                ]
            })),
        )
    } else {
        (StatusCode::OK, Json(json!({"devices": []})))
    }
}

async fn fake_play(
    State(st): State<Arc<FakeSpotify>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    body: String,
) -> StatusCode {
    if !check_auth(&st, &headers) {
        return StatusCode::UNAUTHORIZED;
    }
    let dev = q.get("device_id").cloned().unwrap_or_default();
    st.log.lock().unwrap().push(format!("play:{dev}:{body}"));
    StatusCode::NO_CONTENT
}

async fn fake_pause(State(st): State<Arc<FakeSpotify>>, headers: HeaderMap) -> StatusCode {
    if !check_auth(&st, &headers) {
        return StatusCode::UNAUTHORIZED;
    }
    st.log.lock().unwrap().push("pause".into());
    StatusCode::NO_CONTENT
}

async fn fake_next(State(st): State<Arc<FakeSpotify>>, headers: HeaderMap) -> StatusCode {
    if !check_auth(&st, &headers) {
        return StatusCode::UNAUTHORIZED;
    }
    st.log.lock().unwrap().push("next".into());
    StatusCode::NO_CONTENT
}

async fn fake_prev(State(st): State<Arc<FakeSpotify>>, headers: HeaderMap) -> StatusCode {
    if !check_auth(&st, &headers) {
        return StatusCode::UNAUTHORIZED;
    }
    st.log.lock().unwrap().push("previous".into());
    StatusCode::NO_CONTENT
}

async fn fake_currently_playing(
    State(st): State<Arc<FakeSpotify>>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    if !check_auth(&st, &headers) {
        return (StatusCode::UNAUTHORIZED, Json(json!({"error": "expired"})));
    }
    match st.now_playing.lock().unwrap().clone() {
        Some(v) => (StatusCode::OK, Json(v)),
        None => (StatusCode::NO_CONTENT, Json(json!({}))),
    }
}

async fn start_fake_spotify(st: Arc<FakeSpotify>) -> String {
    let app = Router::new()
        .route("/api/token", post(fake_token))
        .route("/v1/search", get(fake_search))
        .route("/v1/me/player/devices", get(fake_devices))
        .route("/v1/me/player/play", put(fake_play))
        .route("/v1/me/player/pause", put(fake_pause))
        .route("/v1/me/player/next", post(fake_next))
        .route("/v1/me/player/previous", post(fake_prev))
        .route("/v1/me/player/currently-playing", get(fake_currently_playing))
        .with_state(st);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(l, app).await.unwrap();
    });
    base
}

/// S6: поиск, выбор устройства, старт, пауза, дальше, назад, «что играет», истёкший токен (401).
#[tokio::test(flavor = "multi_thread")]
async fn spotify_web_api_flow_and_token_refresh() {
    let st = Arc::new(FakeSpotify::default());
    st.devices_available.store(true, Ordering::SeqCst);
    *st.now_playing.lock().unwrap() = Some(json!({
        "is_playing": true,
        "item": {
            "name": "Bohemian Rhapsody",
            "artists": [{"name": "Queen"}]
        }
    }));
    let base = start_fake_spotify(Arc::clone(&st)).await;
    let d = tmp_dir("s6-flow");
    let dd = d.display();
    let mut cfg = Config::parse(&format!(
        r#"engine = "mock"
[assistant]
state_dir = "{dd}"
[control]
mode_file = "{dd}/mode"
[spotify]
enabled = true
name = "Echo"
accounts_url = "{base}"
api_base = "{base}/v1"
"#
    ))
    .unwrap();
    let ctrl = SpotifyControl::default();
    let client = Arc::new(
        SpotifyClient::new(
            &cfg.spotify,
            "cid".into(),
            "csec".into(),
            "rtok".into(),
            ctrl.clone(),
        )
        .unwrap()
        .with_retry_delay(Duration::from_millis(50)),
    );
    // Проверка через Toolbox (все 3 пути: intents + chat/realtime/gemini tools).
    cfg.spotify.enabled = true;
    let mut rt = Runtime::in_memory(cfg);
    Arc::get_mut(&mut rt).unwrap().spotify = Some(Arc::clone(&client));
    let tb = Toolbox::new(Arc::clone(&rt), "echo-1", false);

    // Инструменты play_music, music_control (с previous) и now_playing доступны всем движкам.
    let chat_names: Vec<String> = tb
        .chat_tools()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().into())
        .collect();
    assert!(chat_names.contains(&"play_music".into()));
    assert!(chat_names.contains(&"music_control".into()));
    assert!(chat_names.contains(&"now_playing".into()));
    assert!(tb.realtime_tools().iter().any(|t| t["name"] == "play_music"));
    assert!(tb.gemini_tools()[0]["functionDeclarations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "now_playing"));

    // 1. «включи Queen» -> поиск + выбор Echo + context_uri артиста.
    let intent = intents::parse("включи Queen").unwrap();
    assert!(tb.accepts(&intent));
    let reply = tb.run(intent, "ru").await;
    assert_eq!(reply, "Включаю Queen.");
    assert_eq!(st.token_calls.load(Ordering::SeqCst), 1);

    // 2. Повторный вызов использует кэш токена (без нового /api/token).
    let reply = tb
        .call("play_music", r#"{"query":"Bohemian Rhapsody","media_type":"track"}"#, "en")
        .await;
    assert_eq!(reply, "Playing Bohemian Rhapsody — Queen.");
    assert_eq!(st.token_calls.load(Ordering::SeqCst), 1);

    // 3. При активном локальном потоке kind="spotify" команды pause/next/previous идут в Web API.
    let _tx = rt.media.play_live("spotify", "Spotify", "").unwrap();
    assert_eq!(tb.run(intents::parse("пауза").unwrap(), "ru").await, "Пауза.");
    assert_eq!(tb.run(intents::parse("дальше").unwrap(), "ru").await, "Следующий.");
    assert_eq!(tb.run(intents::parse("назад").unwrap(), "ru").await, "Предыдущий.");

    // 4. «что играет» возвращает трек и артиста.
    assert_eq!(
        tb.run(intents::parse("что играет").unwrap(), "ru").await,
        "Сейчас играет Bohemian Rhapsody — Queen."
    );
    assert_eq!(
        tb.run(intents::parse("what's playing").unwrap(), "en").await,
        "Now playing Bohemian Rhapsody by Queen."
    );

    // 5. Истёкший токен (401) -> автоматическое обновление и успешный повтор.
    st.fail_next_with_401.store(true, Ordering::SeqCst);
    assert_eq!(tb.run(Intent::Music(MusicAction::Next), "en").await, "Next.");
    assert_eq!(st.token_calls.load(Ordering::SeqCst), 2);

    // 6. Проверяем запросы к Web API (artist -> context_uri, track -> uris).
    let log = st.log.lock().unwrap().clone();
    assert!(
        log.iter()
            .any(|l| l.starts_with("play:echo-dev-42:") && l.contains("context_uri") && l.contains("spotify:artist:")),
        "{log:?}"
    );
    assert!(
        log.iter()
            .any(|l| l.starts_with("play:echo-dev-42:") && l.contains("uris") && l.contains("spotify:track:")),
        "{log:?}"
    );
    assert!(log.contains(&"pause".into()));
    assert!(log.contains(&"next".into()));
    assert!(log.contains(&"previous".into()));
}

/// S6: устройства нет в списке -> один перезапуск и повтор; если всё равно нет — «Spotify сейчас недоступен».
#[tokio::test(flavor = "multi_thread")]
async fn spotify_missing_device_restarts_and_retries() {
    // Сценарий А: устройство появляется после перезапуска (на 2-м вызове /devices).
    let st = Arc::new(FakeSpotify::default());
    st.appear_after_devices_call.store(2, Ordering::SeqCst);
    let base = start_fake_spotify(Arc::clone(&st)).await;
    let cfg = Config::parse(&format!(
        "engine = \"mock\"\n[spotify]\nenabled = true\nname = \"Echo\"\naccounts_url = \"{base}\"\napi_base = \"{base}/v1\"\n"
    ))
    .unwrap();
    let ctrl = SpotifyControl::default();
    let restarted = Arc::new(AtomicBool::new(false));
    let r2 = Arc::clone(&restarted);
    let notify = Arc::clone(&ctrl.restart);
    tokio::spawn(async move {
        notify.notified().await;
        r2.store(true, Ordering::SeqCst);
    });
    let client = SpotifyClient::new(&cfg.spotify, "cid".into(), "csec".into(), "rtok".into(), ctrl)
        .unwrap()
        .with_retry_delay(Duration::from_millis(50));

    let out = client.play_query("Queen", None).await.unwrap();
    assert_eq!(out, PlayOutcome::Started("Queen".into()));
    assert!(restarted.load(Ordering::SeqCst), "должен был послать сигнал перезапуска");
    assert_eq!(st.devices_calls.load(Ordering::SeqCst), 2);

    // Сценарий Б: устройства нет и после перезапуска -> «Spotify сейчас недоступен.».
    let st2 = Arc::new(FakeSpotify::default());
    let base2 = start_fake_spotify(Arc::clone(&st2)).await;
    let cfg2 = Config::parse(&format!(
        "engine = \"mock\"\n[spotify]\nenabled = true\nname = \"Echo\"\naccounts_url = \"{base2}\"\napi_base = \"{base2}/v1\"\n"
    ))
    .unwrap();
    let ctrl2 = SpotifyControl::default();
    let client2 = Arc::new(
        SpotifyClient::new(&cfg2.spotify, "cid".into(), "csec".into(), "rtok".into(), ctrl2)
            .unwrap()
            .with_retry_delay(Duration::from_millis(50)),
    );
    let mut rt2 = Runtime::in_memory(cfg2);
    Arc::get_mut(&mut rt2).unwrap().spotify = Some(client2);
    let tb2 = Toolbox::new(rt2, "echo-1", false);
    assert_eq!(
        tb2.run(Intent::PlayMusic("Queen".into()), "ru").await,
        "Spotify сейчас недоступен."
    );
    assert_eq!(st2.devices_calls.load(Ordering::SeqCst), 2);
}
