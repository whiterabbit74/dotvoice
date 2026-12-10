//! Страница управления: отдаётся без токена, API без токена — 401,
//! статус несёт ошибки/настройки/лимиты, таймер отменяется по id.

use dotvoice::config::Config;
use dotvoice::runtime::Runtime;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::net::TcpListener;

const TOKEN: &str = "0123456789abcdef0123";

async fn serve(name: &str) -> (String, Arc<Runtime>) {
    serve_with(name, "").await
}

async fn serve_with(name: &str, extra: &str) -> (String, Arc<Runtime>) {
    unsafe { std::env::set_var("DV_WEB_CTL", TOKEN) };
    let d = std::env::temp_dir().join(format!("dotvoice-web-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let d = d.display();
    // Строки extra до первой секции — верхний уровень конфига.
    let cut = extra
        .find("\n[")
        .map(|i| i + 1)
        .unwrap_or(if extra.starts_with('[') {
            0
        } else {
            extra.len()
        });
    let (top, extra) = extra.split_at(cut);
    let cfg = Config::parse(&format!(
        "engine = \"mock\"\n{top}[assistant]\nstate_dir = \"{d}\"\n[control]\nmode_file = \"{d}/mode\"\ntoken_env = \"DV_WEB_CTL\"\n[budget]\ndaily_usd = 1.5\n{extra}"
    ))
    .unwrap();
    let rt = Runtime::in_memory(cfg);
    let app = dotvoice::control::router(Arc::clone(&rt), TOKEN.into());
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
    (url, rt)
}

#[tokio::test]
async fn page_served_without_token() {
    let (url, _rt) = serve("page").await;
    let r = reqwest::get(format!("{url}/")).await.unwrap();
    assert_eq!(r.status(), 200);
    let h = r.headers().clone();
    assert!(h["content-type"].to_str().unwrap().starts_with("text/html"));
    let csp = h["content-security-policy"].to_str().unwrap();
    assert!(csp.contains("script-src 'self'") && !csp.contains("unsafe"));
    assert_eq!(h["x-content-type-options"], "nosniff");
    let body = r.text().await.unwrap();
    assert!(body.contains("Колонка") && body.contains("app.js"));
    for (p, ct) in [
        ("/theme.js", "javascript"),
        ("/i18n.js", "javascript"),
        ("/app.js", "javascript"),
        ("/voice.js", "javascript"),
        ("/radio.js", "javascript"),
        ("/music.js", "javascript"),
        ("/clock.js", "javascript"),
        ("/app.css", "text/css"),
        ("/manifest.webmanifest", "manifest"),
        ("/icon.svg", "image/svg"),
        ("/icon-180.png", "image/png"),
    ] {
        let r = reqwest::get(format!("{url}{p}")).await.unwrap();
        assert_eq!(r.status(), 200, "{p}");
        assert!(
            r.headers()["content-type"].to_str().unwrap().contains(ct),
            "{p}"
        );
    }
    let r = reqwest::get(format!("{url}/secret.txt")).await.unwrap();
    assert_eq!(r.status(), 404);
}

#[tokio::test]
async fn api_needs_token_and_cancels_timer() {
    let (url, rt) = serve("api").await;
    let http = reqwest::Client::new();
    for p in ["/api/status", "/api/timers"] {
        assert_eq!(
            http.get(format!("{url}{p}")).send().await.unwrap().status(),
            401
        );
    }
    let r = http
        .get(format!("{url}/api/status"))
        .header("authorization", "Bearer wrong-token-wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(
        http.delete(format!("{url}/api/timers/1"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

    let auth = format!("Bearer {TOKEN}");
    rt.log_error("mock", "проверочная ошибка");
    let v: Value = http
        .get(format!("{url}/api/status"))
        .header("authorization", &auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["errors"][0]["message"], "проверочная ошибка");
    assert_eq!(v["budget"]["daily_usd"], 1.5);
    assert!(v["settings"].is_object());

    let v: Value = http
        .post(format!("{url}/api/timers"))
        .header("authorization", &auth)
        .json(&json!({"seconds": 60, "label": "чай"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id = v[0]["id"].as_u64().unwrap();
    let del = |id: u64| {
        http.delete(format!("{url}/api/timers/{id}"))
            .header("authorization", &auth)
            .send()
    };
    assert_eq!(del(id).await.unwrap().status(), 200);
    assert_eq!(del(id).await.unwrap().status(), 404);
    assert!(rt.timers.list().is_empty());
}

#[tokio::test]
async fn alarms_api_crud() {
    let (url, rt) = serve("alarms").await;
    let http = reqwest::Client::new();
    let auth = format!("Bearer {TOKEN}");
    let call = |m: reqwest::Method, path: &str, body: Option<Value>| {
        let mut r = http
            .request(m, format!("{url}{path}"))
            .header("authorization", &auth);
        if let Some(b) = body {
            r = r.json(&b);
        }
        r.send()
    };
    use reqwest::Method;
    let v: Value = call(
        Method::POST,
        "/api/alarms",
        Some(json!({"time": "06:45", "days": [0, 1, 2, 3, 4], "label": "Работа", "tone": "chime"})),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let id = v["added"].as_u64().unwrap();
    let a = &v["alarms"][0];
    assert_eq!(a["days"], 31);
    assert_eq!(a["days_text"], "по будням");
    assert_eq!(a["label"], "Работа");
    assert_eq!(a["tone"], "chime");
    assert_eq!(a["enabled"], true);
    assert!(v["tones"].as_array().unwrap().len() >= 4);
    // Плохая мелодия и плохие дни — 400.
    let r = call(Method::POST, "/api/alarms", Some(json!({"time": "7:00", "tone": "x"})))
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let r = call(Method::PUT, &format!("/api/alarms/{id}"), Some(json!({"days": [9]})))
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    // Выключить и сменить время.
    let v: Value = call(
        Method::PUT,
        &format!("/api/alarms/{id}"),
        Some(json!({"enabled": false, "time": "07:10", "days": 96})),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let a = &v["alarms"][0];
    assert_eq!((a["enabled"].clone(), a["hour"].clone(), a["minute"].clone()), (json!(false), json!(7), json!(10)));
    assert_eq!(a["days_text"], "по выходным");
    // Таймер и «отменить все таймеры» не трогают будильник.
    rt.timers.add_timer(60, "", "");
    let r = call(Method::DELETE, "/api/timers?kind=timer", None).await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(rt.timers.list().len(), 1);
    assert_eq!(
        call(Method::PUT, "/api/alarms/999", Some(json!({"enabled": true})))
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(call(Method::DELETE, &format!("/api/alarms/{id}"), None).await.unwrap().status(), 200);
    assert!(rt.timers.list().is_empty());
}

#[tokio::test]
async fn api_media_scene_led_and_sound() {
    let (url, rt) = serve_with(
        "media",
        "[[scenes]]\nname = \"night\"\nphrases = [\"спокойной ночи\"]\nvolume = 2\n",
    )
    .await;
    let mut ev = rt.events.subscribe();
    let http = reqwest::Client::new();
    let post = |p: &str, body: Value| {
        http.post(format!("{url}{p}"))
            .header("authorization", format!("Bearer {TOKEN}"))
            .json(&body)
            .send()
    };
    // Без токена — 401.
    assert_eq!(
        http.post(format!("{url}/api/media"))
            .json(&json!({"action": "stop"}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    // Звук для сна: поток PCM для колонки.
    let r = post(
        "/api/media",
        json!({"action": "sound", "name": "rain", "minutes": 5}),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["now"]["kind"], "sound");
    let run_id = loop {
        if let dotvoice::runtime::DeviceEvent::Media {
            play: true, run_id, ..
        } = ev.recv().await.unwrap()
        {
            break run_id;
        }
    };
    assert_eq!(run_id, rt.media.run_id());
    let v: Value = post("/api/media", json!({"action": "stop"}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["stopped"], true);
    assert_eq!(
        post("/api/media", json!({"action": "sound", "name": "jazz"}))
            .await
            .unwrap()
            .status(),
        400
    );
    // Кольцо.
    assert_eq!(
        post("/api/led", json!({"pattern": "blink"}))
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        post(
            "/api/led",
            json!({"pattern": "pulse", "color": [255, 0, 0]})
        )
        .await
        .unwrap()
        .status(),
        200
    );
    // Сценарий: неизвестный — 404, известный ставит громкость.
    assert_eq!(
        post("/api/scene", json!({"name": "x"}))
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        post("/api/scene", json!({"name": "night"}))
            .await
            .unwrap()
            .status(),
        200
    );
    let mut led = false;
    let mut vol = false;
    while let Ok(Ok(e)) =
        tokio::time::timeout(std::time::Duration::from_millis(300), ev.recv()).await
    {
        match e {
            dotvoice::runtime::DeviceEvent::Led { anim, .. } => led |= anim["colors"][0][0] == 255,
            dotvoice::runtime::DeviceEvent::Volume { level: Some(l), .. } => {
                vol |= (l - 0.2).abs() < 0.01
            }
            _ => {}
        }
    }
    assert!(led && vol, "led {led} vol {vol}");
    // Без [notify] «найти телефон» — понятная ошибка.
    assert_eq!(
        post("/api/find-phone", json!({})).await.unwrap().status(),
        400
    );
}

/// Связки со страницы: чтение, сохранение без перезапуска, проверка,
/// отказ в опасных настройках; ключи — только есть/нет.
#[tokio::test]
async fn bundles_api() {
    unsafe { std::env::set_var("DV_WEB_SECRET", "super-secret-value-123") };
    let (url, rt) = serve_with(
        "bundles",
        "fallback = [\"gemini_live\"]\n[gemini_live]\napi_key_env = \"DV_WEB_NO_KEY\"\n[pipeline.stt]\napi_key_env = \"DV_WEB_SECRET\"\n",
    )
    .await;
    let http = reqwest::Client::new();
    let auth = format!("Bearer {TOKEN}");
    let get = || async {
        http.get(format!("{url}/api/bundles"))
            .header("authorization", &auth)
            .send()
            .await
            .unwrap()
    };
    assert_eq!(
        http.get(format!("{url}/api/bundles"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let text = get().await.text().await.unwrap();
    assert!(!text.contains("super-secret-value-123"), "ключ утёк");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["stored"], false);
    assert_eq!(v["bundles"]["primary"]["engine"], "mock");
    assert_eq!(v["bundles"]["backup"]["engine"], "gemini_live");
    assert_eq!(v["keys"]["stt"]["openai"]["env"], "DV_WEB_SECRET");
    assert_eq!(v["keys"]["stt"]["openai"]["present"], true);
    assert_eq!(v["status"]["backup"]["reason"], "нет ключа DV_WEB_NO_KEY");

    // Сохранить: основная — сборка с Claude и ElevenLabs, запасная — mock.
    let mut b = v["bundles"].clone();
    b["primary"]["engine"] = json!("pipeline");
    b["primary"]["llm"]["provider"] = json!("anthropic");
    b["primary"]["tts"]["provider"] = json!("elevenlabs");
    b["primary"]["tts"]["voice"] = json!("V123");
    b["primary"]["tts"]["stability"] = json!(0.4);
    b["backup"] = json!({"engine": "mock"});
    let r = http
        .post(format!("{url}/api/bundles"))
        .header("authorization", &auth)
        .json(&b)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let saved: Value = r.json().await.unwrap();
    assert_eq!(saved["stored"], true);
    assert_eq!(saved["bundles"]["primary"]["tts"]["voice"], "V123");
    let (cur, stored) = rt.bundles();
    assert!(stored);
    let applied = cur.primary.apply(&rt.cfg).unwrap();
    assert_eq!(applied.pipeline.tts.api_key_env, "ELEVENLABS_API_KEY");
    assert_eq!(applied.pipeline.tts.stability, Some(0.4));

    // Команду TTS и чужой адрес со страницы не задать.
    let mut bad = b.clone();
    bad["primary"]["tts"]["provider"] = json!("command");
    let r = http
        .post(format!("{url}/api/bundles"))
        .header("authorization", &auth)
        .json(&bad)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let mut bad = b.clone();
    bad["primary"]["tts"]["base_url"] = json!("http://evil.example");
    let r = http
        .post(format!("{url}/api/bundles"))
        .header("authorization", &auth)
        .json(&bad)
        .send()
        .await
        .unwrap();
    assert!(r.status().is_client_error(), "base_url принят");

    // Проверка без сохранения.
    let chk = |bundle: Value| {
        let http = http.clone();
        let (url, auth) = (url.clone(), auth.clone());
        async move {
            http.post(format!("{url}/api/bundles/check"))
                .header("authorization", auth)
                .json(&json!({"bundle": bundle}))
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    let ok = chk(json!({"engine": "mock"})).await;
    assert_eq!(ok["ok"], true, "{ok}");
    assert_eq!(ok["steps"][0]["part"], "voice");
    let no = chk(json!({"engine": "gemini_live"})).await;
    assert_eq!(no["ok"], false);
    assert_eq!(no["steps"][0]["detail"], "нет ключа DV_WEB_NO_KEY");

    // Вернуть связки из toml.
    let r = http
        .delete(format!("{url}/api/bundles"))
        .header("authorization", &auth)
        .send()
        .await
        .unwrap();
    assert_eq!(r.json::<Value>().await.unwrap()["stored"], false);
}

#[tokio::test]
async fn voices_elevenlabs_list() {
    // Поддельный ElevenLabs: отдаёт два голоса и проверяет ключ.
    let fake = axum::Router::new().route(
        "/v1/voices",
        axum::routing::get(|h: axum::http::HeaderMap| async move {
            if h.get("xi-api-key").and_then(|v| v.to_str().ok()) != Some("el-key") {
                return (axum::http::StatusCode::UNAUTHORIZED, axum::Json(json!({})));
            }
            (
                axum::http::StatusCode::OK,
                axum::Json(json!({"voices": [
                    {"voice_id": "v1", "name": "Анна"},
                    {"voice_id": "v2", "name": "Борис"},
                    {"name": "без id"}
                ]})),
            )
        }),
    );
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fake_url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, fake).await.unwrap() });
    unsafe { std::env::set_var("DV_WEB_EL", "el-key") };
    let (url, _rt) = serve_with(
        "voices",
        &format!("[pipeline.tts]\nprovider = \"elevenlabs\"\nbase_url = \"{fake_url}\"\napi_key_env = \"DV_WEB_EL\"\n"),
    )
    .await;
    let http = reqwest::Client::new();
    let r = http
        .get(format!("{url}/api/voices/elevenlabs"))
        .header("authorization", format!("Bearer {TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(
        v,
        json!([{"id": "v1", "name": "Анна"}, {"id": "v2", "name": "Борис"}])
    );

    // Без ключа — понятная причина.
    let (url, _rt) = serve_with(
        "voices-nokey",
        "[pipeline.tts]\nprovider = \"elevenlabs\"\napi_key_env = \"DV_WEB_EL_MISSING\"\n",
    )
    .await;
    let r = http
        .get(format!("{url}/api/voices/elevenlabs"))
        .header("authorization", format!("Bearer {TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert!(
        r.text()
            .await
            .unwrap()
            .contains("нет ключа DV_WEB_EL_MISSING")
    );
}

#[tokio::test]
async fn voices_gemini_list() {
    // Поддельный каталог голосов Gemini: две страницы, проверка ключа.
    let fake = axum::Router::new().route(
        "/v1beta/voices",
        axum::routing::get(
            |h: axum::http::HeaderMap,
             axum::extract::Query(q): axum::extract::Query<
                std::collections::HashMap<String, String>,
            >| async move {
                if h.get("x-goog-api-key").and_then(|v| v.to_str().ok()) != Some("g-key") {
                    return (axum::http::StatusCode::UNAUTHORIZED, axum::Json(json!({})));
                }
                assert_eq!(q.get("page_size").map(String::as_str), Some("1000"));
                if q.get("language_code").map(String::as_str) == Some("ru-RU") {
                    // Фильтр по языку: в ответе нет language_code.
                    return (
                        axum::http::StatusCode::OK,
                        axum::Json(json!({"voices": [{"id": "voice_ru1", "display_name": "Алиса", "type": "prompted"}]})),
                    );
                }
                let body = if q.get("page_token").map(String::as_str) == Some("p2") {
                    json!({"voices": [
                        {"id": "voice_ru1", "display_name": "Алиса", "type": "prompted"},
                        {"id": "Orus", "type": "prebuilt"}
                    ]})
                } else {
                    json!({"voices": [
                        {"id": "Kore", "display_name": "Kore", "language_code": "en-US", "gender": "female", "type": "prebuilt"},
                        {"display_name": "без id"}
                    ], "next_page_token": "p2"})
                };
                (axum::http::StatusCode::OK, axum::Json(body))
            },
        ),
    );
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fake_url = format!("http://{}/v1beta", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, fake).await.unwrap() });
    unsafe { std::env::set_var("DV_WEB_GEM", "g-key") };
    let (url, _rt) = serve_with(
        "gvoices",
        &format!("[gemini_live]\napi_base = \"{fake_url}\"\napi_key_env = \"DV_WEB_GEM\"\n"),
    )
    .await;
    let r = reqwest::Client::new()
        .get(format!("{url}/api/voices/gemini"))
        .header("authorization", format!("Bearer {TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(
        v,
        json!([
            {"id": "voice_ru1", "name": "Алиса", "lang": "ru-RU", "gender": ""},
            {"id": "Kore", "name": "Kore", "lang": "en-US", "gender": "female"},
            {"id": "Orus", "name": "Orus", "lang": "", "gender": ""}
        ])
    );
}

#[tokio::test]
async fn radio_api_and_catalog() {
    // Поддельный каталог radio-browser.info: жанр techno, клики по станции.
    let clicks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = Arc::clone(&clicks);
    let fake = axum::Router::new()
        .route(
            "/json/stations/search",
            axum::routing::get(
                |axum::extract::Query(q): axum::extract::Query<
                    std::collections::HashMap<String, String>,
                >| async move {
                    assert_eq!(q.get("hidebroken").map(String::as_str), Some("true"));
                    let body = if q.get("tag").map(String::as_str) == Some("techno") {
                        json!([
                            {"stationuuid": "h", "name": "HLS Techno", "url": "https://x/t.m3u8",
                             "url_resolved": "https://x/t.m3u8", "codec": "AAC", "hls": 1},
                            {"stationuuid": "t1", "name": "Techno One", "url": "http://x/one.pls",
                             "url_resolved": "http://x/one", "codec": "MP3", "bitrate": 128, "hls": 0,
                             "country": "Germany", "tags": "techno"}
                        ])
                    } else {
                        json!([])
                    };
                    axum::Json(body)
                },
            ),
        )
        .route(
            "/json/url/{uuid}",
            axum::routing::get(move |axum::extract::Path(u): axum::extract::Path<String>| {
                assert_eq!(u, "t1");
                c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async { axum::Json(json!({"ok": true})) }
            }),
        );
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fake_url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, fake).await.unwrap() });
    // Первый сервер не отвечает: поиск идёт на следующий.
    let (url, rt) = serve_with(
        "radio",
        &format!("[media]\nradio_catalog_servers = [\"http://127.0.0.1:1\", \"{fake_url}\"]\n[[media.radio]]\nname = \"Из конфига\"\nurl = \"http://c/s.mp3\"\n"),
    )
    .await;
    let http = reqwest::Client::new();
    let auth = format!("Bearer {TOKEN}");
    let get = |p: &str| {
        http.get(format!("{url}{p}"))
            .header("authorization", &auth)
            .send()
    };
    let send = |m: reqwest::Method, p: &str, body: Value| {
        http.request(m, format!("{url}{p}"))
            .header("authorization", &auth)
            .json(&body)
            .send()
    };

    // Список по умолчанию: станция из конфига + встроенные 90 (64 базовых + 26 калифорнийских).
    let v: Value = get("/api/radio").await.unwrap().json().await.unwrap();
    assert_eq!(v["default"], true);
    assert_eq!(v["catalog"], true);
    let st = v["stations"].as_array().unwrap();
    assert_eq!(st.len(), 91);
    assert_eq!(st[0]["fixed"], true);
    assert_eq!(st[1]["name"], "Радио Рекорд");
    assert_eq!(st[1]["logo"], "logos/rr_main.webp");

    // Поиск в каталоге: «какое-нибудь техно» -> тег techno, без HLS.
    let r = get("/api/radio/search?q=%D0%BA%D0%B0%D0%BA%D0%BE%D0%B5-%D0%BD%D0%B8%D0%B1%D1%83%D0%B4%D1%8C%20%D1%82%D0%B5%D1%85%D0%BD%D0%BE")
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["results"].as_array().unwrap().len(), 1);
    assert_eq!(v["results"][0]["name"], "Techno One");
    assert_eq!(v["results"][0]["url"], "http://x/one");

    // Свой список: HLS не принимается, нормальная станция сохраняется.
    let r = send(
        reqwest::Method::PUT,
        "/api/radio",
        json!({"stations": [{"name": "Плохая", "url": "https://x/a.m3u8"}]}),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 400);
    assert!(r.text().await.unwrap().contains("HLS"));
    let r = send(
        reqwest::Method::PUT,
        "/api/radio",
        json!({"stations": [{"name": " Тест ", "url": "http://x/a.mp3", "aliases": ["тестовая", " "]}]}),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["default"], false);
    assert_eq!(
        v["stations"][1],
        json!({"name": "Тест", "url": "http://x/a.mp3", "aliases": ["тестовая"], "tags": [], "fixed": false, "fav": false})
    );
    assert_eq!(rt.media.stations().len(), 2);

    // Избранное: отметка видна в списке, снимается обратно.
    let r = send(reqwest::Method::POST, "/api/radio/favorite", json!({"name": "Тест", "on": true}))
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["favorites"], json!(["Тест"]));
    let v: Value = send(reqwest::Method::GET, "/api/radio", json!(null))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["stations"][1]["fav"], true);
    let v: Value = send(reqwest::Method::POST, "/api/radio/favorite", json!({"name": "Тест", "on": false}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["favorites"], json!([]));
    // Музыка без Spotify: история пустая, поиск честно говорит, чего не хватает.
    let v: Value = send(reqwest::Method::GET, "/api/music/history", json!(null))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["history"], json!([]));
    assert_eq!(v["spotify_api"], false);
    let r = send(reqwest::Method::GET, "/api/music/search?q=queen", json!(null))
        .await
        .unwrap();
    assert_eq!(r.status(), 503);
    assert!(r.text().await.unwrap().contains("SPOTIFY_REFRESH_TOKEN"));

    // Голосом: синоним из своего списка, затем каталог.
    let r = send(
        reqwest::Method::POST,
        "/api/media",
        json!({"action": "radio", "name": "радио тестовая"}),
    )
    .await
    .unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["said"], "Включаю Тест.");
    let r = send(
        reqwest::Method::POST,
        "/api/media",
        json!({"action": "radio", "name": "какое-нибудь техно"}),
    )
    .await
    .unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["said"], "Включаю Techno One.");
    assert_eq!(v["now"]["kind"], "radio");
    for _ in 0..50 {
        if clicks.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(clicks.load(std::sync::atomic::Ordering::SeqCst), 1);

    // Включить найденное по ссылке: HLS — отказ.
    let r = send(
        reqwest::Method::POST,
        "/api/radio/play",
        json!({"name": "X", "url": "https://x/live.m3u8"}),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 400);
    let r = send(
        reqwest::Method::POST,
        "/api/radio/play",
        json!({"name": "Techno One", "url": "http://x/one"}),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(rt.media.now().unwrap().title, "Techno One");

    // Вернуть список по умолчанию.
    let v: Value = send(reqwest::Method::DELETE, "/api/radio", json!({}))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["default"], true);
    assert_eq!(v["stations"].as_array().unwrap().len(), 91);
}

#[test]
fn radio_list_survives_restart() {
    use dotvoice::config::{MediaSection, Station};
    use dotvoice::media::Media;
    use dotvoice::state::StateDir;
    let d = std::env::temp_dir().join(format!("dotvoice-radiofile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (tx, _) = tokio::sync::broadcast::channel(4);
    let m = Media::new(
        MediaSection::default(),
        tx.clone(),
        StateDir::new(&d).unwrap(),
    );
    assert!(m.radio_list().1);
    m.set_radio_list(Some(vec![Station {
        name: "Своя".into(),
        url: "https://s/a.mp3".into(),
        aliases: vec!["моя".into()],
        tags: vec![" Чилл ".into(), "чилл".into(), "Калифорния".into()],
    }]))
    .unwrap();
    let m2 = Media::new(MediaSection::default(), tx, StateDir::new(&d).unwrap());
    let (l, def) = m2.radio_list();
    assert!(!def);
    assert_eq!(l[0].name, "Своя");
    assert_eq!(l[0].tags, vec!["чилл", "калифорния"]);
    assert_eq!(
        dotvoice::media::find_station(&l, "моя").unwrap().name,
        "Своя"
    );
}

#[test]
fn control_token_autogenerated_and_saved_600() {
    use std::os::unix::fs::PermissionsExt;
    let d = std::env::temp_dir().join(format!("dotvoice-ctl-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let env_file = d.join("dotvoice.env");
    std::fs::write(&env_file, "OTHER_VAR=keep_me\n# TEST_CTL_TOK_GEN=\n").unwrap();

    let cfg = dotvoice::config::ControlSection {
        enabled: true,
        listen: "0.0.0.0:7701".into(),
        token_env: "TEST_CTL_TOK_GEN".into(),
        env_file: Some(env_file.clone()),
        mode_file: d.join("mode"),
    };
    let tok1 = dotvoice::control::ensure_token(&cfg).unwrap();
    assert_eq!(tok1.len(), 32);
    assert!(tok1.chars().all(|c| c.is_ascii_hexdigit()));

    let mode = std::fs::metadata(&env_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let body = std::fs::read_to_string(&env_file).unwrap();
    assert!(body.contains("OTHER_VAR=keep_me"));
    assert!(body.contains(&format!("TEST_CTL_TOK_GEN={tok1}")));

    // Повторный запуск без env перечитывает тот же токен, а не перетирает его.
    let tok2 = dotvoice::control::ensure_token(&cfg).unwrap();
    assert_eq!(tok1, tok2);

    // Ссылка для консоли содержит порт и #token=, без 0.0.0.0.
    let url = dotvoice::control::display_url("0.0.0.0:7701", &tok1);
    assert!(url.starts_with("http://") && url.ends_with(&format!(":7701/#token={tok1}")), "{url}");
    assert!(!url.contains("0.0.0.0"), "{url}");

    // app.js обрабатывает #token=, сохраняет в dotvoice.token и очищает URL.
    let (_, _, app_js) = dotvoice::control::ASSETS
        .iter()
        .find(|(n, _, _)| *n == "app.js")
        .unwrap();
    let js = std::str::from_utf8(app_js).unwrap();
    assert!(js.contains("token=") && js.contains("localStorage.setItem") && js.contains("replaceState"));
}

#[test]
fn models_fixtures_parse_and_filter() {
    use dotvoice::catalog::*;
    let load = |p: &str| -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(format!(
                "{}/tests/fixtures/models/{p}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap(),
        )
        .unwrap()
    };

    let anth = parse_anthropic_models(&load("anthropic.json"));
    assert_eq!(anth.len(), 2);
    assert_eq!(anth[0].name, "Claude Haiku 5.5");
    assert!(anth[0].recommended);
    assert!(anth[1].deprecated);

    let oai = load("openai.json");
    let oai_llm = parse_openai_models(&oai, "llm", "openai", true);
    assert!(oai_llm.iter().any(|m| m.id == "gpt-5"));
    assert!(oai_llm.iter().any(|m| m.id == "o4-mini"));
    assert!(!oai_llm.iter().any(|m| m.id == "whisper-1"));
    assert!(!oai_llm.iter().any(|m| m.id == "gpt-4o-mini-tts"));
    assert!(!oai_llm.iter().any(|m| m.id == "gpt-realtime-2.1"));

    let oai_stt = parse_openai_models(&oai, "stt", "openai", true);
    assert!(oai_stt.iter().any(|m| m.id == "gpt-4o-mini-transcribe"));
    assert!(oai_stt.iter().any(|m| m.id == "whisper-1"));
    assert!(!oai_stt.iter().any(|m| m.id == "gpt-5"));

    let oai_tts = parse_openai_models(&oai, "tts", "openai", true);
    assert_eq!(oai_tts.len(), 1);
    assert_eq!(oai_tts[0].id, "gpt-4o-mini-tts");

    let oai_rt = parse_openai_models(&oai, "voice", "openai_realtime", true);
    assert_eq!(oai_rt.len(), 1);
    assert_eq!(oai_rt[0].id, "gpt-realtime-2.1");

    let gem = parse_gemini_live_models(&load("gemini_live.json"));
    assert_eq!(gem.len(), 1);
    assert_eq!(gem[0].id, "gemini-2.5-flash-native-audio-latest");

    let el = parse_elevenlabs_models(&load("elevenlabs.json"));
    assert_eq!(el.len(), 2);
    assert!(el.iter().any(|m| m.id == "eleven_flash_v2_5" && m.access));
    assert!(el.iter().any(|m| m.id == "eleven_alpha_x" && !m.access));

    let or_llm = parse_openrouter_llm_models(&load("openrouter_llm.json"));
    assert_eq!(or_llm.len(), 1);
    assert_eq!(or_llm[0].id, "anthropic/claude-haiku-4.5");

    let or_tts = parse_openrouter_tts_models(&load("openrouter_tts.json"));
    assert_eq!(or_tts.len(), 1);
    assert_eq!(or_tts[0].id, "google/gemini-3.8-flash-lite-tts");
}

#[tokio::test]
async fn models_api_fallback_to_builtin_on_error() {
    let (url, _rt) = serve_with(
        "models_fb",
        "[gemini_live]\napi_base = \"http://127.0.0.1:1/v1beta\"\napi_key_env = \"NONEXISTENT_GEMINI_KEY_W3\"\n",
    )
    .await;
    let http = reqwest::Client::new();
    let r = http
        .get(format!("{url}/api/models/voice/gemini_live"))
        .header("authorization", format!("Bearer {TOKEN}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["source"], "builtin");
    assert!(!v["models"].as_array().unwrap().is_empty());
    assert!(v["error"].as_str().unwrap().contains("NONEXISTENT_GEMINI_KEY_W3"));
}

#[tokio::test]
async fn voices_fixtures_and_openai_model_filter() {
    use dotvoice::catalog::*;
    let load = |p: &str| -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(format!(
                "{}/tests/fixtures/voices/{p}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap(),
        )
        .unwrap()
    };

    let (el, next, more) = parse_elevenlabs_voices_v2(&load("elevenlabs_v2.json"));
    assert_eq!(el.len(), 1);
    assert!(!more && next.is_none());
    assert_eq!(el[0].name, "Sarah");
    assert_eq!(el[0].preview, "url");
    assert!(el[0].labels.contains(&"женский".to_string()));
    assert!(el[0].labels.contains(&"американский акцент".to_string()));

    let gem = parse_gemini_voices_entries(&load("gemini_voices.json"));
    assert_eq!(gem.len(), 2);
    assert!(gem[0].labels.contains(&"твёрдый".to_string()));
    assert_eq!(gem[1].lang, "ru-RU");
    assert!(gem[1].labels.contains(&"женский".to_string()));

    // OpenAI tts-1-hd не включает marin; gpt-4o-mini-tts включает marin и cedar.
    let (url, _rt) = serve_with("voices_w4", "").await;
    let http = reqwest::Client::new();
    let v_hd: Value = http
        .get(format!("{url}/api/voices/tts/openai?model=tts-1-hd"))
        .header("authorization", format!("Bearer {TOKEN}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let hd_ids: Vec<&str> = v_hd["voices"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x["id"].as_str())
        .collect();
    assert!(!hd_ids.contains(&"marin"));
    assert_eq!(hd_ids.len(), 9);

    let v_mini: Value = http
        .get(format!("{url}/api/voices/tts/openai?model=gpt-4o-mini-tts"))
        .header("authorization", format!("Bearer {TOKEN}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let mini_ids: Vec<&str> = v_mini["voices"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x["id"].as_str())
        .collect();
    assert!(mini_ids.contains(&"marin"));
    assert_eq!(mini_ids.len(), 13);
}

#[tokio::test]
async fn voices_preview_caches_and_rejects_foreign_url() {
    let (url, _rt) = serve_with("preview_w5", "").await;
    let http = reqwest::Client::new();
    let auth = format!("Bearer {TOKEN}");

    // 1. Чужой preview_url отклоняется (400).
    let r = http
        .post(format!("{url}/api/voices/preview"))
        .header("authorization", &auth)
        .json(&json!({
            "part": "tts",
            "provider": "elevenlabs",
            "voice": "v1",
            "preview_url": "https://evil.example/sample.mp3"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    // 2. Первый вызов mock-провайдера возвращает WAV, второй (сразу же) берётся из кэша.
    let body = json!({
        "part": "tts",
        "provider": "mock",
        "voice": "test",
        "text": "Проверка кэша"
    });
    let r1 = http
        .post(format!("{url}/api/voices/preview"))
        .header("authorization", &auth)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);
    assert_eq!(
        r1.headers().get("content-type").unwrap().to_str().unwrap(),
        "audio/wav"
    );
    let b1 = r1.bytes().await.unwrap();
    assert!(b1.starts_with(b"RIFF") && b1.len() > 44);

    // Второй вызов немедленно (внутри 2-секундного лимита) должен пройти из кэша (200) с теми же байтами.
    let r2 = http
        .post(format!("{url}/api/voices/preview"))
        .header("authorization", &auth)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), 200);
    let b2 = r2.bytes().await.unwrap();
    assert_eq!(b1, b2);
}

#[tokio::test]
async fn check_voice_mock_returns_audio() {
    let (url, _rt) = serve_with("check_voice_w6", "").await;
    let http = reqwest::Client::new();
    let r = http
        .post(format!("{url}/api/bundles/check"))
        .header("authorization", format!("Bearer {TOKEN}"))
        .json(&json!({"bundle": {"engine": "mock"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["ok"], true, "{v}");
    let audio = v["audio"].as_str().unwrap_or("");
    assert!(audio.len() > 100, "expected non-empty base64 WAV audio");
    let steps = v["steps"].as_array().unwrap();
    assert!(steps.iter().any(|s| s["part"] == "first_audio" && s["ok"] == true));
    assert!(steps.iter().any(|s| s["part"] == "say" && s["ok"] == true));
}

#[tokio::test]
async fn clock_timezone_and_manual_sntp_sync() {
    // Поддельный локальный SNTP-сервер, чтобы тест не ходил в интернет.
    let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    tokio::spawn(async move {
        let mut b = [0u8; 48];
        while let Ok((_, from)) = sock.recv_from(&mut b).await {
            let mut r = [0u8; 48];
            r[0] = 0x24;
            r[1] = 2;
            r[24..32].copy_from_slice(&b[40..48]); // originate = transmit клиента
            let now_s = (dotvoice::clock::now_ms() / 1000).max(dotvoice::clock::FLOOR_UNIX + 100);
            let ntp = (now_s + 2_208_988_800) as u32;
            r[40..44].copy_from_slice(&ntp.to_be_bytes());
            let _ = sock.send_to(&r, from).await;
        }
    });

    let extra = format!("[edge]\nntp_servers = [\"{addr}\"]\n");
    let (url, rt) = serve_with("clock_tz", &extra).await;
    let base_tz = rt.tz_name();
    let http = reqwest::Client::new();
    let auth = format!("Bearer {TOKEN}");

    // Без токена — 401.
    assert_eq!(
        http.get(format!("{url}/api/clock"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

    // Список IANA зон включает популярные зоны и без Etc/*.
    let tzs: Value = http
        .get(format!("{url}/api/timezones"))
        .header("authorization", &auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let list = tzs["timezones"].as_array().unwrap();
    assert!(list.len() > 200, "got {} zones", list.len());
    assert!(list.iter().any(|z| z == "America/Los_Angeles"));
    assert!(list.iter().any(|z| z == "Europe/Moscow"));
    assert!(list.iter().any(|z| z == "UTC"));
    assert!(!list.iter().any(|z| z.as_str().is_some_and(|s| s.starts_with("Etc/"))));

    // Зададим America/Los_Angeles и поставим будильник в нём.
    let la: Value = http
        .post(format!("{url}/api/clock"))
        .header("authorization", &auth)
        .json(&json!({"timezone": "America/Los_Angeles"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(la["timezone"], "America/Los_Angeles");
    let alarm_la = rt.timers.add_alarm(7, 30, true, "");

    // Неверный пояс отклоняется.
    assert_eq!(
        http.post(format!("{url}/api/clock"))
            .header("authorization", &auth)
            .json(&json!({"timezone": "Mars/Olympus"}))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );

    // Смена пояса на лету пересчитывает будильник и меняет статус/траты без перезапуска.
    let c: Value = http
        .post(format!("{url}/api/clock"))
        .header("authorization", &auth)
        .json(&json!({"timezone": "Europe/Moscow", "auto_sync": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(c["timezone"], "Europe/Moscow");
    assert_eq!(c["base_timezone"], base_tz);
    assert_eq!(c["timezone_changed"], base_tz != "Europe/Moscow");
    assert_eq!(c["auto_sync"], true);
    assert_eq!(c["offset_label"], "UTC+3");
    let alarm_msk = rt.timers.list().into_iter().find(|t| t.id == alarm_la.id).unwrap();
    assert_ne!(alarm_msk.due, alarm_la.due, "alarm due should shift to Moscow TZ");

    let sp: Value = http
        .get(format!("{url}/api/spend?period=today"))
        .header("authorization", &auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sp["timezone"], "Europe/Moscow");

    // Ручная синхронизация по локальному SNTP.
    let synced: Value = http
        .post(format!("{url}/api/clock/sync"))
        .header("authorization", &auth)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(synced["synced"], true, "{synced}");
    assert_eq!(synced["source"], addr.to_string());
    assert!(synced["last_sync_at"].as_i64().is_some());

    // Сброс пояса обратно к dotvoice.toml (null).
    let reset: Value = http
        .post(format!("{url}/api/clock"))
        .header("authorization", &auth)
        .json(&json!({"timezone": null, "auto_sync": false}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reset["timezone"], base_tz);
    assert_eq!(reset["timezone_changed"], false);
    assert_eq!(reset["auto_sync"], false);
}

/// /api/config: слои настройки и связки; секретов нет, только «задана ли переменная».
#[tokio::test]
async fn config_api_shows_layers_without_secrets() {
    let (url, _rt) = serve("config").await;
    let text = "engine = \"mock\"\n[control]\ntoken_env = \"DV_WEB_CTL\"\n";
    dotvoice::settings::load_with_overlay(text).unwrap();
    let http = reqwest::Client::new();
    assert_eq!(
        http.get(format!("{url}/api/config")).send().await.unwrap().status(),
        401
    );
    let v: Value = http
        .get(format!("{url}/api/config"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["available"], true, "{v}");
    assert_eq!(v["merged"]["engine"], "mock");
    assert_eq!(v["env"]["DV_WEB_CTL"], true);
    assert!(!v.to_string().contains(TOKEN), "токен утёк: {v}");
    assert_eq!(v["bundles"]["primary"]["engine"], "mock");
    assert!(v["runtime"]["mode_on"].is_boolean());
}
