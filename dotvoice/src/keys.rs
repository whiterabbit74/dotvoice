//! Ключи API со страницы управления.
//!
//! - Ключ только записывается: API никогда не отдаёт значение, только «задан»,
//!   последние 4 символа (если ключ длиннее 12) и время замены.
//! - Хранение — тот же env-файл (`DOTVOICE_ENV_FILE`, на Echo
//!   /data/local/etc/dotvoice.env): права 600, запись через временный файл и
//!   rename. Прежнее значение уходит в `<env-файл>.prev` (600) для отката.
//! - Значение применяется сразу (оверлей в `config::secret`), кроме ключей,
//!   которые читаются только при старте: для них ответ говорит «нужен перезапуск».
//! - «Проверить» — бесплатный запрос к провайдеру (список моделей, данные
//!   аккаунта), без генерации.
//! - Защита поверх токена управления: пароль раздела в заголовке
//!   `X-Keys-Password` (`DOTVOICE_KEYS_PASSWORD` в env-файле), блокировка после
//!   5 неверных попыток, Host только локальный (против DNS rebinding), Origin
//!   только свой. Токен управления есть у Home Assistant и «Команд», пароль —
//!   только у владельца.
//!
//! - GET  /api/keys                 — список: [{env, title, set, last4, changed, check, apply}]
//! - POST /api/keys                 — {"env", "value"} сохранить
//! - POST /api/keys/check           — {"env", "value"?} проверить сохранённый или введённый
//! - POST /api/keys/rollback        — {"env"} вернуть прежнее значение

use crate::config::{Config, ControlSection, secret_opt, set_secret_override};
use crate::runtime::Runtime;
use anyhow::{Context, Result, bail};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const PASSWORD_ENV: &str = "DOTVOICE_KEYS_PASSWORD";
const MAX_FAILS: u32 = 5;
const LOCK: Duration = Duration::from_secs(60);

/// Чем проверять ключ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Check {
    OpenAi,
    Gemini,
    ElevenLabs,
    OpenRouter,
    Anthropic,
    Spotify,
    Mcp(String),
    Ha(String),
    /// Бесплатной проверки нет (поиск тратит запрос).
    None,
}

/// Когда вступает в силу.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    Now,
    Restart,
    McpRefresh,
}

impl Apply {
    fn as_str(self) -> &'static str {
        match self {
            Apply::Now | Apply::McpRefresh => "now",
            Apply::Restart => "restart",
        }
    }
}

#[derive(Debug, Clone)]
pub struct KeyInfo {
    pub env: String,
    pub title: String,
    pub hint: String,
    pub check: Check,
    pub apply: Apply,
}

fn k(env: &str, title: &str, hint: &str, check: Check, apply: Apply) -> KeyInfo {
    KeyInfo {
        env: env.into(),
        title: title.into(),
        hint: hint.into(),
        check,
        apply,
    }
}

/// Все ключи, которые можно менять со страницы. Переменные вне списка
/// (порты файрвола, SSL_CERT_FILE, токен управления) отсюда не пишутся.
pub fn catalog(cfg: &Config) -> Vec<KeyInfo> {
    let mut v = vec![
        k(
            "OPENAI_API_KEY",
            "OpenAI",
            "Распознавание, озвучка, модели GPT, Realtime",
            Check::OpenAi,
            Apply::Now,
        ),
        k(
            "GEMINI_API_KEY",
            "Google Gemini",
            "Gemini Live и модели Gemini",
            Check::Gemini,
            Apply::Now,
        ),
        k(
            "ELEVENLABS_API_KEY",
            "ElevenLabs",
            "Голоса и распознавание ElevenLabs",
            Check::ElevenLabs,
            Apply::Now,
        ),
        k(
            "OPENROUTER_API_KEY",
            "OpenRouter",
            "Модели через OpenRouter (DeepSeek, Claude, Llama…)",
            Check::OpenRouter,
            Apply::Now,
        ),
        k(
            "ANTHROPIC_API_KEY",
            "Anthropic",
            "Модели Claude напрямую",
            Check::Anthropic,
            Apply::Now,
        ),
        k(
            "EXA_API_KEY",
            "Exa",
            "Поиск в интернете",
            Check::None,
            Apply::Now,
        ),
        k(
            "BRAVE_API_KEY",
            "Brave Search",
            "Поиск в интернете",
            Check::None,
            Apply::Now,
        ),
    ];
    let sp = &cfg.spotify;
    for (env, title) in [
        (&sp.client_id_env, "Spotify: Client ID"),
        (&sp.client_secret_env, "Spotify: Client Secret"),
        (&sp.refresh_token_env, "Spotify: Refresh token"),
    ] {
        v.push(k(
            env,
            title,
            "Spotify Web API",
            Check::Spotify,
            Apply::Restart,
        ));
    }
    v.push(k(
        "SPOTIFY_SOLOIST_KEY",
        "Spotify: ключ Soloist",
        "Приёмник Spotify Connect",
        Check::None,
        Apply::Restart,
    ));
    for s in &cfg.mcp.servers {
        if let Some(env) = s
            .token_env
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            v.push(k(
                env,
                &format!("MCP «{}»: токен", s.name),
                "Внешние инструменты (поиск, новости, карты)",
                Check::Mcp(s.url.clone()),
                Apply::McpRefresh,
            ));
        }
    }
    if cfg.home_assistant.enabled && !cfg.home_assistant.token_env.trim().is_empty() {
        v.push(k(
            cfg.home_assistant.token_env.trim(),
            "Home Assistant: токен",
            "Долгоживущий токен доступа",
            Check::Ha(cfg.home_assistant.url.clone()),
            Apply::Restart,
        ));
    }
    v.push(k(
        PASSWORD_ENV,
        "Пароль раздела «Ключи»",
        "Не короче 8 символов. После смены страница спросит новый.",
        Check::None,
        Apply::Now,
    ));
    // Одна переменная — одна строка (имена из конфига могут совпасть).
    let mut seen = std::collections::HashSet::new();
    v.retain(|x| seen.insert(x.env.clone()));
    v
}

// ---------- хранение ----------

/// Путь к env-файлу: `[control] env_file`, `DOTVOICE_ENV_FILE` или `.env`.
pub fn env_file(c: &ControlSection) -> PathBuf {
    if let Some(p) = &c.env_file {
        return p.clone();
    }
    if let Some(p) = std::env::var_os("DOTVOICE_ENV_FILE").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    PathBuf::from(".env")
}

fn prev_file(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".prev");
    PathBuf::from(s)
}

/// Значение только из безопасных символов: env-файл читается шеллом
/// (`set -a; . dotvoice.env`), так что кавычки, `$`, пробелы и переводы строк
/// запрещены — иначе ключ превратился бы в команду от root.
pub fn valid_value(v: &str) -> Result<()> {
    if v.is_empty() {
        bail!(crate::tr!("пустое значение", "empty value"));
    }
    if v.len() > 4096 {
        bail!(crate::tr!(
            "слишком длинное значение",
            "the value is too long"
        ));
    }
    if let Some(c) = v
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || "-_.~+/=:".contains(*c)))
    {
        let what = if c.is_whitespace() {
            crate::tr!("пробел или перевод строки", "a space or a line break")
        } else {
            crate::tr!("символ «{c}»", "the character \"{c}\"")
        };
        bail!(crate::tr!(
            "недопустимый {what}: в ключе бывают только латиница, цифры и - _ . ~ + / = :",
            "not allowed: {what}; a key has only Latin letters, digits and - _ . ~ + / = :"
        ));
    }
    Ok(())
}

/// Последнее значение `KEY=` из файла (закомментированные не считаются).
pub fn read_value(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    parse_value(&text, key)
}

fn parse_value(text: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    text.lines().rev().find_map(|line| {
        let rest = line.trim().strip_prefix(&prefix)?;
        let val = rest.trim().trim_matches('"').trim_matches('\'').trim();
        (!val.is_empty()).then(|| val.to_string())
    })
}

/// Заменить (или дописать) `KEY=value`; `None` — убрать строку.
/// Комментарий `# KEY=` заменяется на строку с ключом.
fn with_value(text: &str, key: &str, value: Option<&str>) -> String {
    let prefix = format!("{key}=");
    let commented = format!("# {key}=");
    let mut lines: Vec<String> = Vec::new();
    let mut done = false;
    for l in text.lines() {
        let t = l.trim();
        let live = t.starts_with(&prefix);
        if live || (value.is_some() && t.starts_with(&commented)) {
            if !done {
                if let Some(v) = value {
                    lines.push(format!("{key}={v}"));
                }
                done = true;
            } else if !live {
                lines.push(l.to_string());
            }
        } else {
            lines.push(l.to_string());
        }
    }
    if !done && let Some(v) = value {
        lines.push(format!("{key}={v}"));
    }
    let mut s = lines.join("\n");
    s.push('\n');
    s
}

/// Атомарная запись с правами 600.
pub fn write_600(path: &Path, body: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)
            .with_context(|| crate::tr!("папка {}", "folder {}", dir.display()))?;
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(format!(".tmp.{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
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

/// Сохранить ключ: прежнее значение (если было) уходит в `.prev`.
pub fn store(path: &Path, key: &str, value: &str) -> Result<()> {
    valid_value(value)?;
    let text = std::fs::read_to_string(path).unwrap_or_default();
    if let Some(old) = parse_value(&text, key)
        && old != value
    {
        let pf = prev_file(path);
        let ptext = std::fs::read_to_string(&pf).unwrap_or_default();
        write_600(&pf, &with_value(&ptext, key, Some(&old)))?;
    }
    write_600(path, &with_value(&text, key, Some(value)))
}

/// Откат: текущее и прежнее значения меняются местами (повторный откат
/// возвращает новое). Возвращает значение, ставшее текущим.
pub fn rollback(path: &Path, key: &str) -> Result<String> {
    let pf = prev_file(path);
    let ptext = std::fs::read_to_string(&pf).unwrap_or_default();
    let Some(old) = parse_value(&ptext, key) else {
        bail!(crate::tr!(
            "прежнего значения нет",
            "there is no previous value"
        ));
    };
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let cur = parse_value(&text, key);
    write_600(path, &with_value(&text, key, Some(&old)))?;
    write_600(&pf, &with_value(&ptext, key, cur.as_deref()))?;
    Ok(old)
}

fn has_prev(path: &Path, key: &str) -> bool {
    read_value(&prev_file(path), key).is_some()
}

/// Последние 4 символа — только у длинных ключей, чтобы не раскрыть короткий.
pub fn last4(v: &str) -> Option<String> {
    let n = v.chars().count();
    (n >= 12).then(|| v.chars().skip(n - 4).collect())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Когда ключ меняли со страницы: `<state_dir>/keys-changed.json`.
fn meta_path(rt: &Runtime) -> PathBuf {
    rt.cfg.assistant.state_dir.join("keys-changed.json")
}

fn meta_read(rt: &Runtime) -> BTreeMap<String, u64> {
    std::fs::read_to_string(meta_path(rt))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn meta_touch(rt: &Runtime, env: &str) {
    let mut m = meta_read(rt);
    m.insert(env.to_string(), now_unix());
    if let Ok(s) = serde_json::to_string_pretty(&m)
        && let Err(e) = write_600(&meta_path(rt), &s)
    {
        tracing::warn!(
            "{}",
            crate::tr!(
                "ключи: время замены не сохранено: {e:#}",
                "keys: the replacement time was not saved: {e:#}"
            )
        );
    }
}

/// Пароль раздела: из окружения/env-файла; если нет — сгенерировать и
/// сохранить (600). Вызывается при старте сервера управления.
pub fn ensure_password(c: &ControlSection) -> Result<()> {
    if current_password(c).is_some() {
        return Ok(());
    }
    let hex = format!("{:x}", uuid::Uuid::new_v4().as_simple());
    let pw = format!("{}-{}-{}", &hex[0..4], &hex[4..8], &hex[8..12]);
    let path = env_file(c);
    store(&path, PASSWORD_ENV, &pw)?;
    set_secret_override(PASSWORD_ENV, &pw);
    tracing::info!(
        file = %path.display(),
        env = PASSWORD_ENV,
        "{}", crate::tr!("ключи: сгенерирован пароль раздела и сохранён с правами 600", "keys: generated the section password and saved it with mode 600"));
    Ok(())
}

fn current_password(c: &ControlSection) -> Option<String> {
    secret_opt(PASSWORD_ENV)
        .or_else(|| read_value(&env_file(c), PASSWORD_ENV))
        .filter(|p| p.len() >= 8)
}

// ---------- проверка у провайдеров ----------

/// Адреса провайдеров (в тестах — поддельный сервер).
#[derive(Debug, Clone)]
pub struct Bases {
    pub openai: String,
    pub gemini: String,
    pub elevenlabs: String,
    pub openrouter: String,
    pub anthropic: String,
    pub spotify_accounts: String,
}

impl Bases {
    pub fn real() -> Self {
        Bases {
            openai: "https://api.openai.com".into(),
            gemini: "https://generativelanguage.googleapis.com".into(),
            elevenlabs: "https://api.elevenlabs.io".into(),
            openrouter: "https://openrouter.ai".into(),
            anthropic: "https://api.anthropic.com".into(),
            spotify_accounts: "https://accounts.spotify.com".into(),
        }
    }

    pub fn all(base: &str) -> Self {
        Bases {
            openai: base.into(),
            gemini: base.into(),
            elevenlabs: base.into(),
            openrouter: base.into(),
            anthropic: base.into(),
            spotify_accounts: base.into(),
        }
    }
}

/// Итог проверки. Текст ответа провайдера сюда не попадает: в нём бывает
/// часть ключа («Incorrect API key provided: sk-…»).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct CheckResult {
    pub ok: bool,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota: Option<Value>,
}

fn res(ok: bool, message: impl Into<String>) -> CheckResult {
    CheckResult {
        ok,
        message: message.into(),
        quota: None,
    }
}

fn status_text(code: u16, err_code: Option<&str>) -> String {
    match (code, err_code) {
        (429, Some("insufficient_quota")) => crate::tr!(
            "ключ принят, но на счёте нет денег (HTTP 429)",
            "the key is accepted, but the account has no money (HTTP 429)"
        ),
        (401, _) | (403, _) => crate::tr!(
            "ключ не принят (HTTP {code})",
            "the key is not accepted (HTTP {code})"
        ),
        (429, _) => crate::tr!(
            "слишком много запросов или кончилась квота (HTTP 429)",
            "too many requests or the quota ran out (HTTP 429)"
        ),
        (400, Some(c)) if c.contains("API_KEY") || c.contains("INVALID_ARGUMENT") => {
            crate::tr!(
                "ключ не принят (HTTP 400, {c})",
                "the key is not accepted (HTTP 400, {c})"
            )
        }
        (c, Some(e)) => crate::tr!(
            "ошибка провайдера HTTP {c} ({e})",
            "provider error HTTP {c} ({e})"
        ),
        (c, None) => crate::tr!("ошибка провайдера HTTP {c}", "provider error HTTP {c}"),
    }
}

/// Короткий код ошибки из JSON ответа (без текста сообщения).
fn err_code(v: &Value) -> Option<String> {
    let e = &v["error"];
    let pick = |x: &Value| {
        x.as_str()
            .filter(|s| s.len() <= 60 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
            .map(str::to_string)
    };
    pick(&e["code"])
        .or_else(|| pick(&e["type"]))
        .or_else(|| pick(&e["status"]))
        .or_else(|| {
            e["details"]
                .as_array()
                .and_then(|d| d.iter().find_map(|x| pick(&x["reason"])))
        })
        .or_else(|| pick(&v["detail"]["status"]))
        .or_else(|| pick(&v["error"]))
}

async fn send(rb: reqwest::RequestBuilder) -> Result<(u16, Value)> {
    let r = rb
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| {
            anyhow::anyhow!(crate::tr!(
                "нет связи с провайдером: {}",
                "cannot reach the provider: {}",
                net_reason(&e)
            ))
        })?;
    let code = r.status().as_u16();
    let v = r.json::<Value>().await.unwrap_or(Value::Null);
    Ok((code, v))
}

/// Причина сетевой ошибки без URL (в URL Gemini мог бы оказаться ключ).
fn net_reason(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        crate::tr!("таймаут", "timeout")
    } else if e.is_connect() {
        crate::tr!("не удалось подключиться", "could not connect")
    } else {
        crate::tr!("ошибка запроса", "request error")
    }
}

fn simple(code: u16, v: &Value, ok_msg: &str) -> CheckResult {
    if (200..300).contains(&code) {
        res(true, ok_msg)
    } else {
        res(false, status_text(code, err_code(v).as_deref()))
    }
}

fn no_quota() -> String {
    crate::tr!(
        "ключ принят; остаток через API этого провайдера не виден",
        "the key is accepted; this provider's API does not show the balance"
    )
}

/// Проверить значение ключа `env` (для Spotify остальные части берутся из
/// сохранённых). Ничего не тратит: только списки моделей и данные аккаунта.
pub async fn check(
    info: &KeyInfo,
    value: &str,
    bases: &Bases,
    http: &reqwest::Client,
) -> CheckResult {
    match run_check(info, value, bases, http).await {
        Ok(r) => r,
        Err(e) => res(false, format!("{e:#}")),
    }
}

async fn run_check(
    info: &KeyInfo,
    key: &str,
    b: &Bases,
    http: &reqwest::Client,
) -> Result<CheckResult> {
    Ok(match &info.check {
        Check::None => res(
            true,
            crate::tr!(
                "бесплатной проверки у этого ключа нет; значение сохранено как есть",
                "this key has no free check; the value is saved as is"
            ),
        ),
        Check::OpenAi => {
            let (c, v) = send(http.get(format!("{}/v1/models", b.openai)).bearer_auth(key)).await?;
            simple(c, &v, &no_quota())
        }
        Check::Anthropic => {
            let (c, v) = send(
                http.get(format!("{}/v1/models?limit=1", b.anthropic))
                    .header("x-api-key", key)
                    .header("anthropic-version", "2023-06-01"),
            )
            .await?;
            simple(c, &v, &no_quota())
        }
        Check::Gemini => {
            let (c, v) = send(
                http.get(format!("{}/v1beta/models?pageSize=1", b.gemini))
                    .header("x-goog-api-key", key),
            )
            .await?;
            simple(c, &v, &no_quota())
        }
        Check::OpenRouter => {
            let (c, v) = send(
                http.get(format!("{}/api/v1/key", b.openrouter))
                    .bearer_auth(key),
            )
            .await?;
            if !(200..300).contains(&c) {
                return Ok(res(false, status_text(c, err_code(&v).as_deref())));
            }
            let d = &v["data"];
            let usage = d["usage"].as_f64();
            let limit = d["limit"].as_f64();
            let remaining = d["limit_remaining"].as_f64();
            // Без лимита у ключа остаток — это баланс аккаунта (/credits).
            let mut q =
                json!({"unit": "usd", "used": usage, "limit": limit, "remaining": remaining});
            if remaining.is_none()
                && let Ok((200, cr)) = send(
                    http.get(format!("{}/api/v1/credits", b.openrouter))
                        .bearer_auth(key),
                )
                .await
            {
                let total = cr["data"]["total_credits"].as_f64();
                let used = cr["data"]["total_usage"].as_f64();
                if let (Some(t), Some(u)) = (total, used) {
                    q = json!({"unit": "usd", "used": u, "limit": t, "remaining": t - u});
                }
            }
            CheckResult {
                ok: true,
                message: crate::tr!("ключ принят", "the key is accepted"),
                quota: Some(q),
            }
        }
        Check::ElevenLabs => {
            let (c, v) = send(
                http.get(format!("{}/v1/user/subscription", b.elevenlabs))
                    .header("xi-api-key", key),
            )
            .await?;
            if (200..300).contains(&c) {
                let used = v["character_count"].as_f64();
                let limit = v["character_limit"].as_f64();
                CheckResult {
                    ok: true,
                    message: crate::tr!("ключ принят", "the key is accepted"),
                    quota: Some(json!({
                        "unit": "chars",
                        "used": used,
                        "limit": limit,
                        "remaining": used.zip(limit).map(|(u, l)| (l - u).max(0.0)),
                        "reset": v["next_character_count_reset_unix"].as_i64(),
                        "tier": v["tier"].as_str().filter(|t| t.len() <= 40),
                    })),
                }
            } else if c == 401 && err_code(&v).as_deref() == Some("missing_permissions") {
                // Ключ без права user_read: проверим его на бесплатном списке моделей.
                let (c2, v2) = send(
                    http.get(format!("{}/v1/models", b.elevenlabs))
                        .header("xi-api-key", key),
                )
                .await?;
                simple(
                    c2,
                    &v2,
                    &crate::tr!(
                        "ключ принят; остаток не виден: у ключа нет права user_read",
                        "the key is accepted; the balance is not visible: the key lacks the user_read permission"
                    ),
                )
            } else {
                res(false, status_text(c, err_code(&v).as_deref()))
            }
        }
        Check::Spotify => {
            let part = |env: &str| {
                if env == info.env {
                    Some(key.to_string())
                } else {
                    secret_opt(env)
                }
            };
            let names = spotify_envs();
            let (Some(id), Some(sec), Some(rt)) = (part(&names.0), part(&names.1), part(&names.2))
            else {
                return Ok(res(
                    false,
                    crate::tr!(
                        "для проверки нужны все три: Client ID, Client Secret и Refresh token",
                        "the check needs all three: Client ID, Client Secret and Refresh token"
                    ),
                ));
            };
            let (c, v) = send(
                http.post(format!("{}/api/token", b.spotify_accounts))
                    .basic_auth(id, Some(sec))
                    .form(&[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", rt.as_str()),
                    ]),
            )
            .await?;
            if (200..300).contains(&c) && v["access_token"].is_string() {
                res(
                    true,
                    crate::tr!(
                        "Spotify выдал токен доступа",
                        "Spotify issued an access token"
                    ),
                )
            } else {
                match v["error"].as_str() {
                    Some("invalid_client") => res(
                        false,
                        crate::tr!(
                            "Client ID или Client Secret не приняты",
                            "Client ID or Client Secret is not accepted"
                        ),
                    ),
                    Some("invalid_grant") => res(
                        false,
                        crate::tr!(
                            "Refresh token не принят",
                            "the Refresh token is not accepted"
                        ),
                    ),
                    _ => res(false, status_text(c, err_code(&v).as_deref())),
                }
            }
        }
        Check::Mcp(url) => {
            let body = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-03-26", "capabilities": {},
                "clientInfo": {"name": "dotvoice-keycheck", "version": "1"}}});
            let r = http
                .post(url)
                .bearer_auth(key)
                .header(header::ACCEPT, "application/json, text/event-stream")
                .json(&body)
                .timeout(Duration::from_secs(12))
                .send()
                .await
                .map_err(|e| {
                    anyhow::anyhow!(crate::tr!(
                        "нет связи с сервером MCP: {}",
                        "cannot reach the MCP server: {}",
                        net_reason(&e)
                    ))
                })?;
            let c = r.status().as_u16();
            if (200..300).contains(&c) {
                res(
                    true,
                    crate::tr!(
                        "сервер MCP принял токен",
                        "the MCP server accepted the token"
                    ),
                )
            } else {
                res(false, status_text(c, None))
            }
        }
        Check::Ha(url) => {
            let (c, v) = send(
                http.get(format!("{}/api/", url.trim_end_matches('/')))
                    .bearer_auth(key),
            )
            .await?;
            simple(
                c,
                &v,
                &crate::tr!(
                    "Home Assistant принял токен",
                    "Home Assistant accepted the token"
                ),
            )
        }
    })
}

static SPOTIFY_ENVS: std::sync::OnceLock<(String, String, String)> = std::sync::OnceLock::new();

fn spotify_envs() -> (String, String, String) {
    SPOTIFY_ENVS.get().cloned().unwrap_or_else(|| {
        (
            "SPOTIFY_CLIENT_ID".into(),
            "SPOTIFY_CLIENT_SECRET".into(),
            "SPOTIFY_REFRESH_TOKEN".into(),
        )
    })
}

// ---------- HTTP ----------

#[derive(Clone)]
struct KCtx {
    rt: Arc<Runtime>,
    bases: Arc<Bases>,
    http: reqwest::Client,
    lock: Arc<Mutex<Fails>>,
}

#[derive(Default)]
struct Fails {
    count: u32,
    until: Option<Instant>,
}

/// Маршруты `/api/keys*`. Токен управления проверяет внешний слой
/// (control::router); здесь — Host, Origin и пароль раздела.
pub fn router(rt: Arc<Runtime>, bases: Bases) -> Router {
    let sp = &rt.cfg.spotify;
    let _ = SPOTIFY_ENVS.set((
        sp.client_id_env.clone(),
        sp.client_secret_env.clone(),
        sp.refresh_token_env.clone(),
    ));
    let ctx = KCtx {
        rt,
        bases: Arc::new(bases),
        http: reqwest::Client::new(),
        lock: Arc::default(),
    };
    Router::new()
        .route("/api/keys", get(list).post(save))
        .route("/api/keys/check", post(check_h))
        .route("/api/keys/rollback", post(rollback_h))
        .route_layer(middleware::from_fn_with_state(ctx.clone(), keys_guard))
        .with_state(ctx)
}

fn err(code: StatusCode, msg: &str, kind: &str) -> Response {
    (code, Json(json!({"error": msg, "code": kind}))).into_response()
}

/// Host — IP-адрес, localhost или имя в локальной зоне: страница злоумышленника,
/// перепривязавшая своё имя на адрес колонки (DNS rebinding), сюда не попадёт.
pub fn local_host(host: &str) -> bool {
    let h = host.trim();
    let name = if let Some(rest) = h.strip_prefix('[') {
        return rest
            .split(']')
            .next()
            .is_some_and(|ip| ip.parse::<std::net::Ipv6Addr>().is_ok());
    } else {
        h.rsplit_once(':')
            .filter(|(_, p)| p.chars().all(|c| c.is_ascii_digit()))
            .map(|(n, _)| n)
            .unwrap_or(h)
    }
    .to_ascii_lowercase();
    if name.parse::<std::net::IpAddr>().is_ok() || name == "localhost" {
        return true;
    }
    !name.is_empty()
        && (!name.contains('.')
            || [
                ".local",
                ".lan",
                ".home",
                ".internal",
                ".localhost",
                ".home.arpa",
            ]
            .iter()
            .any(|z| name.ends_with(z)))
}

/// Origin (если браузер его прислал) совпадает с Host: запрос со своей страницы.
pub fn same_origin(h: &HeaderMap) -> bool {
    if h.get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s == "cross-site")
    {
        return false;
    }
    let Some(origin) = h.get(header::ORIGIN) else {
        return true;
    };
    let host = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    origin
        .to_str()
        .ok()
        .and_then(|o| o.split_once("://").map(|(_, rest)| rest))
        .is_some_and(|o| !host.is_empty() && o.eq_ignore_ascii_case(host))
}

async fn keys_guard(State(ctx): State<KCtx>, req: Request, next: Next) -> Response {
    let h = req.headers();
    let host = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !local_host(host) {
        return err(
            StatusCode::FORBIDDEN,
            &crate::tr!(
                "адрес страницы не из локальной сети",
                "the page address is not on the local network"
            ),
            "host",
        );
    }
    if !same_origin(h) {
        return err(
            StatusCode::FORBIDDEN,
            &crate::tr!(
                "запрос не со страницы колонки",
                "the request is not from the speaker page"
            ),
            "origin",
        );
    }
    {
        let f = ctx.lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(u) = f.until
            && Instant::now() < u
        {
            let s = u.saturating_duration_since(Instant::now()).as_secs() + 1;
            return err(
                StatusCode::TOO_MANY_REQUESTS,
                &crate::tr!(
                    "много неверных паролей, подождите {s} с",
                    "too many wrong passwords, wait {s} s"
                ),
                "locked",
            );
        }
    }
    let Some(pw) = current_password(&ctx.rt.cfg.control) else {
        return err(
            StatusCode::FORBIDDEN,
            &crate::tr!(
                "пароль раздела не задан: перезапустите dotvoice, он создастся",
                "the section password is not set: restart dotvoice and it will be created"
            ),
            "nopassword",
        );
    };
    let given = h
        .get("x-keys-password")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("");
    if given.is_empty() {
        return err(
            StatusCode::FORBIDDEN,
            &crate::tr!(
                "нужен пароль раздела «Ключи»",
                "the Keys section password is needed"
            ),
            "password",
        );
    }
    if !crate::control::token_eq(given, &pw) {
        let mut f = ctx.lock.lock().unwrap_or_else(|e| e.into_inner());
        f.count += 1;
        if f.count >= MAX_FAILS {
            f.count = 0;
            f.until = Some(Instant::now() + LOCK);
            tracing::warn!(
                "{}",
                crate::tr!(
                    "ключи: {MAX_FAILS} неверных паролей подряд, вход закрыт на минуту",
                    "keys: {MAX_FAILS} wrong passwords in a row, locked for a minute"
                )
            );
        }
        return err(
            StatusCode::FORBIDDEN,
            &crate::tr!("неверный пароль", "wrong password"),
            "password",
        );
    }
    {
        let mut f = ctx.lock.lock().unwrap_or_else(|e| e.into_inner());
        f.count = 0;
        f.until = None;
    }
    next.run(req).await
}

fn entry(path: &Path, meta: &BTreeMap<String, u64>, k: &KeyInfo) -> Value {
    let cur = secret_opt(&k.env).or_else(|| read_value(path, &k.env));
    json!({
        "env": k.env,
        "title": k.title,
        "hint": k.hint,
        "set": cur.is_some(),
        "last4": cur.as_deref().and_then(last4),
        "changed": meta.get(&k.env),
        "check": k.check != Check::None,
        "apply": k.apply.as_str(),
        "prev": has_prev(path, &k.env),
    })
}

async fn list(State(ctx): State<KCtx>) -> Json<Value> {
    let rt = &ctx.rt;
    let path = env_file(&rt.cfg.control);
    let meta = meta_read(rt);
    let keys: Vec<Value> = catalog(&rt.cfg)
        .iter()
        .map(|k| entry(&path, &meta, k))
        .collect();
    Json(json!({"keys": keys, "file": path.display().to_string()}))
}

fn find(rt: &Runtime, env: &str) -> Option<KeyInfo> {
    catalog(&rt.cfg).into_iter().find(|k| k.env == env)
}

#[derive(serde::Deserialize)]
struct SaveReq {
    env: String,
    #[serde(default)]
    value: Option<String>,
}

async fn after_change(ctx: &KCtx, k: &KeyInfo, value: &str) -> Value {
    set_secret_override(&k.env, value);
    meta_touch(&ctx.rt, &k.env);
    if k.apply == Apply::McpRefresh {
        let rt = Arc::clone(&ctx.rt);
        tokio::spawn(async move { rt.mcp.refresh_all().await });
    }
    // В лог — только имя переменной.
    tracing::info!(env = %k.env, "{}", crate::tr!("ключи: значение заменено со страницы", "keys: a value was replaced from the page"));
    let path = env_file(&ctx.rt.cfg.control);
    let meta = meta_read(&ctx.rt);
    json!({"key": entry(&path, &meta, k), "restart": k.apply == Apply::Restart})
}

async fn save(State(ctx): State<KCtx>, Json(req): Json<SaveReq>) -> Response {
    let Some(k) = find(&ctx.rt, &req.env) else {
        return err(
            StatusCode::BAD_REQUEST,
            &crate::tr!(
                "такой ключ со страницы не меняется",
                "this key cannot be changed from the page"
            ),
            "env",
        );
    };
    let value = req.value.unwrap_or_default().trim().to_string();
    if let Err(e) = valid_value(&value) {
        return err(StatusCode::BAD_REQUEST, &format!("{e:#}"), "value");
    }
    if k.env == PASSWORD_ENV && value.len() < 8 {
        return err(
            StatusCode::BAD_REQUEST,
            &crate::tr!(
                "пароль не короче 8 символов",
                "the password must be at least 8 characters"
            ),
            "value",
        );
    }
    let path = env_file(&ctx.rt.cfg.control);
    let p2 = path.clone();
    let (env, v2) = (k.env.clone(), value.clone());
    let r = tokio::task::spawn_blocking(move || store(&p2, &env, &v2)).await;
    match r {
        Ok(Ok(())) => Json(after_change(&ctx, &k, &value).await).into_response(),
        Ok(Err(e)) => err(StatusCode::INTERNAL_SERVER_ERROR, &format!("{e:#}"), "io"),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &crate::tr!("сбой записи", "write failure"),
            "io",
        ),
    }
}

async fn rollback_h(State(ctx): State<KCtx>, Json(req): Json<SaveReq>) -> Response {
    let Some(k) = find(&ctx.rt, &req.env) else {
        return err(
            StatusCode::BAD_REQUEST,
            &crate::tr!(
                "такой ключ со страницы не меняется",
                "this key cannot be changed from the page"
            ),
            "env",
        );
    };
    let path = env_file(&ctx.rt.cfg.control);
    let env = k.env.clone();
    match tokio::task::spawn_blocking(move || rollback(&path, &env)).await {
        Ok(Ok(v)) => Json(after_change(&ctx, &k, &v).await).into_response(),
        Ok(Err(e)) => err(StatusCode::BAD_REQUEST, &format!("{e:#}"), "noprev"),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &crate::tr!("сбой записи", "write failure"),
            "io",
        ),
    }
}

async fn check_h(State(ctx): State<KCtx>, Json(req): Json<SaveReq>) -> Response {
    let Some(k) = find(&ctx.rt, &req.env) else {
        return err(
            StatusCode::BAD_REQUEST,
            &crate::tr!(
                "такой ключ со страницы не меняется",
                "this key cannot be changed from the page"
            ),
            "env",
        );
    };
    let value = match req
        .value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    {
        Some(v) => {
            if let Err(e) = valid_value(&v) {
                return err(StatusCode::BAD_REQUEST, &format!("{e:#}"), "value");
            }
            v
        }
        None => match secret_opt(&k.env)
            .or_else(|| read_value(&env_file(&ctx.rt.cfg.control), &k.env))
        {
            Some(v) => v,
            None => {
                return Json(json!(res(
                    false,
                    crate::tr!("ключ не задан", "the key is not set")
                )))
                .into_response();
            }
        },
    };
    let r = check(&k, &value, &ctx.bases, &ctx.http).await;
    tracing::info!(env = %k.env, ok = r.ok, "{}", crate::tr!("ключи: проверка", "keys: check"));
    Json(json!(r)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_safe_for_shell() {
        assert!(valid_value("sk-proj-AbC_123.x~y+z/w=:").is_ok());
        for bad in [
            "",
            "a b",
            "a\nB=1",
            "$(reboot)",
            "a`b`",
            "a\"b",
            "a'b",
            "a;b",
            "a\\b",
        ] {
            assert!(valid_value(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn with_value_replaces_comment_and_duplicates() {
        let t = "# head\n# OPENAI_API_KEY=old\nX=1\n";
        assert_eq!(
            with_value(t, "OPENAI_API_KEY", Some("new")),
            "# head\nOPENAI_API_KEY=new\nX=1\n"
        );
        let t = "A=1\nK=a\nB=2\nK=b\n";
        assert_eq!(with_value(t, "K", Some("c")), "A=1\nK=c\nB=2\n");
        assert_eq!(with_value(t, "K", None), "A=1\nB=2\n");
        assert_eq!(with_value("A=1", "K", Some("v")), "A=1\nK=v\n");
        // Ключ с общим префиксом не задевается.
        assert_eq!(
            with_value("KEY_2=x\n", "KEY", Some("y")),
            "KEY_2=x\nKEY=y\n"
        );
    }

    #[test]
    fn last4_only_for_long_keys() {
        assert_eq!(last4("sk-0123456789abcd").as_deref(), Some("abcd"));
        assert_eq!(last4("short123456"), None);
    }

    #[test]
    fn hosts() {
        for ok in [
            "192.168.1.149:7701",
            "127.0.0.1",
            "[::1]:7701",
            "localhost:7701",
            "echo.local",
            "echo:7701",
            "dot.home.arpa",
        ] {
            assert!(local_host(ok), "{ok}");
        }
        for bad in ["evil.com", "evil.com:7701", "192.168.1.149.nip.io", ""] {
            assert!(!local_host(bad), "{bad}");
        }
    }

    #[test]
    fn origin() {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, "192.168.1.149:7701".parse().unwrap());
        assert!(same_origin(&h));
        h.insert(header::ORIGIN, "http://192.168.1.149:7701".parse().unwrap());
        assert!(same_origin(&h));
        h.insert(header::ORIGIN, "http://evil.com".parse().unwrap());
        assert!(!same_origin(&h));
        h.insert(header::ORIGIN, "null".parse().unwrap());
        assert!(!same_origin(&h));
        let mut h2 = HeaderMap::new();
        h2.insert(header::HOST, "a:1".parse().unwrap());
        h2.insert("sec-fetch-site", "cross-site".parse().unwrap());
        assert!(!same_origin(&h2));
    }

    #[test]
    fn err_code_never_carries_message() {
        let v = json!({"error": {"message": "Incorrect API key provided: sk-abc...wxyz", "code": "invalid_api_key"}});
        assert_eq!(err_code(&v).as_deref(), Some("invalid_api_key"));
        let v = json!({"error": "Incorrect key sk-abc"});
        assert_eq!(err_code(&v), None);
    }
}
