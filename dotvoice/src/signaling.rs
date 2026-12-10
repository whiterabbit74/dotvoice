//! Сигналинг голоса ChatGPT веб-версии: SDP offer -> SDP answer.
//!
//! Повторяет то, что делают открытые клиенты (ссылки на строки — в PROTOCOLS.md):
//! - Alisa 0.3.11 web_auth.hpp:152-165: multipart {sdp, session} на
//!   https://chatgpt.com/realtime/wm?dcid=0, повтор один раз через 1 с при 403,
//!   ответ 200/201 и тело начинается с "v=0".
//! - codex-voice src/realtime/client.rs:240-340: необязательная предпроверка
//!   POST /realtime/status (-> chatreq_token) и для wingman модель из
//!   GET /backend-api/models (default_model_slug -> backend_model).

use crate::auth::{Auth, AuthKind, CHATGPT};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceMode {
    /// /realtime/wm — то, что сейчас в веб-интерфейсе (Alisa, codex-voice).
    Wingman,
    /// /realtime/vps — Standard (codex-voice).
    Standard,
    /// /realtime/vp — Advanced (codex-voice).
    Advanced,
}

impl VoiceMode {
    fn path(self) -> &'static str {
        match self {
            VoiceMode::Wingman => "/realtime/wm",
            VoiceMode::Standard => "/realtime/vps",
            VoiceMode::Advanced => "/realtime/vp",
        }
    }
    fn wire(self) -> &'static str {
        match self {
            VoiceMode::Wingman => "wingman",
            VoiceMode::Standard => "standard",
            VoiceMode::Advanced => "advanced",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SessionOptions {
    pub mode: VoiceMode,
    pub voice: String,
    pub language: String,
    pub timezone: String,
    /// Как JS getTimezoneOffset(): минуты ДО UTC. Лос-Анджелес зимой = 480.
    pub timezone_offset_min: i32,
    pub precheck: bool,
    pub resolve_model: bool,
    pub history_and_training_disabled: bool,
    /// Адрес сервера. Всегда https://chatgpt.com; другой — только для тестов
    /// с поддельным сервером (tests/loopback.rs). Токен уходит на этот адрес.
    pub upstream: String,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            mode: VoiceMode::Wingman,
            voice: "cove".into(),
            language: "ru-RU".into(),
            timezone: "America/Los_Angeles".into(),
            timezone_offset_min: 480,
            precheck: false,
            resolve_model: false,
            history_and_training_disabled: false,
            upstream: CHATGPT.into(),
        }
    }
}

pub struct Answer {
    pub sdp: String,
    pub voice_session_id: String,
}

/// JSON поля `session` (форма как у Alisa voice_call.hpp:378-385).
pub fn session_json(
    o: &SessionOptions,
    sid: &str,
    chatreq: Option<&str>,
    backend_model: Option<&str>,
) -> Value {
    let mut s = json!({
        "backend_reasoning_effort": "instant",
        "language_code": o.language,
        "requested_default_model": "",
        "voice": o.voice,
        "voice_session_id": sid,
        "voice_status_request_id": sid,
        "timezone_offset_min": o.timezone_offset_min,
        "timezone": o.timezone,
        "voice_mode": o.mode.wire(),
        "model_slug": "",
        "model_slug_advanced": "",
        "client_tools": [],
        "history_and_training_disabled": o.history_and_training_disabled,
        "conversation_mode": {"kind": "primary_assistant"},
        "enable_message_streaming": true
    });
    if let Some(t) = chatreq {
        s["chatreq_token"] = json!(t);
    }
    if let Some(m) = backend_model {
        s["backend_model"] = json!(m);
        s["chat_mode"] = json!("chat");
    }
    s
}

pub fn new_session_id() -> String {
    uuid::Uuid::new_v4().to_string().to_uppercase()
}

fn headers(req: reqwest::RequestBuilder, auth: &Auth, lang: &str) -> reqwest::RequestBuilder {
    let mut r = req
        .header("Origin", CHATGPT)
        .header("Referer", format!("{CHATGPT}/"))
        .header("OAI-Language", lang)
        .header("Accept", "*/*")
        .header("User-Agent", &auth.user_agent)
        .bearer_auth(&auth.access_token);
    if let Some(c) = auth.cookie_header() {
        r = r.header("Cookie", c);
    }
    if auth.kind == AuthKind::Codex {
        r = r.header("originator", "Codex Desktop");
        if let Some(a) = &auth.account_id {
            r = r.header("ChatGPT-Account-Id", a);
        }
    }
    r
}

fn reject_kind(resp: &reqwest::Response) -> &'static str {
    if resp.headers().contains_key("cf-mitigated") {
        return "cloudflare_challenge";
    }
    match resp.status().as_u16() {
        401 => "unauthorized",
        403 => "forbidden",
        429 => "rate_limited",
        _ => "rejected",
    }
}

pub async fn exchange(
    http: &reqwest::Client,
    auth: &Auth,
    o: &SessionOptions,
    offer_sdp: &str,
) -> Result<Answer> {
    let sid = new_session_id();
    let mut chatreq = None;
    if o.precheck {
        let r = headers(
            http.post(format!("{}/realtime/status", o.upstream)),
            auth,
            &o.language,
        )
        .json(&json!({}))
        .send()
        .await
        .context("POST /realtime/status")?;
        if !r.status().is_success() {
            bail!("realtime/status: {} (HTTP {})", reject_kind(&r), r.status());
        }
        let v: Value = r.json().await.context(crate::trs!(
            "realtime/status: не JSON",
            "realtime/status: not JSON"
        ))?;
        chatreq = v
            .pointer("/chatreq/token")
            .or_else(|| v.get("chatreq_token"))
            .and_then(|t| t.as_str())
            .filter(|t| !t.is_empty())
            .map(str::to_string);
    }
    let mut backend_model = None;
    if o.resolve_model && o.mode == VoiceMode::Wingman {
        let r = headers(
            http.get(format!(
                "{}/backend-api/models?history_and_training_disabled={}",
                o.upstream, o.history_and_training_disabled
            )),
            auth,
            &o.language,
        )
        .send()
        .await
        .context("GET /backend-api/models")?;
        let v: Value = r
            .json()
            .await
            .context(crate::trs!("models: не JSON", "models: not JSON"))?;
        backend_model = v
            .get("default_model_slug")
            .and_then(|m| m.as_str())
            .filter(|m| !m.is_empty() && m.len() <= 128)
            .map(str::to_string);
    }
    let session = session_json(o, &sid, chatreq.as_deref(), backend_model.as_deref());
    let url = format!("{}{}?dcid=0", o.upstream, o.mode.path());
    let mut last_err = anyhow!(crate::tr!("сигналинг не выполнен", "signaling failed"));
    for attempt in 0..2 {
        if attempt == 1 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let form = reqwest::multipart::Form::new()
            .text("sdp", offer_sdp.to_string())
            .text("session", session.to_string());
        let r = headers(http.post(&url), auth, &o.language)
            .multipart(form)
            .send()
            .await
            .context("POST realtime")?;
        let status = r.status().as_u16();
        let kind = reject_kind(&r);
        let body = r.text().await.unwrap_or_default();
        if (status == 200 || status == 201) && body.starts_with("v=0") {
            return Ok(Answer {
                sdp: body,
                voice_session_id: sid,
            });
        }
        last_err = anyhow!("voice_signaling_{kind}_{status}");
        if status != 403 {
            break;
        }
    }
    Err(last_err)
}

// ---------- ChatGPT Dot (agent-bridge, patches/alisa-voice-0.3.7-dot.patch) ----------
//
// 1. POST {upstream}/backend-api/tbo/{dot}/voice/calls, JSON
//    {"instant_connect": true, "sdp": offer}; ответ 200/201, тело = SDP answer,
//    заголовок Location = адрес звонка.
// 2. После открытия DataChannel: POST {call}/attach с пустым телом, ждать 200.
//    Если сделать attach раньше — 502 (agent-bridge docs/04).
// 3. В конце: POST {call}/stop с пустым телом.
// Доп. заголовки: Chatgpt-Account-Id (часть dot_id до '~'),
// Originator: Codex Browser, X-Openai-Web-Frontend: codex_webview.
// Текстовую «пробу» по DataChannel в режиме Dot не слать: звонок закрывается.

pub struct DotAnswer {
    pub sdp: String,
    pub call_url: String,
}

fn dot_headers(
    req: reqwest::RequestBuilder,
    auth: &Auth,
    lang: &str,
    dot_id: &str,
) -> reqwest::RequestBuilder {
    let account = dot_id.split('~').next().unwrap_or_default();
    headers(req, auth, lang)
        .header("Chatgpt-Account-Id", account)
        .header("Originator", "Codex Browser")
        .header("X-Openai-Web-Frontend", "codex_webview")
}

/// Адрес звонка из Location. Пустая строка = адрес не принят.
pub fn dot_call_url(upstream: &str, dot_id: &str, location: &str) -> Option<String> {
    let root = format!("{upstream}/backend-api/tbo/{dot_id}/voice/calls/");
    let url = if let Some(id) = location.strip_prefix("/v1/realtime/calls/") {
        format!("{root}{id}")
    } else if location.starts_with('/') {
        format!("{upstream}{location}")
    } else {
        location.to_string()
    };
    let tail = url.strip_prefix(&root)?;
    if tail.is_empty()
        || !tail
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return None;
    }
    Some(url)
}

pub async fn exchange_dot(
    http: &reqwest::Client,
    auth: &Auth,
    o: &SessionOptions,
    dot_id: &str,
    offer_sdp: &str,
) -> Result<DotAnswer> {
    let url = format!("{}/backend-api/tbo/{dot_id}/voice/calls", o.upstream);
    let r = dot_headers(http.post(&url), auth, &o.language, dot_id)
        .json(&json!({"instant_connect": true, "sdp": offer_sdp}))
        .send()
        .await
        .context("POST dot voice/calls")?;
    let status = r.status().as_u16();
    let kind = reject_kind(&r);
    let location = r
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().to_string())
        .unwrap_or_default();
    let body = r.text().await.unwrap_or_default();
    if !(status == 200 || status == 201) || !body.starts_with("v=0") {
        bail!("voice_signaling_{kind}_{status}");
    }
    let call_url = dot_call_url(&o.upstream, dot_id, &location)
        .ok_or_else(|| anyhow!("dot_call_location_invalid"))?;
    Ok(DotAnswer {
        sdp: body,
        call_url,
    })
}

/// POST {call}/attach или {call}/stop с пустым телом. Возвращает HTTP-код.
pub async fn dot_post(
    http: &reqwest::Client,
    auth: &Auth,
    o: &SessionOptions,
    dot_id: &str,
    call_url: &str,
    action: &str,
) -> Result<u16> {
    let r = dot_headers(
        http.post(format!("{call_url}/{action}")),
        auth,
        &o.language,
        dot_id,
    )
    .header("Content-Length", "0")
    .send()
    .await
    .with_context(|| format!("POST dot {action}"))?;
    Ok(r.status().as_u16())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_has_required_fields() {
        let o = SessionOptions::default();
        let s = session_json(&o, "ABC", Some("tok"), None);
        assert_eq!(s["voice_mode"], "wingman");
        assert_eq!(s["voice_session_id"], "ABC");
        assert_eq!(s["chatreq_token"], "tok");
        assert_eq!(s["conversation_mode"]["kind"], "primary_assistant");
        assert!(s.get("backend_model").is_none());
    }

    #[test]
    fn session_id_is_upper() {
        let id = new_session_id();
        assert_eq!(id, id.to_uppercase());
    }

    #[test]
    fn dot_location_rules() {
        let up = "https://chatgpt.com";
        let dot = "acc~g-1";
        assert_eq!(
            dot_call_url(up, dot, "/v1/realtime/calls/rtc_abc").as_deref(),
            Some("https://chatgpt.com/backend-api/tbo/acc~g-1/voice/calls/rtc_abc")
        );
        assert_eq!(
            dot_call_url(up, dot, "/backend-api/tbo/acc~g-1/voice/calls/rtc_x").as_deref(),
            Some("https://chatgpt.com/backend-api/tbo/acc~g-1/voice/calls/rtc_x")
        );
        assert!(dot_call_url(up, dot, "https://evil.example/x").is_none());
        assert!(dot_call_url(up, dot, "/v1/realtime/calls/").is_none());
        assert!(dot_call_url(up, dot, "/v1/realtime/calls/a/../b").is_none());
    }
}
