//! The voice connection of a Grok Bot call.

use super::rpc::{Agent, CallSecret, CallSetup};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::time::Duration;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

pub const RATE: u32 = 24_000;

pub type Ws = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;

pub async fn connect(key: &CallSecret) -> Result<Ws> {
    let mut req = key.url().into_client_request()?;
    let mut proto: tokio_tungstenite::tungstenite::http::HeaderValue = key.subprotocol().parse()?;
    proto.set_sensitive(true);
    req.headers_mut().insert("Sec-WebSocket-Protocol", proto);
    let (ws, _) = tokio::time::timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async(req),
    )
    .await
    .context(crate::trs!(
        "Grok Bot: таймаут подключения голоса",
        "Grok Bot: voice connection timeout"
    ))?
    .context(crate::trs!(
        "Grok Bot: подключение голоса",
        "Grok Bot: voice connection"
    ))?;
    Ok(ws)
}

/// First message of a call: the Bot's own instructions, tools and voice.
pub fn session_update(agent: &Agent, setup: &CallSetup, now: &jiff::ZonedDateTime) -> Value {
    let instructions = format!(
        "{}\n\n# Current time\nThe call started at {} (timezone {}). \
         This is silent background context: do not mention it unless asked.",
        setup.instructions,
        now.strftime("%A, %Y-%m-%d %H:%M"),
        now.time_zone().iana_name().unwrap_or("UTC"),
    );
    let format = json!({"type": "audio/pcm", "rate": RATE});
    let mut transcription = json!({"model": "grok-transcribe"});
    if let Some(l) = agent.voice_language.as_deref().filter(|l| *l != "auto") {
        transcription["language_hint"] = l.into();
    }
    let mut session = json!({
        "instructions": instructions,
        "tools": setup.tools,
        "turn_detection": {"type": "server_vad"},
        "resumption": {"enabled": true},
        "audio": {
            "input": {"format": format, "transcription": transcription},
            "output": {"format": format, "speed": agent.voice_speed.unwrap_or(1.0)},
        },
    });
    if let Some(v) = &agent.voice_id {
        session["voice"] = v.as_str().into();
    }
    json!({"type": "session.update", "session": session})
}
