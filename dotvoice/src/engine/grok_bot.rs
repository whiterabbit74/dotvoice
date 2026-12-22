//! The owner's own Grok Bot, spoken to directly (docs/PROTOCOLS.md, section 10).
//!
//! The Bot's service gives a one-time key plus the Bot's instructions and
//! tools; the talk itself is a WebSocket to xAI's voice server. The event
//! names are those of a realtime API, but unlike `openai_rt` the prompt, voice
//! and tools are the Bot's, not ours. Its tools run on its side: we pass the
//! request on and give the answer to the voice.

use super::{CallParams, Command, EngineIo};
use crate::config::GrokBotSection;
use crate::dsp::Resampler;
use crate::grok::news::{self, News};
use crate::grok::rpc::{Agent, Client, Line, Refusal, ToolReply};
use crate::grok::voice::{self, RATE, Ws};
use crate::proto::{MIC_RATE, SPK_RATE, ServerMsg};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

/// 100 ms of microphone sound per message.
const SEND_CHUNK: usize = 2_400;
/// From the wake word to a connected call, all requests together.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const SETTINGS_TIMEOUT: Duration = Duration::from_secs(10);
/// The Bot's name and voice are kept between calls and re-read this often.
const AGENT_TTL: Duration = Duration::from_secs(3600);
const END_CALL: &str = "end_the_call";
/// The tools the official apps give the voice. New ones are not offered until
/// we know what they expect from the device.
const TOOLS: [&str; 5] = [
    END_CALL,
    "send_task",
    "search_conversations",
    "recall_text_messages",
    "stay_silent",
];
/// How often to look for a task's result, once a task was given.
const NEWS_FIRST: Duration = Duration::from_secs(1);
const NEWS_EVERY: Duration = Duration::from_secs(3);
const NEWS_MAX_FAILURES: u32 = 5;
/// A task keeps the call open this long: the usual pause after an answer is
/// shorter than most tasks.
const TASK_HOLD: Duration = Duration::from_secs(60);
/// The result is here; the voice picks the moment to say it.
const NEWS_HOLD: Duration = Duration::from_secs(10);
const MAX_TOOL_CALLS: usize = 128;
const MAX_TOOL_OUTPUT: usize = 128 * 1024;

/// The service takes "en"; settings may say "en-GB".
fn two_letters(l: &str) -> String {
    l.split(['-', '_']).next().unwrap_or(l).to_string()
}

pub struct GrokBotConfig {
    client: Client,
    agent_id: String,
    section: GrokBotSection,
    agent: Mutex<Option<(Instant, Agent)>>,
}

impl GrokBotConfig {
    pub fn new(section: &GrokBotSection) -> Result<Self> {
        let path = section.auth_file.clone().ok_or_else(|| {
            anyhow!(crate::tr!(
                "[grok_bot] auth_file не задан",
                "[grok_bot] auth_file is not set"
            ))
        })?;
        let agent_id = section.agent_id.clone().ok_or_else(|| {
            anyhow!(crate::tr!(
                "[grok_bot] agent_id не задан (dotvoice grok-bots)",
                "[grok_bot] agent_id is not set (dotvoice grok-bots)"
            ))
        })?;
        // Find out now, not on the first call.
        crate::grok::auth::Session::load(&path)?;
        let mut client = Client::new(path, section.client_version.as_deref())?;
        if let Some(u) = &section.upstream {
            client = client.with_base(u);
        }
        Ok(Self {
            client,
            agent_id,
            section: section.clone(),
            agent: Mutex::new(None),
        })
    }

    async fn fetch_agent(&self) -> Result<Agent> {
        let a = self
            .client
            .list_agents()
            .await?
            .into_iter()
            .find(|a| a.id == self.agent_id)
            .ok_or_else(|| {
                anyhow!(crate::tr!(
                    "в аккаунте нет Бота из [grok_bot] agent_id (dotvoice grok-bots)",
                    "the account has no Bot with this [grok_bot] agent_id (dotvoice grok-bots)"
                ))
            })?;
        *self.agent.lock().unwrap() = Some((Instant::now(), a.clone()));
        Ok(a)
    }

    /// The Bot as set up in its app, then the config's overrides, then the call's.
    async fn agent(self: &Arc<Self>, params: &CallParams) -> Result<Agent> {
        let known = self.agent.lock().unwrap().clone();
        let mut a = match known {
            Some((at, a)) => {
                if at.elapsed() > AGENT_TTL {
                    let me = Arc::clone(self);
                    tokio::spawn(async move {
                        if let Err(e) = me.fetch_agent().await {
                            tracing::debug!("{e:#}");
                        }
                    });
                }
                a
            }
            None => self.fetch_agent().await?,
        };
        let s = &self.section;
        if s.voice.is_some() {
            a.voice_id = s.voice.clone();
        }
        if let Some(l) = &s.language {
            a.voice_language = Some(two_letters(l));
        }
        if s.speed.is_some() {
            a.voice_speed = s.speed;
        }
        if params.voice.is_some() {
            a.voice_id = params.voice.clone();
        }
        if let Some(l) = &params.language {
            a.voice_language = Some(two_letters(l));
        }
        Ok(a)
    }

    /// Connected, with the call's settings sent but not yet confirmed.
    async fn connect(
        self: &Arc<Self>,
        params: &CallParams,
        now: &jiff::ZonedDateTime,
    ) -> Result<(Ws, Agent, HashSet<String>)> {
        let t = Instant::now();
        let agent = self.agent(params).await?;
        let tz = now.time_zone().iana_name().unwrap_or("UTC");
        let lang = agent.voice_language.as_deref().filter(|l| *l != "auto");
        let (key, mut setup) = tokio::try_join!(
            self.client.call_secret(),
            self.client.call_setup(&agent, lang, tz)
        )?;
        let setup_ms = t.elapsed().as_millis();
        setup
            .tools
            .retain(|t| t["name"].as_str().is_some_and(|n| TOOLS.contains(&n)));
        let offered = setup
            .tools
            .iter()
            .filter_map(|t| t["name"].as_str().map(str::to_string))
            .collect();
        let mut ws = voice::connect(&key).await?;
        let update = voice::session_update(&agent, &setup, now).to_string();
        ws.send(Message::text(update)).await?;
        tracing::info!(
            setup_ms,
            total_ms = t.elapsed().as_millis(),
            "{}",
            crate::tr!("Grok Bot: подключён", "Grok Bot: connected")
        );
        Ok((ws, agent, offered))
    }
}

/// A finished tool call.
struct Done {
    call_id: String,
    /// The owner's turn that asked for it.
    turn: u64,
    name: String,
    result: Result<ToolReply>,
}

/// What the voice hears about a tool: the text, and whether to speak about it.
fn tool_outcome(d: &Done) -> (String, bool) {
    let error = |m: &str| (json!({"error": m}).to_string(), true);
    match &d.result {
        Ok(r) if r.served => {
            let text = r.output.to_string();
            if text.len() > MAX_TOOL_OUTPUT {
                return error("The result is too long.");
            }
            (text, r.output["plan"] != "silent")
        }
        Ok(_) => error("The requested tool was not available."),
        // No answer or a server fault is not a refusal: the task may be running.
        Err(e)
            if d.name == "send_task"
                && e.downcast_ref::<Refusal>().is_none_or(|r| r.status >= 500) => error(
            "It is not known whether the task was received. Say so, and do not send it again \
             unless they ask.",
        ),
        Err(_) => error("The lookup failed."),
    }
}

/// Resolves when the call must end.
async fn stopped(rx: &mut tokio::sync::watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            return;
        }
    }
}

/// Which reply is being spoken, and whether its sound may still be played.
#[derive(Default)]
struct Reply {
    active: bool,
    id: Option<String>,
    /// The owner spoke over it: its remaining sound is dropped.
    cut: bool,
}

impl Reply {
    fn accepts(&self, ev: &Value) -> bool {
        let id = ev["response_id"].as_str();
        !self.cut && (id.is_none() || self.id.is_none() || id == self.id.as_deref())
    }
}

/// An error event without its message: that may quote the request.
fn error_code(ev: &Value) -> &str {
    let code = ev.pointer("/error/code").and_then(Value::as_str);
    code.or_else(|| ev.pointer("/error/type").and_then(Value::as_str))
        .unwrap_or("?")
}

pub async fn run(cfg: Arc<GrokBotConfig>, params: CallParams, io: &mut EngineIo) -> Result<()> {
    let now = jiff::Timestamp::now().to_zoned_datetime(params.rt.tz());
    let mut stop = io.stop_rx.clone();
    let connected = tokio::select! {
        r = tokio::time::timeout(CONNECT_TIMEOUT, cfg.connect(&params, &now)) => r,
        () = stopped(&mut stop) => {
            let reason = "client_request".into();
            let _ = io.evt_tx.send(ServerMsg::End { reason }).await;
            return Ok(());
        }
    };
    let (ws, agent, offered) = connected.context(crate::trs!(
        "Grok Bot: таймаут подключения",
        "Grok Bot: connection timeout"
    ))??;
    let (mut sink, mut src) = ws.split();
    let bot = Bot {
        cfg,
        agent,
        offered,
        call_id: format!("call-{}", uuid::Uuid::new_v4()),
        timezone: now.time_zone().iana_name().unwrap_or("UTC").to_string(),
    };
    let r = talk(io, &bot, &mut sink, &mut src).await;
    // Hang up on every path: an open call may count against the allowance.
    let _ = tokio::time::timeout(Duration::from_secs(2), sink.close()).await;
    let reason = r?;
    let _ = io.evt_tx.send(ServerMsg::End { reason }).await;
    Ok(())
}

type Sink = futures_util::stream::SplitSink<Ws, Message>;
type Source = futures_util::stream::SplitStream<Ws>;

async fn send(sink: &mut Sink, v: Value) -> Result<()> {
    sink.send(Message::text(v.to_string())).await?;
    Ok(())
}

/// The Bot's side of this call.
struct Bot {
    cfg: Arc<GrokBotConfig>,
    agent: Agent,
    offered: HashSet<String>,
    call_id: String,
    timezone: String,
}

impl Bot {
    /// Ask the Bot's side to run a tool. The task is not tied to the call: a
    /// request the owner made is delivered even if they hang up right after.
    fn start_tool(
        &self,
        name: String,
        call_id: String,
        input: Value,
        line: Line,
        turn: u64,
        tx: mpsc::UnboundedSender<Done>,
    ) {
        let cfg = Arc::clone(&self.cfg);
        let (call, tz) = (self.call_id.clone(), self.timezone.clone());
        tokio::spawn(async move {
            let t = Instant::now();
            let result = cfg
                .client
                .tool(&cfg.agent_id, &call, &name, input, line, &tz)
                .await;
            let ms = t.elapsed().as_millis();
            match &result {
                Ok(r) => tracing::info!(name, ms, served = r.served, "Grok Bot: tool"),
                Err(e) => tracing::warn!(name, ms, "Grok Bot: tool: {e:#}"),
            }
            let _ = tx.send(Done {
                call_id,
                turn,
                name,
                result,
            });
        });
    }
}

/// Looks for the results of this call's tasks. Ends with the call: `tx` closes.
async fn watch_news(cfg: Arc<GrokBotConfig>, mut news: News, tx: mpsc::Sender<String>) {
    let mut tick = tokio::time::interval_at(Instant::now() + NEWS_FIRST, NEWS_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut failures = 0;
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            () = tx.closed() => return,
        }
        match news.poll(&cfg.client).await {
            Ok(texts) => {
                failures = 0;
                for t in texts {
                    tracing::info!("Grok Bot: task news");
                    if tx.send(t).await.is_err() {
                        return;
                    }
                }
            }
            Err(e) => {
                failures += 1;
                if failures >= NEWS_MAX_FAILURES {
                    tracing::warn!("Grok Bot: task news: {e:#}");
                    return;
                }
            }
        }
    }
}

/// Keeps the call open while a task runs. The call window does not close in the
/// `thinking` state, and the microphone goes on working.
#[derive(Default)]
struct TaskHold {
    tasks: usize,
    until: Option<Instant>,
}

impl TaskHold {
    fn accepted(&mut self, now: Instant) {
        self.tasks += 1;
        self.until = Some(now + TASK_HOLD);
    }

    fn news(&mut self, now: Instant) {
        self.tasks = self.tasks.saturating_sub(1);
        if self.tasks == 0 {
            self.until = Some(now + NEWS_HOLD);
        }
    }

    /// The voice has started to tell the news.
    fn told(&mut self) {
        if self.tasks == 0 {
            self.until = None;
        }
    }

    /// The state between replies.
    fn rest(&self) -> &'static str {
        if self.until.is_some() { "thinking" } else { "listening" }
    }
}

async fn send_output(sink: &mut Sink, call_id: &str, output: String) -> Result<()> {
    let item = json!({"type": "function_call_output", "call_id": call_id, "output": output});
    send(sink, json!({"type": "conversation.item.create", "item": item})).await
}

/// The conversation. Returns why it ended.
async fn talk(io: &mut EngineIo, bot: &Bot, sink: &mut Sink, src: &mut Source) -> Result<String> {
    let state = |s: &str| ServerMsg::State { state: s.into() };
    let mut up = Resampler::new(MIC_RATE, RATE);
    let mut down = Resampler::new(RATE, SPK_RATE);
    let mut pending: Vec<i16> = Vec::with_capacity(SEND_CHUNK * 2);
    let mut gate = crate::echo::MicGate::default();
    let settings = tokio::time::sleep(SETTINGS_TIMEOUT);
    tokio::pin!(settings);
    let mut ready = false;
    let mut reply = Reply::default();
    let mut speaking = false;
    // The reply arrives faster than it plays, so the speaker outlasts `speaking`.
    let mut playing = false;
    let mut ending = false;
    // A tool's result is waiting for the model to speak about it.
    let mut reply_owed = false;
    let mut calls: HashSet<String> = HashSet::new();
    let (tool_tx, mut tool_rx) = mpsc::unbounded_channel::<Done>();
    let (news_tx, mut news_rx) = mpsc::channel::<String>(4);
    let mut watching = false;
    let mut hold = TaskHold::default();
    let mut turn = 0u64;
    // Tools of the current turn still running.
    let mut running = 0usize;
    let mut line = Line::default();
    loop {
        if reply_owed && !reply.active && !ending {
            reply_owed = false;
            send(sink, json!({"type": "response.create"})).await?;
        }
        tokio::select! {
            changed = io.stop_rx.changed() => {
                if changed.is_err() || *io.stop_rx.borrow() {
                    return Ok("client_request".into());
                }
            }
            () = &mut settings, if !ready => bail!(crate::tr!(
                "Grok Bot не подтвердил настройки звонка",
                "Grok Bot did not confirm the call settings"
            )),
            Some(cmd) = io.cmd_rx.recv() => match cmd {
                Command::Speaker { playing: p, echo_rms } => {
                    playing = p;
                    gate.on_speaker(p, echo_rms);
                }
                Command::Interrupt => {
                    if reply.active {
                        send(sink, json!({"type": "response.cancel"})).await?;
                    }
                    reply.cut = true;
                    speaking = false;
                    let _ = io.evt_tx.send(ServerMsg::Interrupt).await;
                }
            },
            Some(d) = tool_rx.recv() => {
                let (output, speak) = tool_outcome(&d);
                if let Ok(r) = &d.result {
                    let accepted = r.output["relay"] == "accepted";
                    line.receipt_owed |= accepted;
                    if accepted {
                        hold.accepted(Instant::now());
                    }
                    if accepted && !watching {
                        watching = true;
                        let news = News::new(&bot.agent, &bot.call_id);
                        tokio::spawn(watch_news(Arc::clone(&bot.cfg), news, news_tx.clone()));
                    }
                }
                send_output(sink, &d.call_id, output).await?;
                // The owner has moved on: the result is kept, but not spoken about.
                if d.turn == turn {
                    running -= 1;
                    reply_owed |= speak;
                }
                if running == 0 && !reply_owed && !reply.active {
                    let _ = io.evt_tx.send(state(hold.rest())).await;
                }
            }
            Some(text) = news_rx.recv(), if !ending => {
                line.news_owed = true;
                hold.news(Instant::now());
                if !reply.active {
                    let _ = io.evt_tx.send(state("thinking")).await;
                }
                let at = jiff::Timestamp::now().as_millisecond();
                send(sink, news::update(&text, at)).await?;
            }
            () = tokio::time::sleep_until(hold.until.unwrap_or_else(Instant::now)), if hold.until.is_some() => {
                hold = TaskHold::default();
                if running == 0 && !reply_owed && !reply.active {
                    let _ = io.evt_tx.send(state("listening")).await;
                }
            }
            // Until the settings are confirmed the speech waits in the channel:
            // if this call fails, the fallback engine still gets it.
            frame = io.mic_rx.recv(), if ready => {
                let Some(mut frame) = frame else { return Ok("client_request".into()) };
                gate.process(&mut frame);
                pending.extend(up.process(&frame));
                while pending.len() >= SEND_CHUNK {
                    let rest = pending.split_off(SEND_CHUNK);
                    let audio = STANDARD.encode(crate::proto::pcm_to_le(&pending));
                    pending = rest;
                    send(sink, json!({"type": "input_audio_buffer.append", "audio": audio})).await?;
                }
            }
            msg = src.next() => {
                let text = match msg {
                    Some(Ok(Message::Text(t))) => t,
                    Some(Ok(Message::Close(c))) => {
                        let code = c.map(|c| u16::from(c.code));
                        if !ready {
                            bail!(crate::tr!(
                                "Grok Bot закрыл звонок (код {code:?})",
                                "Grok Bot closed the call (code {code:?})"
                            ));
                        }
                        return Ok(format!("server_close:{}", code.unwrap_or(0)));
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => bail!("Grok Bot: {e}"),
                    None if ready => return Ok("server_close".into()),
                    None => bail!(crate::tr!(
                        "Grok Bot оборвал звонок",
                        "Grok Bot dropped the call"
                    )),
                };
                let Ok(ev) = serde_json::from_str::<Value>(&text) else { continue };
                match ev["type"].as_str().unwrap_or("") {
                    "session.updated" if !ready => {
                        ready = true;
                        let engine = "grok_bot".into();
                        let _ = io.evt_tx.send(ServerMsg::Ready { engine }).await;
                        let _ = io.evt_tx.send(state("listening")).await;
                    }
                    "response.created" => {
                        let id = ev.pointer("/response/id").and_then(Value::as_str);
                        reply = Reply { active: true, id: id.map(str::to_string), cut: false };
                        let _ = io.evt_tx.send(state("thinking")).await;
                    }
                    "response.output_audio.delta" | "response.audio.delta" if reply.accepts(&ev) => {
                        let Some(b) = ev["delta"].as_str().and_then(|d| STANDARD.decode(d).ok())
                        else { continue };
                        if !speaking {
                            speaking = true;
                            line.already_spoke = true;
                            line.receipt_owed = false;
                            if std::mem::take(&mut line.news_owed) {
                                hold.told();
                            }
                            let _ = io.evt_tx.send(state("speaking")).await;
                        }
                        let pcm = down.process(&crate::proto::pcm_from_le(&b));
                        if io.spk_tx.send(pcm).await.is_err() {
                            return Ok("client_request".into());
                        }
                    }
                    "response.output_audio_transcript.done" if reply.accepts(&ev) => {
                        // The words are not kept.
                        let said = ev["transcript"].as_str().unwrap_or("");
                        let question = crate::proto::asks_question(said);
                        let _ = io.evt_tx.send(ServerMsg::Turn { question }).await;
                    }
                    "input_audio_buffer.speech_started" => {
                        // The server stops the reply itself; the rest is up to us.
                        reply.cut = true;
                        reply_owed = false;
                        turn += 1;
                        running = 0;
                        line.they_just_talked = true;
                        line.already_spoke = false;
                        if speaking || playing {
                            speaking = false;
                            let _ = io.evt_tx.send(ServerMsg::Interrupt).await;
                        }
                        let _ = io.evt_tx.send(state(hold.rest())).await;
                    }
                    "response.done" | "response.cancelled" => {
                        reply.active = false;
                        speaking = false;
                        if ending {
                            return Ok("assistant_end".into());
                        }
                        let next = if reply_owed || running > 0 { "thinking" } else { hold.rest() };
                        let _ = io.evt_tx.send(state(next)).await;
                    }
                    "response.function_call_arguments.done" => {
                        let id = ev["call_id"].as_str().unwrap_or("").to_string();
                        if id.is_empty() || !calls.insert(id.clone()) {
                            continue;
                        }
                        // The owner spoke over this reply: they no longer want it done.
                        let stale = !reply.accepts(&ev);
                        let name = ev["name"].as_str().unwrap_or("");
                        let input = ev["arguments"].as_str().unwrap_or("{}");
                        let input = serde_json::from_str::<Value>(input).ok().filter(Value::is_object);
                        let refuse = |m: &str| json!({"error": m}).to_string();
                        if stale {
                            send_output(sink, &id, refuse("Interrupted; not done.")).await?;
                        } else if name == END_CALL {
                            ending = true;
                            send_output(sink, &id, json!({"hangUp": true}).to_string()).await?;
                            if !reply.active {
                                return Ok("assistant_end".into());
                            }
                        } else if !bot.offered.contains(name) || calls.len() > MAX_TOOL_CALLS {
                            reply_owed = true;
                            send_output(sink, &id, refuse("This speaker can't do that.")).await?;
                        } else if let Some(input) = input {
                            running += 1;
                            bot.start_tool(name.into(), id, input, line, turn, tool_tx.clone());
                        } else {
                            reply_owed = true;
                            send_output(sink, &id, refuse("The request was not readable.")).await?;
                        }
                    }
                    "error" => {
                        let code = error_code(&ev);
                        if !ready {
                            bail!("Grok Bot: {code}");
                        }
                        let message = format!("Grok Bot: {code}");
                        let _ = io.evt_tx.send(ServerMsg::Error { message }).await;
                    }
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_hold_ends_with_the_last_result_or_the_minute() {
        let t0 = Instant::now();
        let mut h = TaskHold::default();
        assert_eq!(h.rest(), "listening");
        h.accepted(t0);
        h.accepted(t0 + Duration::from_secs(5));
        assert_eq!(h.until, Some(t0 + Duration::from_secs(65)));
        // The first of two results: the other is still awaited.
        h.news(t0 + Duration::from_secs(20));
        h.told();
        assert_eq!(h.until, Some(t0 + Duration::from_secs(65)));
        h.news(t0 + Duration::from_secs(30));
        assert_eq!(h.until, Some(t0 + Duration::from_secs(40)));
        h.told();
        assert_eq!(h.rest(), "listening");
    }
}
