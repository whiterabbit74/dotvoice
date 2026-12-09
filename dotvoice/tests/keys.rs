//! Раздел «Ключи»: пароль поверх токена, Origin/Host, запись без чтения,
//! откат, проверки у поддельных провайдеров без утечки ключа.

use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use dotvoice::config::{Config, secret_opt, set_secret_override};
use dotvoice::keys::{self, Bases, Check, KeyInfo};
use dotvoice::runtime::Runtime;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use tokio::net::TcpListener;

const TOKEN: &str = "0123456789abcdef0123";
const PW: &str = "pass-1234-abcd";
const OLD: &str = "sk-old-0123456789OLD1";
const NEW: &str = "sk-new-0123456789NEW2";

async fn serve(rt: Arc<Runtime>) -> String {
    let app = dotvoice::control::router(rt, TOKEN.into());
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
    url
}

#[tokio::test]
async fn keys_api_password_write_only_rollback_lockout() {
    unsafe { std::env::set_var("DV_KEYS_CTL", TOKEN) };
    let d = std::env::temp_dir().join(format!("dotvoice-keys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let envf = d.join("dotvoice.env");
    std::fs::write(
        &envf,
        format!(
            "# ключи\nDOTVOICE_KEYS_PASSWORD={PW}\nOPENAI_API_KEY={OLD}\nDV_FW_TCP=\"7701 5000\"\n"
        ),
    )
    .unwrap();
    let cfg = Config::parse(&format!(
        "engine = \"mock\"\n[assistant]\nstate_dir = \"{0}\"\n[control]\nmode_file = \"{0}/mode\"\ntoken_env = \"DV_KEYS_CTL\"\nenv_file = \"{1}\"\n",
        d.display(),
        envf.display()
    ))
    .unwrap();
    let rt = Runtime::in_memory(cfg);
    let url = serve(rt).await;
    let http = reqwest::Client::new();
    // Скрипт раздела отдаётся без токена, как остальная страница.
    let r = http.get(format!("{url}/keys.js")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.text().await.unwrap().contains("X-Keys-Password"));
    let get = |pw: Option<&str>| {
        let mut r = http
            .get(format!("{url}/api/keys"))
            .header("authorization", format!("Bearer {TOKEN}"));
        if let Some(p) = pw {
            r = r.header("x-keys-password", p);
        }
        r
    };

    // Без токена управления — 401, без пароля и с чужим паролем — 403.
    let r = http.get(format!("{url}/api/keys")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let r = get(None).send().await.unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(r.json::<Value>().await.unwrap()["code"], "password");
    let r = get(Some("wrong-pass")).send().await.unwrap();
    assert_eq!(r.status(), 403);

    // Чужой Origin и чужой Host (DNS rebinding) — отказ даже с паролем.
    let r = get(Some(PW))
        .header("origin", "http://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let r = get(Some(PW))
        .header("host", "evil.example:7701")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    // Чужой Origin закрыт и для остального API.
    let r = http
        .get(format!("{url}/api/status"))
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("origin", "http://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);

    // Список: только «задан» и последние 4 символа.
    let own = url.trim_start_matches("http://").to_string();
    let r = get(Some(PW))
        .header("origin", format!("http://{own}"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(!body.contains(OLD) && !body.contains(PW), "ключ в ответе");
    let v: Value = serde_json::from_str(&body).unwrap();
    let oa = v["keys"]
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["env"] == "OPENAI_API_KEY")
        .unwrap();
    assert_eq!(oa["set"], true);
    assert_eq!(oa["last4"], "OLD1");
    assert_eq!(oa["prev"], false);
    assert!(
        !v["keys"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k["env"] == "DV_FW_TCP" || k["env"] == "DOTVOICE_CONTROL_TOKEN")
    );

    let post = |path: &str, b: Value| {
        http.post(format!("{url}{path}"))
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("x-keys-password", PW)
            .json(&b)
    };
    // Опасное для шелла значение и переменная вне списка — отказ.
    let r = post(
        "/api/keys",
        json!({"env": "OPENAI_API_KEY", "value": "x$(reboot)"}),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(r.status(), 400);
    let r = post("/api/keys", json!({"env": "DV_FW_TCP", "value": "1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert!(std::fs::read_to_string(&envf).unwrap().contains(OLD));

    // Запись: файл 600, прежнее значение в .prev, действует сразу.
    let r = post("/api/keys", json!({"env": "OPENAI_API_KEY", "value": NEW}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body = r.text().await.unwrap();
    assert!(!body.contains(NEW), "ключ в ответе");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["key"]["last4"], "NEW2");
    assert_eq!(v["key"]["prev"], true);
    assert!(v["key"]["changed"].as_u64().unwrap() > 0);
    assert_eq!(v["restart"], false);
    let text = std::fs::read_to_string(&envf).unwrap();
    assert!(text.contains(&format!("OPENAI_API_KEY={NEW}")) && !text.contains(OLD));
    assert!(
        text.contains("DV_FW_TCP=\"7701 5000\""),
        "чужие строки не тронуты"
    );
    let mode = std::fs::metadata(&envf).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let prev = d.join("dotvoice.env.prev");
    assert!(std::fs::read_to_string(&prev).unwrap().contains(OLD));
    assert_eq!(
        std::fs::metadata(&prev).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(secret_opt("OPENAI_API_KEY").as_deref(), Some(NEW));

    // Откат возвращает прежнее, повторный — снова новое.
    let r = post("/api/keys/rollback", json!({"env": "OPENAI_API_KEY"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(std::fs::read_to_string(&envf).unwrap().contains(OLD));
    assert_eq!(secret_opt("OPENAI_API_KEY").as_deref(), Some(OLD));
    let r = post("/api/keys/rollback", json!({"env": "OPENAI_API_KEY"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(secret_opt("OPENAI_API_KEY").as_deref(), Some(NEW));
    // Нет прежнего — понятный отказ.
    let r = post("/api/keys/rollback", json!({"env": "GEMINI_API_KEY"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    // Проверка незаданного ключа — без сети, «не задан».
    let r = post("/api/keys/check", json!({"env": "BRAVE_API_KEY"}))
        .send()
        .await
        .unwrap();
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["ok"], false);

    // Пять неверных паролей — минута блокировки даже для верного.
    for _ in 0..5 {
        let r = get(Some("nope-nope")).send().await.unwrap();
        assert_eq!(r.status(), 403);
    }
    let r = get(Some(PW)).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS.as_u16());
}

fn hdr(h: &HeaderMap, n: &str) -> String {
    h.get(n)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

/// Поддельные провайдеры: в ответах на неверный ключ — сам ключ, как у OpenAI.
async fn fake() -> String {
    let deny = |k: String| {
        (
            StatusCode::UNAUTHORIZED,
            Json(
                json!({"error": {"message": format!("Incorrect API key provided: {k}"), "code": "invalid_api_key"}}),
            ),
        )
    };
    let app = Router::new()
        .route(
            "/v1/models",
            get(move |h: HeaderMap| async move {
                let k = hdr(&h, "authorization").replace("Bearer ", "");
                let x = hdr(&h, "x-api-key");
                let el = hdr(&h, "xi-api-key");
                if k == "oa-good" || x == "an-good" || el == "el-noperm" {
                    (StatusCode::OK, Json(json!({"data": []})))
                } else if k == "oa-broke" {
                    (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(json!({"error": {"message": "quota", "code": "insufficient_quota"}})),
                    )
                } else {
                    deny(format!("{k}{x}"))
                }
            }),
        )
        .route(
            "/v1beta/models",
            get(|h: HeaderMap| async move {
                if hdr(&h, "x-goog-api-key") == "gm-good" {
                    (StatusCode::OK, Json(json!({"models": []})))
                } else {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({"error": {"status": "INVALID_ARGUMENT", "message": "API key not valid"}})),
                    )
                }
            }),
        )
        .route(
            "/v1/user/subscription",
            get(|h: HeaderMap| async move {
                match hdr(&h, "xi-api-key").as_str() {
                    "el-good" => (
                        StatusCode::OK,
                        Json(json!({"character_count": 40000, "character_limit": 40000,
                            "next_character_count_reset_unix": 1797465600i64, "tier": "starter"})),
                    ),
                    "el-noperm" => (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({"detail": {"status": "missing_permissions", "message": "needs user_read"}})),
                    ),
                    _ => (StatusCode::UNAUTHORIZED, Json(json!({"detail": {"status": "invalid_api_key"}}))),
                }
            }),
        )
        .route(
            "/api/v1/key",
            get(|h: HeaderMap| async move {
                if hdr(&h, "authorization") == "Bearer or-good" {
                    (StatusCode::OK, Json(json!({"data": {"usage": 1.5, "limit": null, "limit_remaining": null}})))
                } else {
                    (StatusCode::UNAUTHORIZED, Json(json!({"error": {"code": 401}})))
                }
            }),
        )
        .route(
            "/api/v1/credits",
            get(|| async { Json(json!({"data": {"total_credits": 10.0, "total_usage": 1.5}})) }),
        )
        .route(
            "/api/token",
            post(|h: HeaderMap, body: String| async move {
                // basic auth "id-good:sec-good"
                let ok_client = hdr(&h, "authorization") == "Basic aWQtZ29vZDpzZWMtZ29vZA==";
                if !ok_client {
                    (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_client"})))
                } else if body.contains("refresh_token=rt-good") {
                    (StatusCode::OK, Json(json!({"access_token": "at"})))
                } else {
                    (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant"})))
                }
            }),
        )
        .route(
            "/mcp",
            post(|h: HeaderMap| async move {
                if hdr(&h, "authorization") == "Bearer mcp-good" {
                    StatusCode::OK
                } else {
                    StatusCode::UNAUTHORIZED
                }
            }),
        );
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let u = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    u
}

fn info(env: &str, check: Check) -> KeyInfo {
    KeyInfo {
        env: env.into(),
        title: env.into(),
        hint: String::new(),
        check,
        apply: keys::Apply::Now,
    }
}

#[tokio::test]
async fn checks_against_fake_providers_without_leaking_key() {
    let base = fake().await;
    let b = Bases::all(&base);
    let http = reqwest::Client::new();
    let run = |c: Check, key: &'static str| {
        let (b, http) = (b.clone(), http.clone());
        async move { keys::check(&info("X", c), key, &b, &http).await }
    };

    assert!(run(Check::OpenAi, "oa-good").await.ok);
    let r = run(Check::OpenAi, "oa-bad-SECRETVALUE").await;
    assert!(!r.ok && r.message.contains("401"));
    assert!(
        !r.message.contains("SECRETVALUE"),
        "ключ в сообщении: {}",
        r.message
    );
    let r = run(Check::OpenAi, "oa-broke").await;
    assert!(!r.ok && r.message.contains("нет денег"), "{}", r.message);
    assert!(run(Check::Anthropic, "an-good").await.ok);
    assert!(!run(Check::Anthropic, "an-bad").await.ok);
    assert!(run(Check::Gemini, "gm-good").await.ok);
    let r = run(Check::Gemini, "gm-bad").await;
    assert!(!r.ok && r.message.contains("не принят"), "{}", r.message);

    // ElevenLabs: остаток символов и дата сброса; ключ без user_read — всё равно ок.
    let r = run(Check::ElevenLabs, "el-good").await;
    assert!(r.ok);
    let q = r.quota.unwrap();
    assert_eq!(q["remaining"], 0.0);
    assert_eq!(q["limit"], 40000.0);
    assert_eq!(q["reset"], 1797465600i64);
    let r = run(Check::ElevenLabs, "el-noperm").await;
    assert!(r.ok && r.message.contains("user_read"), "{}", r.message);
    assert!(!run(Check::ElevenLabs, "el-bad").await.ok);

    // OpenRouter без лимита ключа — баланс аккаунта из /credits.
    let r = run(Check::OpenRouter, "or-good").await;
    assert!(r.ok);
    assert_eq!(r.quota.unwrap()["remaining"], 8.5);
    assert!(!run(Check::OpenRouter, "or-bad").await.ok);

    // Spotify: проверяется вместе с сохранёнными частями.
    set_secret_override("SPOTIFY_CLIENT_ID", "id-good");
    set_secret_override("SPOTIFY_CLIENT_SECRET", "sec-good");
    let sp = |key: &'static str| {
        let (b, http) = (b.clone(), http.clone());
        async move {
            keys::check(
                &info("SPOTIFY_REFRESH_TOKEN", Check::Spotify),
                key,
                &b,
                &http,
            )
            .await
        }
    };
    assert!(sp("rt-good").await.ok);
    let r = sp("rt-bad").await;
    assert!(!r.ok && r.message.contains("Refresh"), "{}", r.message);
    let r = keys::check(
        &info("SPOTIFY_CLIENT_SECRET", Check::Spotify),
        "sec-bad",
        &b,
        &http,
    )
    .await;
    assert!(!r.ok && r.message.contains("Client"), "{}", r.message);

    let mcp = format!("{base}/mcp");
    assert!(
        keys::check(&info("M", Check::Mcp(mcp.clone())), "mcp-good", &b, &http)
            .await
            .ok
    );
    assert!(
        !keys::check(&info("M", Check::Mcp(mcp)), "mcp-bad", &b, &http)
            .await
            .ok
    );

    // Нет сети — понятная причина без адреса.
    let dead = Bases::all("http://127.0.0.1:9");
    let r = keys::check(&info("X", Check::OpenAi), "k", &dead, &http).await;
    assert!(!r.ok && r.message.contains("нет связи"), "{}", r.message);
}
