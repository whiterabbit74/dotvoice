//! Управление без терминала: HTTP для Home Assistant и «Команд» iPhone.
//!
//! Только локальная сеть (источник — частный/loopback адрес) и обязательный
//! токен `Authorization: Bearer <DOTVOICE_CONTROL_TOKEN>`. Без токена в
//! окружении сервер не стартует.
//!
//! - GET  /api/status            — режим, движок, ручной выбор, траты, таймеры
//! - GET|POST /api/mode          — {"mode": "on"|"off"|"toggle"}
//! - GET|POST /api/engine        — {"engine": "<kind>"|"auto"}
//! - GET|POST|DELETE /api/timers — POST {"seconds": N, "label"?} или {"time": "07:30", "daily"?}
//! - POST /api/volume            — {"level": 0..10} или {"change": "up"|"down"}, "device_id"?
//! - GET  /api/prompt            — что дописывается к промпту основной связки:
//!   {"bundle", "engine", "uses_prompt", "extras": [{"title", "text"}]}
//! - GET  /api/spend             — траты за день и месяц
//! - DELETE /api/timers/{id}     — отменить один таймер/будильник
//! - GET|POST /api/alarms         — будильники и мелодии; POST {"time": "07:30", "days"?: 0..127
//!   (бит 0 — пн) или [0..6], "label"?, "tone"?}
//! - PUT|DELETE /api/alarms/{id}  — поменять ({"time"?, "days"?, "label"?, "tone"?, "enabled"?}) или удалить
//! - POST /api/alarms/preview     — {"tone"}: прослушать мелодию на колонке (несколько секунд)
//! - GET|POST /api/media         — радио/подкаст/звук/стоп: {"action": "radio"|"podcast"|"sound"|"stop", "name", "minutes"?}
//! - POST /api/scene             — {"name": "morning"} (имя из [[scenes]])
//! - POST /api/find-phone        — громкий пуш на телефон
//! - POST /api/led               — {"pattern": "pulse"|"solid"|"spin"|"off", "color": [r,g,b], "seconds": N}
//! - GET|POST|DELETE /api/bundles — связки: {"primary": {...}, "backup": {...}|null};
//!   DELETE — вернуть связки из dotvoice.toml. Ключи не отдаются, только есть/нет.
//! - POST /api/bundles/check     — {"bundle": {...}} короткая проверка без сохранения
//! - GET  /api/voices/elevenlabs — голоса из библиотеки ElevenLabs: [{"id", "name"}]
//! - GET  /api/voices/gemini — каталог голосов Gemini: [{"id", "name", "lang", "gender"}]
//! - GET|PUT|DELETE /api/radio   — список станций: {"stations": [{"name","url","aliases"}]};
//!   DELETE — вернуть встроенный список. Станции из dotvoice.toml только для чтения.
//! - GET  /api/radio/search?q=   — поиск в каталоге radio-browser.info (без HLS)
//! - POST /api/radio/play        — {"name","url","minutes"?,"device_id"?} включить по ссылке
//!
//! - GET|POST /api/keys, /api/keys/check, /api/keys/rollback — ключи API
//!   (только запись; плюс пароль раздела, см. keys.rs)
//!
//! Веб-страница (`dotvoice/web/`, вшита в бинарник): `/`, `/app.js`, `/voice.js`, `/radio.js`, `/app.css`,
//! `/manifest.webmanifest`, `/icon.svg`, `/icon-180.png`. Только локальная сеть,
//! без токена: в ней нет данных, токен вводится на странице и идёт в /api/*.

use crate::config::{ControlSection, EngineKind, secret_opt};
use crate::runtime::Runtime;
use anyhow::{Context, Result};
use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use std::io::IsTerminal;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

#[derive(Clone)]
struct Ctx {
    rt: Arc<Runtime>,
    token: Arc<String>,
}

pub fn private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local(),
        IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4_mapped() {
                return private_ip(IpAddr::V4(v4));
            }
            v.is_loopback()
                || (v.segments()[0] & 0xfe00) == 0xfc00
                || (v.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// Принять соединение для ws-серверов: ошибка accept (нет дескрипторов и т.п.)
/// не роняет сервер, а адрес не из локальной сети отбрасывается.
pub async fn accept_lan(
    l: &tokio::net::TcpListener,
) -> Option<(tokio::net::TcpStream, SocketAddr)> {
    match l.accept().await {
        Ok((s, peer)) if private_ip(peer.ip()) => Some((s, peer)),
        Ok((_, peer)) => {
            tracing::warn!(
                %peer,
                "{}",
                crate::tr!(
                    "отказ: адрес не из локальной сети",
                    "refused: the address is not on the local network"
                )
            );
            None
        }
        Err(e) => {
            tracing::warn!("accept: {e}");
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            None
        }
    }
}

/// Сравнение без раннего выхода.
pub fn token_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Только локальная сеть (для страницы).
async fn lan_only(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    if !private_ip(peer.ip()) {
        return (StatusCode::FORBIDDEN, "local network only").into_response();
    }
    next.run(req).await
}

async fn guard(
    State(ctx): State<Ctx>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    if !private_ip(peer.ip()) {
        return (StatusCode::FORBIDDEN, "local network only").into_response();
    }
    // Браузер с чужой страницы: Origin не наш — отказ (HA и «Команды» Origin не шлют).
    if !crate::keys::same_origin(req.headers()) {
        return (StatusCode::FORBIDDEN, "foreign origin").into_response();
    }
    let ok = req
        .headers()
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .is_some_and(|t| token_eq(t.trim(), &ctx.token));
    if !ok {
        return (StatusCode::UNAUTHORIZED, "bad token").into_response();
    }
    let mut r = next.run(req).await;
    // Ответы API (в том числе записи микрофона) не оседают в кэше браузера.
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    r
}

pub fn router(rt: Arc<Runtime>, token: String) -> Router {
    let ctx = Ctx {
        rt,
        token: Arc::new(token),
    };
    let api = Router::new()
        .route("/api/status", get(status))
        .route("/api/mode", get(mode_get).post(mode_set))
        .route("/api/engine", get(engine_get).post(engine_set))
        .route(
            "/api/timers",
            get(timers_get).post(timers_add).delete(timers_clear),
        )
        .route("/api/spend", get(spend))
        .route("/api/timers/{id}", axum::routing::delete(timer_cancel))
        .route("/api/alarms", get(alarms_get).post(alarms_add))
        .route("/api/alarms/preview", axum::routing::post(alarm_preview))
        .route(
            "/api/alarms/{id}",
            axum::routing::put(alarm_update).delete(timer_cancel),
        )
        .route("/api/volume", axum::routing::post(volume))
        .route("/api/media", get(media_get).post(media_set))
        .route("/api/scene", axum::routing::post(scene))
        .route("/api/find-phone", axum::routing::post(find_phone))
        .route("/api/led", axum::routing::post(led))
        .route(
            "/api/bundles",
            get(bundles_get).post(bundles_set).delete(bundles_reset),
        )
        .route("/api/bundles/check", axum::routing::post(bundles_check))
        .route("/api/models/{part}/{provider}", get(models_list))
        .route("/api/voices/elevenlabs", get(voices_elevenlabs))
        .route("/api/voices/gemini", get(voices_gemini))
        .route("/api/voices/preview", axum::routing::post(voices_preview))
        .route("/api/voices/{part}/{provider}", get(voices_list))
        .route(
            "/api/radio",
            get(radio_get).put(radio_set).delete(radio_reset),
        )
        .route("/api/radio/search", get(radio_search))
        .route("/api/radio/play", axum::routing::post(radio_play))
        .route("/api/radio/favorite", axum::routing::post(radio_favorite))
        .route("/api/music/search", get(music_search))
        .route("/api/music/play", axum::routing::post(music_play))
        .route("/api/music/now", get(music_now))
        .route(
            "/api/music/history",
            get(music_history).delete(music_history_delete),
        )
        .route("/api/mcp/refresh", axum::routing::post(mcp_refresh))
        .route("/api/mcp/call", axum::routing::post(mcp_call))
        .route("/api/clock", get(clock_get).post(clock_set))
        .route("/api/clock/sync", axum::routing::post(clock_sync))
        .route("/api/timezones", get(timezones_get))
        .route("/api/location", get(location_get).post(location_set))
        .route("/api/location/search", get(location_search))
        .route("/api/settings", get(settings_get).post(settings_set))
        .route("/api/restart", axum::routing::post(restart))
        .route("/api/sysmon", get(sysmon_get))
        .route("/api/prompt", get(prompt_get))
        .route("/api/config", get(config_get))
        .route("/api/journal", get(journal_list))
        .route("/api/journal/{id}/audio", get(journal_audio))
        .with_state(ctx.clone())
        .merge(crate::keys::router(
            Arc::clone(&ctx.rt),
            crate::keys::Bases::real(),
        ))
        .layer(middleware::from_fn_with_state(ctx.clone(), guard));
    let page = Router::new()
        .route("/", get(|| asset("index.html")))
        .route("/index.html", get(|| asset("index.html")))
        .route("/theme.js", get(|| asset("theme.js")))
        .route("/i18n.js", get(|| asset("i18n.js")))
        .route("/app.js", get(|| asset("app.js")))
        .route("/picker.js", get(|| asset("picker.js")))
        .route("/voice.js", get(|| asset("voice.js")))
        .route("/radio.js", get(|| asset("radio.js")))
        .route("/alarms.js", get(|| asset("alarms.js")))
        .route("/music.js", get(|| asset("music.js")))
        .route("/journal.js", get(|| asset("journal.js")))
        .route("/spend.js", get(|| asset("spend.js")))
        .route("/clock.js", get(|| asset("clock.js")))
        .route("/sysmon.js", get(|| asset("sysmon.js")))
        .route("/shell.js", get(|| asset("shell.js")))
        .route("/settings.js", get(|| asset("settings.js")))
        .route("/keys.js", get(|| asset("keys.js")))
        .route("/app.css", get(|| asset("app.css")))
        .route(
            "/manifest.webmanifest",
            get(|| asset("manifest.webmanifest")),
        )
        .route("/icon.svg", get(|| asset("icon.svg")))
        .route("/icon-180.png", get(|| asset("icon-180.png")))
        .route("/logos/{file}", get(logo_asset))
        .layer(middleware::from_fn(lan_only))
        .with_state(ctx.clone());
    api.merge(page)
}

/// Файлы страницы, вшитые в бинарник (`dotvoice/web/`).
pub const ASSETS: &[(&str, &str, &[u8])] = &[
    (
        "index.html",
        "text/html; charset=utf-8",
        include_bytes!("../web/index.html"),
    ),
    (
        "theme.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/theme.js"),
    ),
    (
        "i18n.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/i18n.js"),
    ),
    (
        "music.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/music.js"),
    ),
    (
        "app.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/app.js"),
    ),
    (
        "picker.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/picker.js"),
    ),
    (
        "voice.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/voice.js"),
    ),
    (
        "radio.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/radio.js"),
    ),
    (
        "alarms.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/alarms.js"),
    ),
    (
        "journal.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/journal.js"),
    ),
    (
        "spend.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/spend.js"),
    ),
    (
        "clock.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/clock.js"),
    ),
    (
        "sysmon.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/sysmon.js"),
    ),
    (
        "shell.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/shell.js"),
    ),
    (
        "settings.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/settings.js"),
    ),
    (
        "keys.js",
        "text/javascript; charset=utf-8",
        include_bytes!("../web/keys.js"),
    ),
    (
        "app.css",
        "text/css; charset=utf-8",
        include_bytes!("../web/app.css"),
    ),
    (
        "manifest.webmanifest",
        "application/manifest+json",
        include_bytes!("../web/manifest.webmanifest"),
    ),
    (
        "icon.svg",
        "image/svg+xml",
        include_bytes!("../web/icon.svg"),
    ),
    (
        "icon-180.png",
        "image/png",
        include_bytes!("../web/icon-180.png"),
    ),
];

const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' https://i.scdn.co https://mosaic.scdn.co https://image-cdn-ak.spotifycdn.com https://image-cdn-fa.spotifycdn.com; media-src 'self' blob:; connect-src 'self'; manifest-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

async fn asset(name: &'static str) -> Response {
    let Some((_, ctype, body)) = ASSETS.iter().find(|(n, _, _)| *n == name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut r = (*body).into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    r
}

async fn logo_asset(Path(file): Path<String>) -> Response {
    let Some(body) = crate::radio::logo_bytes(&file) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut r = body.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/webp"));
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=604800"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    r
}

fn resolve_env_file(c: &ControlSection) -> PathBuf {
    if let Some(p) = &c.env_file {
        return p.clone();
    }
    if let Some(p) = std::env::var_os("DOTVOICE_ENV_FILE").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    PathBuf::from(".env")
}

fn read_env_key(path: &FsPath, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let prefix = format!("{key}=");
    text.lines().rev().find_map(|line| {
        let s = line.trim();
        let rest = s.strip_prefix(&prefix)?;
        let val = rest.trim().trim_matches('"').trim_matches('\'').trim();
        (!val.is_empty()).then(|| val.to_string())
    })
}

fn save_env_key(path: &FsPath, key: &str, value: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).with_context(|| {
            crate::tr!("создание папки {}", "creating folder {}", dir.display())
        })?;
    }
    let prefix = format!("{key}=");
    let commented = format!("# {key}=");
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;
    for l in existing.lines() {
        let t = l.trim();
        if t.starts_with(&prefix) || t.starts_with(&commented) {
            if !replaced {
                lines.push(format!("{key}={value}"));
                replaced = true;
            }
        } else {
            lines.push(l.to_string());
        }
    }
    if !replaced {
        lines.push(format!("{key}={value}"));
    }
    let body = format!("{}\n", lines.join("\n"));
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| crate::tr!("запись {}", "writing {}", tmp.display()))?;
    f.write_all(body.as_bytes())?;
    f.sync_all()?;
    drop(f);
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&tmp, path)
        .with_context(|| crate::tr!("сохранение {}", "saving {}", path.display()))?;
    Ok(())
}

/// Взять токен управления из окружения или env-файла; если его нет — сгенерировать
/// (32 hex-символа) и сохранить в env-файл с правами 600.
pub fn ensure_token(c: &ControlSection) -> Result<String> {
    if let Some(tok) = secret_opt(&c.token_env) {
        if tok.len() < 16 {
            anyhow::bail!(crate::tr!(
                "[control] токен короче 16 символов",
                "[control] the token is shorter than 16 characters"
            ));
        }
        return Ok(tok);
    }
    let env_path = resolve_env_file(c);
    if let Some(tok) = read_env_key(&env_path, &c.token_env)
        && tok.len() >= 16
    {
        return Ok(tok);
    }
    let tok = format!("{:x}", uuid::Uuid::new_v4().as_simple());
    save_env_key(&env_path, &c.token_env, &tok)?;
    tracing::info!(
        file = %env_path.display(),
        env = %c.token_env,
        "{}",
        crate::tr!(
            "управление: сгенерирован новый токен и сохранён с правами 600",
            "control: generated a new token and saved it with mode 600"
        )
    );
    Ok(tok)
}

fn local_lan_ip() -> Option<IpAddr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:80").ok()?;
    let ip = sock.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

/// Ссылка для быстрого входа на страницу управления: `http://<IP>:<порт>/#token=<токен>`.
pub fn display_url(listen: &str, token: &str) -> String {
    let (host, port) = match listen.parse::<SocketAddr>() {
        Ok(addr) => {
            let ip = if addr.ip().is_unspecified() {
                local_lan_ip().unwrap_or_else(|| IpAddr::from([127, 0, 0, 1]))
            } else {
                addr.ip()
            };
            let h = match ip {
                IpAddr::V4(v) => v.to_string(),
                IpAddr::V6(v) => format!("[{v}]"),
            };
            (h, addr.port().to_string())
        }
        Err(_) => match listen.rsplit_once(':') {
            Some((h, p)) => {
                let h = if h.is_empty() || h == "0.0.0.0" || h == "::" || h == "[::]" {
                    local_lan_ip()
                        .map(|ip| ip.to_string())
                        .unwrap_or_else(|| "127.0.0.1".into())
                } else {
                    h.to_string()
                };
                (h, p.to_string())
            }
            None => (listen.to_string(), "7701".into()),
        },
    };
    format!("http://{host}:{port}/#token={token}")
}

pub async fn serve(rt: Arc<Runtime>) -> Result<()> {
    let c = &rt.cfg.control;
    let token = ensure_token(c)?;
    if let Err(e) = crate::keys::ensure_password(c) {
        tracing::warn!(
            "{}",
            crate::tr!(
                "ключи: пароль раздела не создан: {e:#}",
                "keys: the section password was not created: {e:#}"
            )
        );
    }
    let listener = tokio::net::TcpListener::bind(&c.listen)
        .await
        .with_context(|| format!("bind {}", c.listen))?;
    // В лог секрет не пишем; ссылку с #token= печатаем только в интерактивную консоль.
    tracing::info!(
        "{}",
        crate::tr!(
            "управление: http://{}/ (страница), /api/status",
            "control: http://{}/ (page), /api/status",
            c.listen
        )
    );
    if std::io::stdout().is_terminal() {
        println!("{}", display_url(&c.listen, &token));
    }
    let app = router(Arc::clone(&rt), token);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}

fn bad(msg: impl Into<String>) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": msg.into()}))).into_response()
}

fn mode_json(rt: &Runtime) -> Value {
    json!({"mode": if rt.mode_on() { "on" } else { "off" }})
}

fn engine_json(rt: &Runtime) -> Value {
    json!({
        "engine": rt.engine_override().map(|k| k.as_str()).unwrap_or("auto"),
        "default": rt.cfg.engine.as_str(),
        "available": EngineKind::ALL.iter().filter(|k| rt.engine(**k).is_ok()).map(|k| k.as_str()).collect::<Vec<_>>(),
    })
}

async fn status(State(ctx): State<Ctx>) -> Json<Value> {
    let rt = &ctx.rt;
    let mut v = mode_json(rt);
    v["engine"] = engine_json(rt);
    v["spend"] = serde_json::to_value(rt.budget.snapshot()).unwrap_or_default();
    v["timers"] = serde_json::to_value(rt.timers.list()).unwrap_or_default();
    v["down"] = json!(
        EngineKind::ALL
            .iter()
            .filter(|k| rt.is_down(**k))
            .map(|k| k.as_str())
            .collect::<Vec<_>>()
    );
    v["errors"] = serde_json::to_value(rt.recent_errors()).unwrap_or_default();
    v["budget"] = json!({
        "enabled": rt.cfg.budget.enabled,
        "daily_usd": rt.cfg.budget.daily_usd,
        "monthly_usd": rt.cfg.budget.monthly_usd,
    });
    v["media"] = media_json(rt);
    if v["media"]["now"]["kind"] == "spotify"
        && let Some(t) = spotify_track(rt).await
    {
        v["media"]["now"]["track"] = json!(t);
    }
    v["volume"] = volume_json(rt);
    v["night"] = json!({"enabled": rt.cfg.night.enabled, "now": rt.is_night(),
        "start": rt.cfg.night.start, "end": rt.cfg.night.end});
    v["scenes"] = json!(
        rt.cfg
            .scenes
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
    );
    v["find_phone"] = json!(rt.notifier.enabled());
    v["mcp"] = serde_json::to_value(rt.mcp.status()).unwrap_or_default();
    v["clock"] = rt.clock_status();
    v["health"] = rt.sysmon.health();
    v["bundles"] = rt.bundle_status();
    let r = &rt.cfg.routes;
    v["settings"] = json!({
        "language": rt.cfg.language,
        "fallback": rt.cfg.fallback.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
        "button": r.button.map(|k| k.as_str()),
        "wake": r.wake.iter().map(|(w, k)| (w.clone(), json!(k.as_str()))).collect::<serde_json::Map<_, _>>(),
    });
    Json(v)
}

async fn mode_get(State(ctx): State<Ctx>) -> Json<Value> {
    Json(mode_json(&ctx.rt))
}

async fn mode_set(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let on = match body.get("mode").and_then(|m| m.as_str()) {
        Some("on") => true,
        Some("off") => false,
        Some("toggle") => !ctx.rt.mode_on(),
        _ => return bad("mode: on | off | toggle"),
    };
    match ctx.rt.set_mode(on) {
        Ok(()) => Json(mode_json(&ctx.rt)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")).into_response(),
    }
}

async fn engine_get(State(ctx): State<Ctx>) -> Json<Value> {
    Json(engine_json(&ctx.rt))
}

async fn engine_set(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let name = body.get("engine").and_then(|m| m.as_str()).unwrap_or("");
    let kind = if name == "auto" {
        None
    } else {
        match EngineKind::parse(name) {
            Some(k) => Some(k),
            None => {
                return bad(crate::tr!(
                    "неизвестный движок {name}",
                    "unknown engine {name}"
                ));
            }
        }
    };
    match ctx.rt.set_engine_override(kind) {
        Ok(()) => Json(engine_json(&ctx.rt)).into_response(),
        Err(e) => bad(format!("{e:#}")),
    }
}

async fn timers_get(State(ctx): State<Ctx>) -> Json<Value> {
    Json(serde_json::to_value(ctx.rt.timers.list()).unwrap_or_default())
}

async fn timers_add(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let device = body.get("device_id").and_then(|v| v.as_str()).unwrap_or("");
    if let Some(secs) = body
        .get("seconds")
        .and_then(|v| v.as_u64())
        .filter(|s| *s > 0 && *s <= 7 * 86_400)
    {
        let label: String = body
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .chars()
            .take(80)
            .collect();
        let label = label.as_str();
        ctx.rt.timers.add_timer(secs, label, device);
    } else if let Some((h, m)) = body
        .get("time")
        .and_then(|v| v.as_str())
        .and_then(crate::intents::clock)
    {
        let daily = body.get("daily").and_then(|v| v.as_bool()).unwrap_or(false);
        ctx.rt.timers.add_alarm(h, m, daily, device);
    } else {
        return bad(crate::tr!(
            "нужно seconds от 1 до 604800 или time ЧЧ:ММ",
            "need seconds from 1 to 604800 or time HH:MM"
        ));
    }
    timers_get(State(ctx)).await.into_response()
}

async fn timer_cancel(State(ctx): State<Ctx>, Path(id): Path<u64>) -> Response {
    if ctx.rt.timers.cancel(id) {
        Json(json!({"cancelled": 1})).into_response()
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(json!({"error": crate::trs!("нет такого таймера", "no such timer")})),
        )
            .into_response()
    }
}

#[derive(serde::Deserialize)]
struct KindQuery {
    kind: Option<String>,
}

/// DELETE /api/timers — все; ?kind=timer — только таймеры (будильники остаются).
async fn timers_clear(
    State(ctx): State<Ctx>,
    axum::extract::Query(q): axum::extract::Query<KindQuery>,
) -> Json<Value> {
    use crate::timers::Kind;
    let kind = match q.kind.as_deref() {
        Some("timer") => Some(Kind::Timer),
        Some("alarm") => Some(Kind::Alarm),
        _ => None,
    };
    let n = ctx.rt.timers.cancel_all(kind);
    Json(json!({"cancelled": n}))
}

fn alarms_json(rt: &Runtime) -> Value {
    use crate::timers::{Kind, describe_days};
    let alarms: Vec<Value> = rt
        .timers
        .list()
        .into_iter()
        .filter(|t| t.kind == Kind::Alarm)
        .map(|t| {
            let mut v = serde_json::to_value(&t).unwrap_or_default();
            v["days_text"] = json!(describe_days(t.days));
            v
        })
        .collect();
    json!({
        "alarms": alarms,
        "tones": crate::notice::TONES.iter().map(|(id, title)| json!({"id": id, "title": title})).collect::<Vec<_>>(),
        "preview": true,
        "tz": rt.timers.tz().iana_name(),
    })
}

async fn alarms_get(State(ctx): State<Ctx>) -> Json<Value> {
    Json(alarms_json(&ctx.rt))
}

/// days: число-маска 0..127 или массив номеров дней 0..6 (0 — понедельник).
fn parse_days(v: &Value) -> Option<u8> {
    if let Some(n) = v.as_u64() {
        return (n <= 127).then_some(n as u8);
    }
    let a = v.as_array()?;
    a.iter().try_fold(0u8, |m, d| {
        let d = d.as_u64().filter(|d| *d < 7)?;
        Some(m | (1 << d))
    })
}

fn parse_tone(v: Option<&Value>) -> Result<Option<String>, Response> {
    let Some(v) = v else { return Ok(None) };
    let t = v.as_str().unwrap_or("");
    if t.is_empty() || crate::notice::TONES.iter().any(|(id, _)| *id == t) {
        Ok(Some(t.to_string()))
    } else {
        Err(bad(crate::tr!(
            "неизвестная мелодия {t}",
            "unknown tone {t}"
        )))
    }
}

fn parse_label(v: Option<&Value>) -> Option<String> {
    v.map(|l| l.as_str().unwrap_or("").trim().chars().take(40).collect())
}

async fn alarms_add(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let Some((h, m)) = body
        .get("time")
        .and_then(|v| v.as_str())
        .and_then(crate::intents::clock)
    else {
        return bad(crate::tr!("нужно time ЧЧ:ММ", "need time HH:MM"));
    };
    let days = match body.get("days") {
        None => 0,
        Some(d) => match parse_days(d) {
            Some(d) => d,
            None => {
                return bad(crate::tr!(
                    "days: 0..127 или список дней 0..6",
                    "days: 0..127 or a list of days 0..6"
                ));
            }
        },
    };
    let tone = match parse_tone(body.get("tone")) {
        Ok(t) => t.unwrap_or_default(),
        Err(r) => return r,
    };
    let label = parse_label(body.get("label")).unwrap_or_default();
    let device = body.get("device_id").and_then(|v| v.as_str()).unwrap_or("");
    let t = ctx
        .rt
        .timers
        .add_alarm_full(h, m, days, &label, &tone, device);
    let mut v = alarms_json(&ctx.rt);
    v["added"] = json!(t.id);
    Json(v).into_response()
}

async fn alarm_update(
    State(ctx): State<Ctx>,
    Path(id): Path<u64>,
    Json(body): Json<Value>,
) -> Response {
    let mut p = crate::timers::AlarmPatch::default();
    if let Some(t) = body.get("time") {
        match t.as_str().and_then(crate::intents::clock) {
            Some((h, m)) => (p.hour, p.minute) = (Some(h), Some(m)),
            None => return bad(crate::tr!("нужно time ЧЧ:ММ", "need time HH:MM")),
        }
    }
    if let Some(d) = body.get("days") {
        match parse_days(d) {
            Some(d) => p.days = Some(d),
            None => {
                return bad(crate::tr!(
                    "days: 0..127 или список дней 0..6",
                    "days: 0..127 or a list of days 0..6"
                ));
            }
        }
    }
    p.tone = match parse_tone(body.get("tone")) {
        Ok(t) => t,
        Err(r) => return r,
    };
    p.label = parse_label(body.get("label"));
    p.enabled = body.get("enabled").and_then(|v| v.as_bool());
    match ctx.rt.timers.update_alarm(id, p) {
        Some(_) => Json(alarms_json(&ctx.rt)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": crate::trs!("нет такого будильника", "no such alarm")})),
        )
            .into_response(),
    }
}

/// Прослушать мелодию: несколько секунд на текущей громкости.
async fn alarm_preview(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let tone = match parse_tone(body.get("tone")) {
        Ok(t) => t.unwrap_or_default(),
        Err(r) => return r,
    };
    let _ = ctx.rt.events.send(crate::runtime::DeviceEvent::Ring {
        device_id: String::new(),
        kind: "preview".into(),
        label: String::new(),
        volume: None,
        tone,
    });
    Json(json!({"ok": true})).into_response()
}

/// Громкость по шкале страницы 0..10 с шагом 0,1; null — Echo ещё не
/// подключалась.
fn volume_json(rt: &Runtime) -> Value {
    json!(crate::volume::load(&rt.state).map(|v| (v as f64 * 100.0).round() / 10.0))
}

/// «Исполнитель — трек» Spotify для главной. Web API спрашиваем не чаще
/// раза в 10 с: страница опрашивает статус каждые 5 с.
async fn spotify_track(rt: &Runtime) -> Option<String> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);
    let sp = rt.spotify.as_ref()?;
    if let Some((at, t)) = CACHE.lock().unwrap().as_ref()
        && at.elapsed() < Duration::from_secs(10)
    {
        return t.clone();
    }
    let t = match tokio::time::timeout(Duration::from_secs(3), sp.currently_playing()).await {
        Ok(Ok(Some(n))) if n.artist.is_empty() => Some(n.title),
        Ok(Ok(Some(n))) => Some(format!("{} — {}", n.artist, n.title)),
        Ok(Ok(None)) => None,
        Ok(Err(e)) => {
            tracing::debug!(
                "{}",
                crate::tr!("spotify: что играет: {e:#}", "spotify: now playing: {e:#}")
            );
            None
        }
        Err(_) => None,
    };
    *CACHE.lock().unwrap() = Some((Instant::now(), t.clone()));
    t
}

async fn volume(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let device_id = body
        .get("device_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let (level, step) = match (
        body.get("level").and_then(|v| v.as_f64()),
        body.get("change").and_then(|v| v.as_str()),
    ) {
        (Some(l), _) => (Some((l / 10.0).clamp(0.0, 1.0) as f32), 0),
        (None, Some("up")) => (None, 1),
        (None, Some("down")) => (None, -1),
        _ => {
            return bad(crate::tr!(
                "нужно level 0..10 или change up|down",
                "need level 0..10 or change up|down"
            ));
        }
    };
    // Чужой device_id edge молча пропустил бы, а страница показала бы успех.
    let known = ctx.rt.edge_device.lock().unwrap().clone();
    if !device_id.is_empty()
        && let Some(k) = known
        && k != device_id
    {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": crate::tr!(
                "нет колонки {device_id}, подключена {k}",
                "no speaker {device_id}, connected: {k}"
            )})),
        )
            .into_response();
    }
    tracing::info!(
        ?level,
        step,
        "{}",
        crate::tr!("громкость со страницы", "volume from the page")
    );
    let _ = ctx.rt.events.send(crate::runtime::DeviceEvent::Volume {
        device_id,
        level,
        step,
    });
    Json(json!({"ok": true})).into_response()
}

fn media_json(rt: &Runtime) -> Value {
    let m = &rt.cfg.media;
    let stations = rt.media.stations();
    let logos: serde_json::Map<String, Value> = stations
        .iter()
        .filter_map(|s| {
            crate::radio::logo_path(&s.url, &s.name).map(|p| (s.name.clone(), json!(p)))
        })
        .collect();
    json!({
        "enabled": m.enabled,
        "now": rt.media.now(),
        "sleep_until": rt.media.sleep_until(),
        "radio": stations.into_iter().map(|s| s.name).collect::<Vec<_>>(),
        "radio_logos": logos,
        "radio_favorites": rt.music.favorites(),
        "podcasts": m.podcasts.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        "sounds": crate::media::SoundKind::ALL.iter().map(|k| json!({"id": k.id(), "title": k.title(false)})).collect::<Vec<_>>(),
        "sleep_minutes": m.sleep_minutes,
        "sounds_ok": true,
        "airplay": rt.cfg.airplay.enabled,
        "spotify": rt.cfg.spotify.enabled,
        "spotify_api": rt.spotify.is_some(),
    })
}

async fn media_get(State(ctx): State<Ctx>) -> Json<Value> {
    Json(media_json(&ctx.rt))
}

fn toolbox(ctx: &Ctx, body: &Value) -> crate::tools::Toolbox {
    let dev = body.get("device_id").and_then(|v| v.as_str()).unwrap_or("");
    crate::tools::Toolbox::new(Arc::clone(&ctx.rt), dev, false)
}

async fn media_set(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    use crate::intents::Intent;
    if !ctx.rt.cfg.media.enabled {
        return bad(crate::tr!("[media] выключен", "[media] is off"));
    }
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let minutes = body
        .get("minutes")
        .and_then(|v| v.as_u64())
        .map(|m| m.min(720) as u32);
    let intent = match body.get("action").and_then(|v| v.as_str()) {
        Some("radio") => Intent::PlayRadio {
            query: name,
            minutes,
        },
        Some("podcast") => Intent::PlayPodcast(name),
        Some("sound") => match crate::media::SoundKind::parse(&name) {
            Some(kind) => Intent::PlaySound { kind, minutes },
            None => return bad("name: white|pink|brown|rain|ocean|fan"),
        },
        Some("spotify") => Intent::PlayMusic(name),
        Some("pause") => Intent::Music(crate::intents::MusicAction::Pause),
        Some("resume") => Intent::Music(crate::intents::MusicAction::Resume),
        Some("next") => Intent::Music(crate::intents::MusicAction::Next),
        Some("previous") => Intent::Music(crate::intents::MusicAction::Previous),
        Some("now") => Intent::NowPlaying,
        // Таймер сна: minutes > 0 — завести, 0 или нет — отменить.
        Some("sleep") => Intent::SleepTimer(minutes.filter(|m| *m > 0)),
        Some("stop") => {
            let was = ctx
                .rt
                .stop_playback(body.get("device_id").and_then(|v| v.as_str()).unwrap_or(""));
            return Json(json!({"stopped": was, "now": Value::Null})).into_response();
        }
        _ => {
            return bad(
                "action: radio | podcast | sound | spotify | pause | resume | next | previous | now | sleep | stop",
            );
        }
    };
    let said = toolbox(&ctx, &body).run(intent, "ru").await;
    Json(
        json!({"said": said, "now": ctx.rt.media.now(), "sleep_until": ctx.rt.media.sleep_until()}),
    )
    .into_response()
}

async fn scene(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("");
    if !ctx.rt.cfg.scenes.iter().any(|s| s.name == name) {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error": crate::trs!("нет такого сценария", "no such scene")})),
        )
            .into_response();
    }
    let said = toolbox(&ctx, &body).run_scene(name, "ru").await;
    Json(json!({"said": said})).into_response()
}

async fn find_phone(State(ctx): State<Ctx>) -> Response {
    if !ctx.rt.notifier.enabled() {
        return bad(crate::tr!("[notify] не настроен", "[notify] is not set up"));
    }
    ctx.rt.notifier.find_phone(false);
    Json(json!({"ok": true})).into_response()
}

async fn led(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let pattern = body
        .get("pattern")
        .and_then(|v| v.as_str())
        .unwrap_or("pulse");
    if !["pulse", "solid", "spin", "off"].contains(&pattern) {
        return bad("pattern: pulse | solid | spin | off");
    }
    let color: Vec<u8> = body
        .get("color")
        .and_then(|c| c.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_u64())
                .map(|x| x.min(255) as u8)
                .collect()
        })
        .unwrap_or_else(|| vec![0, 120, 255]);
    if color.len() != 3 {
        return bad("color: [r, g, b]");
    }
    let secs = body
        .get("seconds")
        .and_then(|v| v.as_u64())
        .unwrap_or(10)
        .min(3600);
    if !ctx.rt.cfg.led.enabled {
        return bad(crate::tr!("[led] выключен", "[led] is off"));
    }
    let dev = body.get("device_id").and_then(|v| v.as_str()).unwrap_or("");
    ctx.rt.led(
        dev,
        json!({"pattern": pattern, "colors": [color], "ttlSec": secs}),
    );
    Json(json!({"ok": true})).into_response()
}

#[derive(serde::Deserialize)]
struct SpendQuery {
    period: Option<String>,
}

/// Траты: счётчики, лимиты и разбивка по сервисам за period
/// (today | 7d | 30d | month, по умолчанию 7d).
async fn spend(
    State(ctx): State<Ctx>,
    axum::extract::Query(q): axum::extract::Query<SpendQuery>,
) -> Json<Value> {
    let mut v = serde_json::to_value(ctx.rt.budget.snapshot()).unwrap_or_default();
    let period = q.period.as_deref().unwrap_or("7d");
    v["period"] = json!(period);
    v["report"] = serde_json::to_value(ctx.rt.budget.report(period)).unwrap_or_default();
    v["prices"] = serde_json::to_value(&ctx.rt.cfg.budget.prices).unwrap_or_default();
    v["enabled"] = json!(ctx.rt.cfg.budget.enabled);
    v["daily_usd"] = json!(ctx.rt.cfg.budget.daily_usd);
    v["monthly_usd"] = json!(ctx.rt.cfg.budget.monthly_usd);
    v["timezone"] = json!(ctx.rt.tz_name());
    Json(v)
}

async fn models_list(
    State(ctx): State<Ctx>,
    Path((part, provider)): Path<(String, String)>,
) -> Response {
    match crate::bundles::list_models(&ctx.rt.cfg, &part, &provider).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": format!("{e:#}")})),
        )
            .into_response(),
    }
}

async fn voices_preview(
    State(ctx): State<Ctx>,
    Json(req): Json<crate::bundles::PreviewRequest>,
) -> Response {
    // Превью и проверка тратят те же платные API, что и разговор.
    if let Some(l) = ctx.rt.budget.exceeded() {
        return (
            StatusCode::PAYMENT_REQUIRED,
            crate::tr!("лимит трат исчерпан ({l})", "spending limit reached ({l})"),
        )
            .into_response();
    }
    match crate::bundles::preview_voice(&ctx.rt, req).await {
        Ok(audio) => {
            let mut r = audio.bytes.into_response();
            r.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(audio.content_type),
            );
            r.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
        Err(crate::bundles::PreviewError::BadRequest(m)) => {
            (StatusCode::BAD_REQUEST, Json(json!({"error": m}))).into_response()
        }
        Err(crate::bundles::PreviewError::TooManyRequests(m)) => {
            (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error": m}))).into_response()
        }
        Err(crate::bundles::PreviewError::Upstream(m)) => {
            (StatusCode::BAD_GATEWAY, Json(json!({"error": m}))).into_response()
        }
    }
}

async fn voices_list(
    State(ctx): State<Ctx>,
    Path((part, provider)): Path<(String, String)>,
    axum::extract::Query(q): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    let model = q.get("model").map(String::as_str);
    let search = q.get("search").map(String::as_str);
    match crate::bundles::list_voices(&ctx.rt.cfg, &part, &provider, model, search).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": format!("{e:#}")})),
        )
            .into_response(),
    }
}

async fn voices_elevenlabs(State(ctx): State<Ctx>) -> Response {
    match crate::bundles::elevenlabs_voices(&ctx.rt.cfg).await {
        Ok(v) => Json(json!(
            v.into_iter()
                .map(|(id, name)| json!({"id": id, "name": name}))
                .collect::<Vec<_>>()
        ))
        .into_response(),
        Err(e) => bad(crate::bundles::reason_text(&format!("{e:#}"))),
    }
}

async fn voices_gemini(State(ctx): State<Ctx>) -> Response {
    let s = &ctx.rt.cfg.gemini_live;
    let r = match crate::config::secret(&s.api_key_env) {
        Ok(key) => crate::engine::gemini::list_voices(s, &key).await,
        Err(e) => Err(e),
    };
    match r {
        Ok(v) => Json(json!(v)).into_response(),
        Err(e) => bad(crate::bundles::reason_text(&format!("{e:#}"))),
    }
}

async fn settings_get(State(ctx): State<Ctx>) -> Json<Value> {
    Json(crate::settings::state(&ctx.rt.cfg))
}

/// `{ "pipeline.silence_ms": 600, "night.start": null }`: null — как в toml.
async fn settings_set(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let Some(m) = body.as_object() else {
        return bad(crate::trs!(
            "нужен объект {ключ: значение}",
            "need an object {key: value}"
        ));
    };
    match crate::settings::update(&ctx.rt.cfg, crate::settings::toml_text(), m) {
        Ok(()) => Json(crate::settings::state(&ctx.rt.cfg)).into_response(),
        Err(e) => bad(format!("{e:#}")),
    }
}

/// Что код дописывает к промпту со страницы «Модель» для основной связки.
/// Итоговая настройка: toml, правки со страницы, связки и выбор голосом.
async fn config_get(State(ctx): State<Ctx>) -> Json<Value> {
    let rt = &ctx.rt;
    let mut v = crate::settings::effective(&rt.cfg);
    let (lib, stored) = rt.library();
    let name = |id: &str| lib.get(id).map(|x| x.name.clone());
    let (b, _) = rt.bundles();
    v["bundles"] = json!({
        "from_page": stored,
        "primary": {"name": name(&lib.primary), "engine": b.primary.engine.as_str()},
        "backup": b.backup.as_ref().map(|x| json!({
            "name": lib.backup.as_deref().and_then(name),
            "engine": x.engine.as_str(),
        })),
    });
    v["runtime"] = json!({
        "engine_override": rt.engine_override().map(|k| k.as_str()),
        "mode_on": rt.mode_on(),
        "location": rt.location().map(|l| l.name),
        "timezone": rt.tz_name(),
    });
    Json(v)
}

async fn prompt_get(State(ctx): State<Ctx>) -> Json<Value> {
    use crate::config::EngineKind;
    let rt = &ctx.rt;
    let (lib, _) = rt.library();
    let name = lib
        .get(&lib.primary)
        .map(|x| x.name.clone())
        .unwrap_or_default();
    let (b, _) = rt.bundles();
    let parts: Vec<(&str, String)> = match b.primary.apply(&rt.cfg) {
        Ok(c) => match c.engine {
            EngineKind::Pipeline => {
                let mut v = crate::engine::pipeline::prompt_extras(
                    &c.pipeline.llm,
                    rt,
                    crate::engine::providers::tags_rule(&c.pipeline.tts),
                );
                if rt.auto_language() {
                    v.push(("Язык", crate::lang::reply_rule(rt.languages())));
                }
                v
            }
            EngineKind::GeminiLive => rt
                .realtime_prompt_parts(&c.gemini_live.instructions)
                .into_iter()
                .skip(1)
                .collect(),
            EngineKind::OpenaiRealtime => rt
                .realtime_prompt_parts(&c.openai_realtime.instructions)
                .into_iter()
                .skip(1)
                .collect(),
            _ => vec![],
        },
        Err(_) => vec![],
    };
    Json(json!({
        "bundle": name,
        "engine": b.primary.engine.as_str(),
        "uses_prompt": matches!(
            b.primary.engine,
            EngineKind::Pipeline | EngineKind::GeminiLive | EngineKind::OpenaiRealtime
        ),
        "extras": parts
            .into_iter()
            .map(|(t, x)| json!({"title": t, "text": x}))
            .collect::<Vec<_>>(),
    }))
}

/// Перезапуск dotvoice, чтобы применить настройки: сторож поднимает его
/// за пару секунд.
async fn restart(State(ctx): State<Ctx>) -> Json<Value> {
    tracing::info!(
        "{}",
        crate::tr!(
            "перезапуск по запросу со страницы",
            "restart requested from the page"
        )
    );
    tokio::spawn(async move {
        ctx.rt.sysmon.save_on_exit();
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        crate::state::flush();
        std::process::exit(0);
    });
    Json(json!({"ok": true}))
}

#[derive(serde::Deserialize)]
struct SysmonQuery {
    range: Option<String>,
}

async fn sysmon_get(
    State(ctx): State<Ctx>,
    axum::extract::Query(q): axum::extract::Query<SysmonQuery>,
) -> Json<Value> {
    let sm = Arc::clone(&ctx.rt.sysmon);
    let range = q.range.unwrap_or_else(|| "24h".into());
    // Чтение /proc по всем процессам — не в рабочем потоке tokio.
    let v = tokio::task::spawn_blocking(move || sm.report(&range))
        .await
        .unwrap_or_else(|_| json!({"available": false}));
    Json(v)
}

fn bundles_json(rt: &Runtime) -> Value {
    let (b, stored) = rt.bundles();
    let (library, _) = rt.library();
    // Чего не хватает каждой сохранённой связке (ключи, файлы входа).
    let item_problems: serde_json::Map<String, Value> = library
        .items
        .iter()
        .map(|it| (it.id.clone(), json!(it.bundle.problems_structured(&rt.cfg))))
        .collect();
    json!({
        "library": library,
        "item_problems": item_problems,
        "bundles": b,
        "stored": stored,
        "keys": crate::bundles::key_catalog(&rt.cfg),
        "status": rt.bundle_status(),
    })
}

async fn bundles_get(State(ctx): State<Ctx>) -> Json<Value> {
    Json(bundles_json(&ctx.rt))
}

async fn bundles_set(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    // Библиотека связок {items, primary, backup}.
    if body.get("items").is_some() {
        let l: crate::bundles::Library = match serde_json::from_value(body) {
            Ok(l) => l,
            Err(e) => return bad(crate::tr!("связки: {e}", "engine bundles: {e}")),
        };
        return match ctx.rt.set_library(Some(l)) {
            Ok(()) => Json(bundles_json(&ctx.rt)).into_response(),
            Err(e) => bad(format!("{e:#}")),
        };
    }
    // Старый формат: основная и запасная.
    let b: crate::bundles::Bundles = match serde_json::from_value(body) {
        Ok(b) => b,
        Err(e) => return bad(crate::tr!("связки: {e}", "engine bundles: {e}")),
    };
    match ctx.rt.set_bundles(Some(b)) {
        Ok(()) => Json(bundles_json(&ctx.rt)).into_response(),
        Err(e) => bad(format!("{e:#}")),
    }
}

async fn bundles_reset(State(ctx): State<Ctx>) -> Response {
    match ctx.rt.set_bundles(None) {
        Ok(()) => Json(bundles_json(&ctx.rt)).into_response(),
        Err(e) => bad(format!("{e:#}")),
    }
}

async fn bundles_check(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let b: crate::bundles::Bundle =
        match serde_json::from_value(body.get("bundle").cloned().unwrap_or(Value::Null)) {
            Ok(b) => b,
            Err(e) => return bad(crate::tr!("связка: {e}", "engine bundle: {e}")),
        };
    if let Some(l) = ctx.rt.budget.exceeded() {
        return (
            StatusCode::PAYMENT_REQUIRED,
            crate::tr!("лимит трат исчерпан ({l})", "spending limit reached ({l})"),
        )
            .into_response();
    }
    Json(crate::bundles::check(&ctx.rt, &b).await).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ips() {
        assert!(private_ip("192.168.1.5".parse().unwrap()));
        assert!(private_ip("10.0.0.1".parse().unwrap()));
        assert!(private_ip("127.0.0.1".parse().unwrap()));
        assert!(private_ip("::ffff:192.168.1.5".parse().unwrap()));
        assert!(private_ip("fd00::1".parse().unwrap()));
        assert!(!private_ip("8.8.8.8".parse().unwrap()));
        assert!(!private_ip("2001:4860::1".parse().unwrap()));
    }

    #[test]
    fn tokens() {
        assert!(token_eq("abc", "abc"));
        assert!(!token_eq("abc", "abd"));
        assert!(!token_eq("abc", "abcd"));
    }
}

// ---------------------------------------------------------------- радио

fn radio_json(rt: &Runtime) -> Value {
    let (list, default) = rt.media.radio_list();
    let entry = |s: &crate::config::Station, fixed: bool| {
        let mut obj = json!({
            "name": s.name, "url": s.url, "aliases": s.aliases, "tags": s.tags, "fixed": fixed,
            "fav": rt.music.is_favorite(&s.name)
        });
        if let Some(logo) = crate::radio::logo_path(&s.url, &s.name) {
            obj["logo"] = json!(logo);
        }
        obj
    };
    let fixed = rt.cfg.media.radio.iter().map(|s| entry(s, true));
    let own = list.iter().map(|s| entry(s, false));
    json!({
        "enabled": rt.cfg.media.enabled,
        "stations": fixed.chain(own).collect::<Vec<_>>(),
        "favorites": rt.music.favorites(),
        "default": default,
        "catalog": rt.cfg.media.radio_catalog,
    })
}

async fn radio_get(State(ctx): State<Ctx>) -> Json<Value> {
    Json(radio_json(&ctx.rt))
}

#[derive(serde::Deserialize)]
struct RadioBody {
    stations: Vec<crate::config::Station>,
}

async fn radio_set(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let b: RadioBody = match serde_json::from_value(body) {
        Ok(b) => b,
        Err(e) => return bad(crate::tr!("станции: {e}", "stations: {e}")),
    };
    match ctx.rt.media.set_radio_list(Some(b.stations)) {
        Ok(()) => Json(radio_json(&ctx.rt)).into_response(),
        Err(e) => bad(format!("{e:#}")),
    }
}

async fn radio_favorite(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let name = body.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
    if name.is_empty() || name.chars().count() > 120 {
        return bad(crate::tr!("нужно name", "need name"));
    }
    let on = body.get("on").and_then(|v| v.as_bool()).unwrap_or(true);
    if on
        && !ctx.rt.music.is_favorite(name)
        && ctx.rt.music.favorites().len() >= crate::music_lib::FAVS_MAX
    {
        return bad(crate::tr!(
            "в избранном не больше {} станций",
            "no more than {} stations in favorites",
            crate::music_lib::FAVS_MAX
        ));
    }
    ctx.rt.music.set_favorite(name, on);
    Json(json!({"favorites": ctx.rt.music.favorites()})).into_response()
}

// ---------------------------------------------------------------- музыка (Spotify)

#[derive(serde::Deserialize)]
struct MusicSearchQuery {
    q: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
}

fn spotify_or_err(rt: &Runtime) -> Result<Arc<crate::spotify::SpotifyClient>, Response> {
    rt.spotify.clone().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": crate::trs!(
                "Spotify не настроен: нужны [spotify] enabled и SPOTIFY_CLIENT_ID, SPOTIFY_CLIENT_SECRET, SPOTIFY_REFRESH_TOKEN в dotvoice.env",
                "Spotify is not set up: [spotify] enabled and SPOTIFY_CLIENT_ID, SPOTIFY_CLIENT_SECRET, SPOTIFY_REFRESH_TOKEN in dotvoice.env are needed"
            )})),
        )
            .into_response()
    })
}

fn upstream(e: anyhow::Error) -> Response {
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({"error": format!("{e:#}")})),
    )
        .into_response()
}

async fn music_search(
    State(ctx): State<Ctx>,
    axum::extract::Query(q): axum::extract::Query<MusicSearchQuery>,
) -> Response {
    let sp = match spotify_or_err(&ctx.rt) {
        Ok(sp) => sp,
        Err(r) => return r,
    };
    let text = q.q.trim();
    if text.is_empty() || text.chars().count() > 100 {
        return bad(crate::tr!(
            "q: от 1 до 100 знаков",
            "q: 1 to 100 characters"
        ));
    }
    match sp.search_items(text, q.kind.as_deref()).await {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(e) => upstream(e),
    }
}

async fn music_play(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let sp = match spotify_or_err(&ctx.rt) {
        Ok(sp) => sp,
        Err(r) => return r,
    };
    let mut item: crate::music_lib::Item = match serde_json::from_value(body) {
        Ok(i) => i,
        Err(e) => return bad(format!("{e}")),
    };
    // Подписи и обложка приходят со страницы: обрезать, обложку — только с CDN Spotify.
    item.title = item.title.chars().take(200).collect();
    item.subtitle = item.subtitle.chars().take(200).collect();
    item.image = item.image.filter(|u| {
        [
            "https://i.scdn.co/",
            "https://mosaic.scdn.co/",
            "https://image-cdn-ak.spotifycdn.com/",
            "https://image-cdn-fa.spotifycdn.com/",
        ]
        .iter()
        .any(|p| u.starts_with(p))
    });
    if item.title.trim().is_empty() {
        item.title = item.uri.clone();
    }
    match sp.play_uri(item).await {
        Ok(crate::spotify::PlayOutcome::Started(title)) => {
            Json(json!({"ok": true, "title": title})).into_response()
        }
        Ok(crate::spotify::PlayOutcome::Unavailable) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": crate::trs!(
                "Колонка не видна в Spotify. Приёмник перезапущен, попробуйте через пару секунд",
                "The speaker is not visible in Spotify. The receiver was restarted, try again in a couple of seconds"
            )})),
        )
            .into_response(),
        Ok(crate::spotify::PlayOutcome::NotFound) => bad(crate::tr!("не найдено", "not found")),
        Err(e) => {
            let m = e.to_string();
            if m.contains("неверный uri") || m.contains("invalid Spotify uri") {
                bad(format!("{e:#}"))
            } else {
                upstream(e)
            }
        }
    }
}

async fn music_now(State(ctx): State<Ctx>) -> Response {
    let sp = match spotify_or_err(&ctx.rt) {
        Ok(sp) => sp,
        Err(r) => return r,
    };
    match sp.now_item().await {
        Ok(v) => Json(json!({"now": v, "media": ctx.rt.media.now()})).into_response(),
        Err(e) => upstream(e),
    }
}

async fn music_history(State(ctx): State<Ctx>) -> Json<Value> {
    Json(json!({"history": ctx.rt.music.history(), "spotify_api": ctx.rt.spotify.is_some()}))
}

#[derive(serde::Deserialize)]
struct UriQuery {
    #[serde(default)]
    uri: Option<String>,
}

async fn music_history_delete(
    State(ctx): State<Ctx>,
    axum::extract::Query(q): axum::extract::Query<UriQuery>,
) -> Json<Value> {
    let n = ctx.rt.music.forget(q.uri.as_deref().filter(|u| !u.is_empty()));
    Json(json!({"removed": n, "history": ctx.rt.music.history()}))
}

async fn radio_reset(State(ctx): State<Ctx>) -> Response {
    match ctx.rt.media.set_radio_list(None) {
        Ok(()) => Json(radio_json(&ctx.rt)).into_response(),
        Err(e) => bad(format!("{e:#}")),
    }
}

async fn mcp_refresh(State(ctx): State<Ctx>) -> Json<Value> {
    ctx.rt.mcp.refresh_all().await;
    Json(json!({"mcp": ctx.rt.mcp.status()}))
}

#[derive(serde::Deserialize)]
struct McpCallReq {
    name: String,
    #[serde(default)]
    args: Value,
}

/// Проверочный вызов MCP-инструмента без голоса: возвращает тот же текст, что получит модель.
async fn mcp_call(State(ctx): State<Ctx>, Json(req): Json<McpCallReq>) -> Response {
    if !ctx.rt.mcp.has_tool(&req.name) {
        return bad(crate::tr!(
            "нет MCP-инструмента {}",
            "no MCP tool {}",
            req.name
        ));
    }
    let args = if req.args.is_null() {
        json!({})
    } else {
        req.args
    };
    let text = ctx.rt.mcp.call(&req.name, args).await;
    Json(json!({"name": req.name, "result": text})).into_response()
}

async fn clock_get(State(ctx): State<Ctx>) -> Json<Value> {
    Json(ctx.rt.clock_status())
}

/// `{ "timezone": "Europe/Moscow" | null, "auto_sync": true | false }`.
async fn clock_set(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let Some(obj) = body.as_object() else {
        return bad(crate::trs!(
            "нужен объект {timezone?, auto_sync?}",
            "need an object {timezone?, auto_sync?}"
        ));
    };
    if let Some(tz_val) = obj.get("timezone") {
        let tz_arg = if tz_val.is_null() {
            None
        } else if let Some(s) = tz_val.as_str() {
            Some(s)
        } else {
            return bad(crate::tr!(
                "timezone: строка IANA или null",
                "timezone: an IANA string or null"
            ));
        };
        if let Err(e) = ctx.rt.set_timezone(tz_arg) {
            return bad(format!("{e:#}"));
        }
    }
    if let Some(auto_val) = obj.get("auto_sync") {
        let Some(on) = auto_val.as_bool() else {
            return bad(crate::tr!(
                "auto_sync: true или false",
                "auto_sync: true or false"
            ));
        };
        ctx.rt.set_clock_auto_sync(on);
    }
    Json(ctx.rt.clock_status()).into_response()
}

async fn clock_sync(State(ctx): State<Ctx>) -> Response {
    match tokio::time::timeout(
        std::time::Duration::from_secs(10),
        ctx.rt.clock.sync_now(true),
    )
    .await
    {
        Ok(Ok(_)) => Json(ctx.rt.clock_status()).into_response(),
        Ok(Err(e)) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({
                "error": crate::tr!(
                    "не удалось синхронизировать время: {e:#}",
                    "could not sync the time: {e:#}"
                ),
                "clock": ctx.rt.clock_status(),
            })),
        )
            .into_response(),
        Err(_) => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(json!({
                "error": crate::trs!(
                    "нет ответа от серверов времени за 10 с",
                    "no answer from the time servers within 10 s"
                ),
                "clock": ctx.rt.clock_status(),
            })),
        )
            .into_response(),
    }
}

fn location_state(rt: &crate::runtime::Runtime) -> Value {
    json!({
        "location": rt.location(),
        "source": rt.location_source(),
        "timezone": rt.tz_name(),
    })
}

async fn location_get(State(ctx): State<Ctx>) -> Json<Value> {
    Json(location_state(&ctx.rt))
}

/// `{name, latitude, longitude, timezone?}` или `null` — сбросить к toml.
async fn location_set(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    let loc = if body.is_null() {
        None
    } else {
        match serde_json::from_value::<crate::location::Location>(body) {
            Ok(l) => Some(l),
            Err(e) => {
                return bad(crate::tr!(
                    "нужен объект {{name, latitude, longitude, timezone?}} или null: {e}",
                    "need an object {{name, latitude, longitude, timezone?}} or null: {e}"
                ));
            }
        }
    };
    if let Err(e) = ctx.rt.set_location(loc) {
        return bad(format!("{e:#}"));
    }
    Json(location_state(&ctx.rt)).into_response()
}

#[derive(serde::Deserialize)]
struct LocationQuery {
    q: String,
}

async fn location_search(
    State(ctx): State<Ctx>,
    axum::extract::Query(q): axum::extract::Query<LocationQuery>,
) -> Response {
    if q.q.chars().count() > 100 {
        return bad(crate::tr!("q: до 100 символов", "q: up to 100 characters"));
    }
    match crate::location::search(&ctx.rt.cfg.weather.geocode_url, &q.q, "ru", 8).await {
        Ok(v) => Json(json!({ "results": v })).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

/// Полный список IANA часовых поясов из встроенной базы jiff (без Etc/POSIX-дублей).
async fn timezones_get() -> Json<Value> {
    static LIST: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    let zones = LIST.get_or_init(|| {
        const PREFIXES: &[&str] = &[
            "Africa/",
            "America/",
            "Antarctica/",
            "Arctic/",
            "Asia/",
            "Atlantic/",
            "Australia/",
            "Europe/",
            "Indian/",
            "Pacific/",
        ];
        let mut v: Vec<String> = jiff::tz::db()
            .available()
            .map(|n| n.as_str().to_string())
            .filter(|s| s == "UTC" || PREFIXES.iter().any(|p| s.starts_with(p)))
            .collect();
        v.sort();
        v.dedup();
        v
    });
    Json(json!({ "timezones": zones }))
}

#[derive(serde::Deserialize)]
struct SearchQuery {
    q: String,
}

#[derive(serde::Deserialize)]
struct JournalQuery {
    limit: Option<usize>,
}

/// Журнал разговоров, новые сверху.
async fn journal_list(
    State(ctx): State<Ctx>,
    axum::extract::Query(q): axum::extract::Query<JournalQuery>,
) -> Json<Value> {
    let j = &ctx.rt.journal;
    let limit = q.limit.unwrap_or(100).clamp(1, 1000);
    Json(json!({
        "enabled": j.enabled(),
        "text": ctx.rt.cfg.journal.text,
        "keep_audio": ctx.rt.cfg.journal.keep_audio,
        "entries": j.list(limit),
    }))
}

/// Звук фразы из журнала (WAV).
async fn journal_audio(State(ctx): State<Ctx>, Path(id): Path<u64>) -> Response {
    let Some(p) = ctx.rt.journal.audio_path(id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(&p).await {
        Ok(b) => ([(header::CONTENT_TYPE, "audio/wav")], b).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn radio_search(
    State(ctx): State<Ctx>,
    axum::extract::Query(q): axum::extract::Query<SearchQuery>,
) -> Response {
    let q = q.q.trim();
    if q.is_empty() || q.chars().count() > 100 {
        return bad(crate::tr!(
            "q: от 1 до 100 знаков",
            "q: 1 to 100 characters"
        ));
    }
    match ctx.rt.media.catalog(q, 20).await {
        Ok(v) => Json(json!({"results": v})).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({"error": format!("{e:#}")})),
        )
            .into_response(),
    }
}

async fn radio_play(State(ctx): State<Ctx>, Json(body): Json<Value>) -> Response {
    if !ctx.rt.cfg.media.enabled {
        return bad(crate::tr!("[media] выключен", "[media] is off"));
    }
    let get = |k: &str| {
        body.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let st = crate::config::Station {
        name: get("name"),
        url: get("url"),
        aliases: vec![],
        tags: vec![],
    };
    if st.name.is_empty() {
        return bad(crate::tr!("нужно name", "need name"));
    }
    if let Err(e) = crate::radio::check_url(&st.url) {
        return bad(format!("{e:#}"));
    }
    let minutes = body
        .get("minutes")
        .and_then(|v| v.as_u64())
        .map(|m| m.min(720) as u32);
    let dev = get("device_id");
    match ctx.rt.media.play_station(&st, &dev, minutes).await {
        Ok(name) => Json(json!({
            "said": crate::tr!("Включаю {name}.", "Playing {name}."),
            "now": ctx.rt.media.now(),
        }))
        .into_response(),
        Err(e) => bad(format!("{e:#}")),
    }
}
