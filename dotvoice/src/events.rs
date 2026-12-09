//! Сообщения DataChannel "oai-events" голоса ChatGPT.
//!
//! Конверт: {"type":"data_message","data":"<JSON строкой>"} (Alisa voice_call.hpp:136-141).
//! Входящие, которые нам важны (Alisa voice_state.hpp):
//! - state_update {new_state: listening|thinking|speaking|idle}
//! - goodbye {reason: error|cap_reached|normal|client_request|timeout|session_expired, detail}
//! - error / session.error
//!
//! Текст `detail` присылает сервер: в логи только из белого списка кодов.

use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub enum DcEvent {
    State(String),
    Goodbye { reason: String, detail: String },
    Error(String),
    Other(String),
}

const STATES: &[&str] = &["listening", "thinking", "speaking", "idle"];
const REASONS: &[&str] = &[
    "error",
    "cap_reached",
    "normal",
    "client_request",
    "timeout",
    "session_expired",
];
const DETAILS: &[&str] = &[
    "internal_error",
    "upstream_error",
    "server_error",
    "unauthorized",
    "quota_exceeded",
    "rate_limit_exceeded",
    "invalid_session",
    "invalid_model",
    "unsupported_country",
];

fn code(v: &Value, key: &str, allowed: &[&str]) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .filter(|s| allowed.contains(s))
        .unwrap_or("unknown")
        .to_string()
}

pub fn parse(raw: &str) -> Option<DcEvent> {
    if raw.len() > 256 * 1024 {
        return None;
    }
    let mut obj: Value = serde_json::from_str(raw).ok()?;
    if obj.get("type").and_then(|t| t.as_str()) == Some("data_message") {
        let inner = obj.get("data")?.as_str()?;
        obj = serde_json::from_str(inner).ok()?;
    }
    let kind = obj
        .get("type")
        .and_then(|t| t.as_str())
        .unwrap_or("unknown")
        .to_string();
    let payload = obj.get("payload").filter(|p| p.is_object()).unwrap_or(&obj);
    Some(match kind.as_str() {
        "state_update" => DcEvent::State(code(payload, "new_state", STATES)),
        "goodbye" => DcEvent::Goodbye {
            reason: code(payload, "reason", REASONS),
            detail: code(payload, "detail", DETAILS),
        },
        "error" | "session.error" => DcEvent::Error(kind),
        _ => DcEvent::Other(kind),
    })
}

fn envelope(inner: Value) -> String {
    json!({"type": "data_message", "data": inner.to_string()}).to_string()
}

/// Попросить ассистента замолчать (Alisa voice_call.hpp:303).
pub fn stop_speaking() -> String {
    envelope(json!({"type": "action_request", "payload": {"action": "stop_speaking"}}))
}

#[allow(dead_code)]
// для проверки «скажи фразу» без микрофона, как Alisa check()
/// Отправить текст как реплику пользователя (Alisa voice_call.hpp:127-135).
pub fn relay_text(text: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let message = json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "author": {"role": "user"},
        "create_time": now,
        "content": {"content_type": "text", "parts": [text]},
        "metadata": {"serialization_metadata": {"custom_symbol_offsets": []}},
        "clientMetadata": {"isOptimistic": true}
    });
    envelope(
        json!({"type": "relay_message", "payload": {"type": "relay_message", "message": message}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wrapped_state() {
        let inner = json!({"type":"state_update","payload":{"new_state":"speaking"}}).to_string();
        let raw = json!({"type":"data_message","data":inner}).to_string();
        assert_eq!(parse(&raw), Some(DcEvent::State("speaking".into())));
    }

    #[test]
    fn goodbye_unknown_detail_is_masked() {
        let raw = json!({"type":"goodbye","payload":{"reason":"cap_reached","detail":"<script>"}})
            .to_string();
        assert_eq!(
            parse(&raw),
            Some(DcEvent::Goodbye {
                reason: "cap_reached".into(),
                detail: "unknown".into()
            })
        );
    }

    #[test]
    fn stop_speaking_is_enveloped() {
        let v: Value = serde_json::from_str(&stop_speaking()).unwrap();
        assert_eq!(v["type"], "data_message");
        let inner: Value = serde_json::from_str(v["data"].as_str().unwrap()).unwrap();
        assert_eq!(inner["payload"]["action"], "stop_speaking");
    }
}
