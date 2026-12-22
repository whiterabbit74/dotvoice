//! OpenAI Realtime API по ключу (WebSocket). Официальный путь, оплата за
//! минуты, без веб-сессии подписки.
//!
//! Документация: developers.openai.com/api/docs/guides/realtime-conversations
//! - session.update: session.type = "realtime", audio.input/output.format =
//!   {type: "audio/pcm", rate: 24000}, turn_detection, voice, instructions, tools.
//! - вход: input_audio_buffer.append {audio: base64 PCM 24 kHz}.
//! - выход: response.output_audio.delta {delta: base64}; перебивание —
//!   input_audio_buffer.speech_started; вызов инструмента —
//!   response.function_call_arguments.done {call_id, name, arguments}, ответ —
//!   conversation.item.create {type: function_call_output} + response.create.

use super::{CallParams, Command, EngineIo};
use crate::config::{RealtimeSection, secret};
use crate::dsp::Resampler;
use crate::ha::HomeAssistant;
use crate::proto::{MIC_RATE, SPK_RATE, ServerMsg};
use crate::tools::Toolbox;
use anyhow::{Context, Result, bail};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const RT_RATE: u32 = 24_000;
/// Сколько микрофона копить перед отправкой: 100 мс.
const SEND_CHUNK: usize = 2_400;

pub struct RealtimeConfig {
    pub section: RealtimeSection,
    pub language: String,
    pub ha: Option<HomeAssistant>,
    /// Ключ можно задать напрямую (тесты); иначе из окружения.
    pub api_key: Option<String>,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

pub fn session_update(
    cfg: &RealtimeConfig,
    voice: &str,
    instructions: &str,
    tools: Vec<Value>,
) -> Value {
    let s = &cfg.section;
    json!({
        "type": "session.update",
        "session": {
            "type": "realtime",
            "model": s.model,
            "instructions": instructions,
            "output_modalities": ["audio"],
            "audio": {
                "input": {
                    "format": {"type": "audio/pcm", "rate": RT_RATE},
                    "turn_detection": {"type": s.vad}
                },
                "output": {
                    "format": {"type": "audio/pcm", "rate": RT_RATE},
                    "voice": voice
                }
            },
            "tools": tools,
            "tool_choice": "auto"
        }
    })
}

/// Адрес WebSocket с моделью. Модель приходит и со страницы (связки, превью):
/// только имя, без `&`, `#` и прочего, что дописало бы параметры к адресу.
pub fn ws_url(base: &str, model: &str) -> Result<String> {
    if model.is_empty()
        || model.len() > 128
        || !model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
    {
        anyhow::bail!(crate::tr!(
            "OpenAI Realtime: недопустимая модель {model:?}",
            "OpenAI Realtime: invalid model {model:?}"
        ));
    }
    Ok(format!("{base}?model={model}"))
}

pub async fn run(cfg: Arc<RealtimeConfig>, params: CallParams, io: &mut EngineIo) -> Result<()> {
    let key = match &cfg.api_key {
        Some(k) => k.clone(),
        None => secret(&cfg.section.api_key_env)?,
    };
    let url = ws_url(&cfg.section.url, &cfg.section.model)?;
    let mut req = url.as_str().into_client_request()?;
    req.headers_mut()
        .insert("Authorization", format!("Bearer {key}").parse()?);
    let (ws, _) = tokio::time::timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async(req),
    )
    .await
    .context(crate::trs!(
        "realtime: таймаут подключения",
        "realtime: connection timeout"
    ))?
    .context(crate::trs!("realtime: подключение", "realtime: connect"))?;
    let (mut sink, mut src) = ws.split();

    let voice = params
        .voice
        .clone()
        .unwrap_or_else(|| cfg.section.voice.clone());
    let rt = Arc::clone(&params.rt);
    let lang = rt.lang2();
    let toolbox = Arc::new(
        Toolbox::new(
            Arc::clone(&rt),
            &params.device_id,
            cfg.section.home_assistant_tool,
        )
        .with_web_search(cfg.section.web_search)
        .with_handoff(&params.handoff),
    );
    // Инструменты (поиск — секунды) выполняются отдельно, чтобы не стоял
    // приём звука и событий.
    let (tool_tx, mut tool_rx) = mpsc::channel::<(String, String)>(4);
    // Инструменты, запущенные моделью: живут не дольше звонка (JoinSet
    // при выходе из функции снимает незаконченные), уже закончившиеся убираются.
    let mut tools: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
    let upd = session_update(
        &cfg,
        &voice,
        &rt.instructions(&cfg.section.instructions),
        toolbox.realtime_tools(),
    );
    sink.send(Message::text(upd.to_string())).await?;
    let started = Instant::now();
    let _ = io
        .evt_tx
        .send(ServerMsg::Ready {
            engine: "openai_realtime".into(),
        })
        .await;
    let _ = io
        .evt_tx
        .send(ServerMsg::State {
            state: "listening".into(),
        })
        .await;

    let mut up = Resampler::new(MIC_RATE, RT_RATE);
    let mut down = Resampler::new(RT_RATE, SPK_RATE);
    let mut pending: Vec<i16> = Vec::with_capacity(SEND_CHUNK * 2);
    let mut speaking = false;
    let mut end_reason = "client_request".to_string();
    // Ответ после результата инструмента: None — результата не было,
    // Some(false) — отправлен, Some(true) — модель уже говорит после него.
    let mut after_tool: Option<bool> = None;

    // Эхо ответа в микрофоне перебивает модель: приглушаем его.
    let mut gate = crate::echo::MicGate::default();
    loop {
        tokio::select! {
            changed = io.stop_rx.changed() => {
                if changed.is_err() || *io.stop_rx.borrow() { break; }
            }
            Some(cmd) = io.cmd_rx.recv() => {
                if let Command::Speaker { playing, echo_rms } = cmd {
                    gate.on_speaker(playing, echo_rms);
                }
                if cmd == Command::Interrupt {
                    sink.send(Message::text(json!({"type": "response.cancel"}).to_string())).await?;
                    let _ = io.evt_tx.send(ServerMsg::Interrupt).await;
                    speaking = false;
                }
            }
            Some((call_id, output)) = tool_rx.recv() => {
                let item = json!({"type": "conversation.item.create", "item": {
                    "type": "function_call_output", "call_id": call_id, "output": output}});
                sink.send(Message::text(item.to_string())).await?;
                sink.send(Message::text(json!({"type": "response.create"}).to_string())).await?;
                after_tool = Some(false);
            }
            frame = io.mic_rx.recv() => {
                let Some(mut frame) = frame else { break };
                gate.process(&mut frame);
                pending.extend(up.process(&frame));
                if pending.len() >= SEND_CHUNK {
                    let bytes = crate::proto::pcm_to_le(&pending);
                    pending.clear();
                    let ev = json!({"type": "input_audio_buffer.append", "audio": b64().encode(bytes)});
                    sink.send(Message::text(ev.to_string())).await?;
                }
            }
            msg = src.next() => {
                let text = match msg {
                    Some(Ok(Message::Text(t))) => t.to_string(),
                    Some(Ok(Message::Close(c))) => {
                        end_reason = format!("server_close:{}", c.map(|c| c.reason.to_string()).unwrap_or_default());
                        break;
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => bail!("realtime: {e}"),
                    None => { end_reason = "server_close".into(); break; }
                };
                let Ok(ev) = serde_json::from_str::<Value>(&text) else { continue };
                match ev.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                    "response.output_audio.delta" => {
                        if let Some(d) = ev.get("delta").and_then(|d| d.as_str())
                            && let Ok(bytes) = b64().decode(d)
                        {
                            if !speaking {
                                speaking = true;
                                let _ = io.evt_tx.send(ServerMsg::State { state: "speaking".into() }).await;
                            }
                            if after_tool == Some(false) { after_tool = Some(true); }
                            let pcm = down.process(&crate::proto::pcm_from_le(&bytes));
                            if io.spk_tx.send(pcm).await.is_err() { break; }
                        }
                    }
                    "input_audio_buffer.speech_started" => {
                        // Пользователь заговорил: выбросить несыгранное.
                        if speaking {
                            let _ = io.evt_tx.send(ServerMsg::Interrupt).await;
                            speaking = false;
                        }
                        let _ = io.evt_tx.send(ServerMsg::State { state: "listening".into() }).await;
                    }
                    "input_audio_buffer.committed" => {
                        // Новая реплика владельца: прочитанное раньше уже не в этом ходе.
                        toolbox.new_turn();
                    }
                    "response.created" => {
                        let _ = io.evt_tx.send(ServerMsg::State { state: "thinking".into() }).await;
                    }
                    "response.done" => {
                        speaking = false;
                        // Подтверждение включения музыки сказано: конец звонка.
                        if after_tool == Some(true) {
                            after_tool = None;
                            if toolbox.take_end_after_reply() {
                                end_reason = "media_started".into();
                                break;
                            }
                        }
                        let _ = io.evt_tx.send(ServerMsg::State { state: "listening".into() }).await;
                    }
                    "response.function_call_arguments.done" => {
                        let name = ev.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let call_id = ev.get("call_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let args = ev.get("arguments").and_then(|v| v.as_str()).unwrap_or("{}");
                        let (tb, tx, lang) = (Arc::clone(&toolbox), tool_tx.clone(), lang.clone());
                        let (name, args) = (name.to_string(), args.to_string());
                        while tools.try_join_next().is_some() {}
                        tools.spawn(async move {
                            let output = tb.call(&name, &args, &lang).await;
                            let _ = tx.send((call_id, output)).await;
                        });
                    }
                    "error" => {
                        let m = ev.pointer("/error/message").and_then(|v| v.as_str()).unwrap_or("error");
                        let _ = io.evt_tx.send(ServerMsg::Error { message: format!("realtime: {m}") }).await;
                    }
                    _ => {}
                }
            }
        }
    }
    let _ = sink.close().await;
    let over = rt.budget.charge_use(crate::budget::Use::Minutes {
        kind: crate::config::EngineKind::OpenaiRealtime,
        model: cfg.section.model.clone(),
        secs: started.elapsed().as_secs_f64(),
    });
    if over.is_some() {
        rt.notify(
            "budget",
            &crate::tr!("Колонка: лимит трат", "Speaker: spending limit"),
            &crate::tr!(
                "Лимит трат на платные API исчерпан.",
                "The spending limit for paid APIs is reached."
            ),
        );
    }
    let _ = io.evt_tx.send(ServerMsg::End { reason: end_reason }).await;
    Ok(())
}

#[cfg(test)]
mod url_tests {
    #[test]
    fn model_cannot_add_query_params() {
        let base = "wss://api.openai.com/v1/realtime";
        assert_eq!(
            super::ws_url(base, "gpt-realtime-1.5").unwrap(),
            "wss://api.openai.com/v1/realtime?model=gpt-realtime-1.5"
        );
        assert!(super::ws_url(base, "gpt&debug=1").is_err());
        assert!(super::ws_url(base, "x#y").is_err());
        assert!(super::ws_url(base, "").is_err());
    }
}
