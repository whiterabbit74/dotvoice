//! Голосовые движки. Каждый получает микрофон 16 kHz и отдаёт динамик 48 kHz.
//! [`run_call`] выбирает движок, проверяет лимит трат и переходит на запасной,
//! если основной не поднялся.

pub mod chatgpt;
pub mod gemini;
pub mod grok_bot;
pub mod mock;
pub mod openai_rt;
pub mod pipeline;
pub mod providers;

use crate::config::{Config, EngineKind};
use crate::ha::HomeAssistant;
use crate::notice::{self, Notice};
use crate::proto::ServerMsg;
use crate::runtime::Runtime;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{mpsc, watch};

/// Команды от контроллера движку во время звонка.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Interrupt,
    /// Динамик играет ответ (вместе с хвостом эха в комнате): микрофон сейчас
    /// слышит саму колонку. Конвейер без перебивания эти кадры не слушает.
    /// `echo_rms` — сколько своего звука сейчас ожидается в микрофоне
    /// (после эхоподавления Echo): порог перебивания считается от него.
    Speaker { playing: bool, echo_rms: f32 },
}

pub struct EngineIo {
    /// PCM 16 kHz mono от Echo.
    pub mic_rx: mpsc::Receiver<Vec<i16>>,
    /// PCM 48 kHz mono в Echo.
    pub spk_tx: mpsc::Sender<Vec<i16>>,
    /// События для контроллера.
    pub evt_tx: mpsc::Sender<ServerMsg>,
    pub cmd_rx: mpsc::Receiver<Command>,
    /// true = звонок надо закончить.
    pub stop_rx: watch::Receiver<bool>,
}

/// Просьба «позвони dots»: кто продолжит этот звонок, когда текущий движок
/// договорит. Общая для инструментов движка и `run_call`.
#[derive(Clone, Default)]
pub struct Handoff(Arc<std::sync::Mutex<Option<EngineKind>>>);

impl Handoff {
    pub fn set(&self, kind: EngineKind) {
        *self.0.lock().unwrap() = Some(kind);
    }
    pub fn pending(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }
    pub fn take(&self) -> Option<EngineKind> {
        self.0.lock().unwrap().take()
    }
}

/// Сколько тишины терпит звонок в Dots, если [assistant] follow_up про него
/// молчит: это разговор, а не команда, и Dot может подолгу думать.
const HANDOFF_SILENCE_S: u32 = 60;

#[derive(Clone)]
pub struct CallParams {
    pub device_id: String,
    pub voice: Option<String>,
    pub language: Option<String>,
    /// Как начался ход: "wake", "button", "" (неизвестно).
    pub trigger: String,
    /// owwModel колонки, если ход начат словом.
    pub wake_model: Option<String>,
    pub rt: Arc<Runtime>,
    pub handoff: Handoff,
}

impl CallParams {
    pub fn new(rt: Arc<Runtime>, device_id: &str) -> Self {
        Self {
            device_id: device_id.to_string(),
            voice: None,
            language: None,
            trigger: String::new(),
            wake_model: None,
            rt,
            handoff: Handoff::default(),
        }
    }
}

/// Собранный из конфига движок. Дёшево клонируется на каждый звонок.
#[derive(Clone)]
pub enum Engine {
    Mock,
    ChatGpt(Arc<chatgpt::ChatGptConfig>),
    Realtime(Arc<openai_rt::RealtimeConfig>),
    Pipeline(Arc<pipeline::PipelineConfig>),
    Gemini(Arc<gemini::GeminiConfig>),
    GrokBot(Arc<grok_bot::GrokBotConfig>),
}

impl Engine {
    /// Основной движок конфига.
    pub fn from_config(c: &Config) -> anyhow::Result<Self> {
        let lang = c
            .home_assistant
            .language
            .clone()
            .unwrap_or_else(|| c.default_language());
        let ha = HomeAssistant::from_config(&c.home_assistant, &lang)?;
        Self::build(c, c.engine, ha)
    }

    pub fn build(c: &Config, kind: EngineKind, ha: Option<HomeAssistant>) -> anyhow::Result<Self> {
        Ok(match kind {
            EngineKind::Mock => Engine::Mock,
            EngineKind::Chatgpt | EngineKind::ChatgptDot => {
                let auth_path = c
                    .chatgpt
                    .auth_file
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!(crate::tr!(
                        "[chatgpt] auth_file не задан",
                        "[chatgpt] auth_file is not set"
                    )))?;
                if kind == EngineKind::ChatgptDot && c.chatgpt.dot_id.is_none() {
                    anyhow::bail!(crate::tr!(
                        "[chatgpt] dot_id не задан",
                        "[chatgpt] dot_id is not set"
                    ));
                }
                // Проверяем файл сразу, чтобы не узнать об ошибке на первом звонке.
                crate::auth::Auth::load(c.chatgpt.auth_kind, &auth_path)?;
                Engine::ChatGpt(Arc::new(chatgpt::ChatGptConfig {
                    auth_kind: c.chatgpt.auth_kind,
                    auth_path,
                    session: c.session_options(),
                    stun: c.chatgpt.stun.clone(),
                    dot_id: if kind == EngineKind::ChatgptDot {
                        c.chatgpt.dot_id.clone()
                    } else {
                        None
                    },
                }))
            }
            EngineKind::OpenaiRealtime => Engine::Realtime(Arc::new(openai_rt::RealtimeConfig {
                section: c.openai_realtime.clone(),
                language: c.language.clone(),
                ha,
                api_key: None,
            })),
            EngineKind::Pipeline => Engine::Pipeline(Arc::new(pipeline::PipelineConfig {
                section: c.pipeline.clone(),
                language: c.language.clone(),
                ha,
            })),
            EngineKind::GeminiLive => Engine::Gemini(Arc::new(gemini::GeminiConfig {
                section: c.gemini_live.clone(),
                api_key: None,
            })),
            EngineKind::GrokBot => {
                Engine::GrokBot(Arc::new(grok_bot::GrokBotConfig::new(&c.grok_bot)?))
            }
        })
    }

    pub fn kind(&self) -> EngineKind {
        match self {
            Engine::Mock => EngineKind::Mock,
            Engine::ChatGpt(c) if c.dot_id.is_some() => EngineKind::ChatgptDot,
            Engine::ChatGpt(_) => EngineKind::Chatgpt,
            Engine::Realtime(_) => EngineKind::OpenaiRealtime,
            Engine::Pipeline(_) => EngineKind::Pipeline,
            Engine::Gemini(_) => EngineKind::GeminiLive,
            Engine::GrokBot(_) => EngineKind::GrokBot,
        }
    }

    pub fn name(&self) -> &'static str {
        self.kind().as_str()
    }

    pub async fn run(self, params: CallParams, io: &mut EngineIo) -> anyhow::Result<()> {
        match self {
            Engine::Mock => mock::run(params, io).await,
            Engine::ChatGpt(c) => chatgpt::run(c, params, io).await,
            Engine::Realtime(c) => openai_rt::run(c, params, io).await,
            Engine::Pipeline(c) => pipeline::run(c, params, io).await,
            Engine::Gemini(c) => gemini::run(c, params, io).await,
            Engine::GrokBot(c) => grok_bot::run(c, params, io).await,
        }
    }
}

/// Каналы движка и концы для вызывающей стороны.
pub struct CallChannels {
    pub mic_tx: mpsc::Sender<Vec<i16>>,
    pub spk_rx: mpsc::Receiver<Vec<i16>>,
    pub evt_rx: mpsc::Receiver<ServerMsg>,
    pub evt_tx: mpsc::Sender<ServerMsg>,
    pub cmd_tx: mpsc::Sender<Command>,
    pub stop_tx: watch::Sender<bool>,
}

pub fn channels() -> (EngineIo, CallChannels) {
    // 256 кадров ≈ 8 с речи: не теряем начало фразы, пока поднимается WS движка.
    let (mic_tx, mic_rx) = mpsc::channel::<Vec<i16>>(256);
    let (spk_tx, spk_rx) = mpsc::channel::<Vec<i16>>(256);
    let (evt_tx, evt_rx) = mpsc::channel::<ServerMsg>(64);
    let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(8);
    let (stop_tx, stop_rx) = watch::channel(false);
    (
        EngineIo {
            mic_rx,
            spk_tx,
            evt_tx: evt_tx.clone(),
            cmd_rx,
            stop_rx,
        },
        CallChannels {
            mic_tx,
            spk_rx,
            evt_rx,
            evt_tx,
            cmd_tx,
            stop_tx,
        },
    )
}

/// Похоже ли на истёкшую сессию / отказ в доступе (тогда движок «упал»
/// надолго, а не на один звонок).
pub fn is_auth_error(msg: &str) -> bool {
    let m = msg.to_lowercase();
    [
        "401",
        "403",
        "unauthorized",
        "forbidden",
        "expired",
        "cloudflare",
        "invalid api key",
        "refresh",
    ]
    .iter()
    .any(|k| m.contains(k))
}

/// Исчерпан лимит у провайдера (тогда переходим на запасную даже посреди
/// разговора).
pub fn is_quota_error(msg: &str) -> bool {
    let m = msg.to_lowercase();
    [
        "429",
        "insufficient_quota",
        "quota",
        "rate limit",
        "rate_limit",
        "resource_exhausted",
        "лимит трат",
        "spending limit",
    ]
    .iter()
    .any(|k| m.contains(k))
}

/// Ошибка движка, после которой звонок переходит на запасную связку, даже
/// если движок уже был готов (конвейер: первый ход не удался).
#[derive(Debug)]
pub struct Failover(pub String);

impl std::fmt::Display for Failover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failover {}

/// Один звонок: выбор движка, лимит трат, запасные движки.
pub async fn run_call(params: CallParams, mut io: EngineIo) {
    let rt = Arc::clone(&params.rt);
    let real_evt = io.evt_tx.clone();
    let lang = rt.lang2();
    let primary = rt.select_slot(
        &params.device_id,
        &params.trigger,
        params.wake_model.as_deref(),
    );
    let chain = rt.chain_slots(primary);
    let budget_hit = rt.budget.exceeded();
    let mut tried_any = false;
    let mut last_err = crate::tr!("нет движков", "no engines");
    // Последний упавший успел поговорить: тогда «ничего не работает» не говорим.
    let mut talked = false;

    let mut prev: Option<crate::runtime::Slot> = None;
    for (i, slot) in chain.iter().copied().enumerate() {
        let Some(kind) = rt.slot_kind(slot) else {
            continue;
        };
        if budget_hit.is_some() && rt.budget.is_paid(kind, &rt.cfg) {
            tracing::info!(
                engine = kind.as_str(),
                "{}",
                crate::tr!(
                    "лимит трат: платный движок пропущен",
                    "spending limit: paid engine skipped"
                )
            );
            if prev.is_none() {
                prev = Some(slot);
                last_err = crate::tr!("лимит трат", "spending limit");
            }
            continue;
        }
        let engine = match rt.engine_for(slot) {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(
                    engine = kind.as_str(),
                    "{}",
                    crate::tr!("движок не собирается: {e:#}", "the engine does not build: {e:#}")
                );
                last_err = format!("{e:#}");
                rt.log_error(&rt.slot_label(slot), &last_err);
                rt.mark_down_slot(slot, &last_err);
                prev.get_or_insert(slot);
                continue;
            }
        };
        if let Some(p) = prev.take() {
            rt.note_switch(p, slot, &last_err);
        }
        if tried_any {
            let n = if is_auth_error(&last_err) {
                Notice::SessionExpired
            } else {
                Notice::Fallback
            };
            notice::say(&rt, n, &lang, &io.spk_tx).await;
        }
        tried_any = true;

        let follow_up = (rt.follow_up_s(kind), rt.follow_up_question_s(kind));
        let (res, ready) = run_watched(engine, &params, &mut io, &real_evt, follow_up).await;
        match res {
            Ok(()) => {
                rt.mark_up_slot(slot);
                let next = params.handoff.take();
                if let Some(kind) = next
                    && !*io.stop_rx.borrow()
                {
                    run_handoff(kind, &params, &mut io, &real_evt).await;
                }
                return;
            }
            Err(e) => {
                if *io.stop_rx.borrow() {
                    // Трубку положили, пока движок поднимался: это не сбой
                    // движка — не помечать упавшим, не слать уведомление и не
                    // говорить «не получилось».
                    tracing::info!(
                        engine = kind.as_str(),
                        "{}",
                        crate::tr!(
                            "движок остановлен вместе со звонком: {e:#}",
                            "the engine stopped together with the call: {e:#}"
                        )
                    );
                    talked = true;
                    break;
                }
                last_err = format!("{e:#}");
                tracing::warn!(
                    engine = kind.as_str(),
                    "{}",
                    crate::tr!("движок упал: {last_err}", "the engine failed: {last_err}")
                );
                rt.log_error(&rt.slot_label(slot), &last_err);
                // Посреди разговора на запасную — только если ход так и не
                // удался (Failover) или кончился лимит у провайдера.
                let failover = e.downcast_ref::<Failover>().is_some() || is_quota_error(&last_err);
                let after_ready = ready && !failover;
                talked = after_ready;
                if !after_ready || is_auth_error(&last_err) {
                    rt.mark_down_slot(slot, &last_err);
                    prev = Some(slot);
                    rt.notify(
                        &format!("down:{}", kind.as_str()),
                        &crate::tr!("Колонка: движок недоступен", "Speaker: engine unavailable"),
                        &crate::tr!(
                            "{} не отвечает: {}",
                            "{} is not answering: {}",
                            kind.as_str(),
                            short(&last_err)
                        ),
                    );
                }
                let _ = real_evt
                    .send(ServerMsg::Error {
                        message: last_err.clone(),
                    })
                    .await;
                if after_ready || i + 1 == chain.len() || *io.stop_rx.borrow() {
                    break;
                }
            }
        }
    }

    let reason = if !tried_any && budget_hit.is_some() {
        notice::say(&rt, Notice::Budget, &lang, &io.spk_tx).await;
        rt.notify(
            "budget",
            &crate::tr!("Колонка: лимит трат", "Speaker: spending limit"),
            &crate::tr!(
                "Лимит трат на платные API исчерпан.",
                "The spending limit for paid APIs is reached."
            ),
        );
        "budget"
    } else {
        if !talked {
            notice::say(&rt, Notice::Failed, &lang, &io.spk_tx).await;
        }
        "error"
    };
    let _ = real_evt
        .send(ServerMsg::End {
            reason: reason.into(),
        })
        .await;
}

/// Запустить движок и переслать его события колонке. Второе значение — дошёл
/// ли он до Ready. `follow_up` — окно тишины: обычное и после вопроса.
async fn run_watched(
    engine: Engine,
    params: &CallParams,
    io: &mut EngineIo,
    real_evt: &mpsc::Sender<ServerMsg>,
    follow_up: (u32, u32),
) -> (anyhow::Result<()>, bool) {
    // Подменяем канал событий, чтобы видеть, дошло ли до Ready.
    let (tx, mut rx) = mpsc::channel::<ServerMsg>(64);
    io.evt_tx = tx;
    let ready = Arc::new(AtomicBool::new(false));
    let fwd = {
        let ready = Arc::clone(&ready);
        let real = real_evt.clone();
        let handoff = params.handoff.clone();
        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                // Звонок продолжит другой движок: трубку не класть.
                if matches!(m, ServerMsg::End { .. }) && handoff.pending() {
                    continue;
                }
                let is_ready = matches!(m, ServerMsg::Ready { .. });
                if is_ready {
                    ready.store(true, Ordering::SeqCst);
                }
                if real.send(m).await.is_err() {
                    break;
                }
                if is_ready {
                    let _ = real
                        .send(ServerMsg::FollowUp {
                            seconds: follow_up.0,
                            question: follow_up.1,
                        })
                        .await;
                    // ChatGPT может не прислать своё состояние сразу.
                    let _ = real
                        .send(ServerMsg::State {
                            state: "listening".into(),
                        })
                        .await;
                }
            }
        })
    };
    let res = engine.run(params.clone(), io).await;
    io.evt_tx = real_evt.clone();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), fwd).await;
    (res, ready.load(Ordering::SeqCst))
}

/// «Позвони dots»: тот же звонок ведёт `kind`. Не вышло — сигнал о сбое и
/// конец звонка: запасной движок тут не нужен, просили именно этот.
async fn run_handoff(
    kind: EngineKind,
    params: &CallParams,
    io: &mut EngineIo,
    real_evt: &mpsc::Sender<ServerMsg>,
) {
    let rt = &params.rt;
    let slot = crate::runtime::Slot::Kind(kind);
    tracing::info!(
        engine = kind.as_str(),
        "{}",
        crate::tr!("звонок передан другому движку", "the call is handed over to another engine")
    );
    // Пока соединяемся, окно тишины прежнего движка не должно закрыть звонок.
    let state = |s: &str| ServerMsg::State { state: s.into() };
    let _ = real_evt.send(state("thinking")).await;
    // Хвост прежнего разговора новому движку не нужен.
    while io.mic_rx.try_recv().is_ok() {}
    let silence = rt
        .cfg
        .assistant
        .follow_up
        .get(kind.as_str())
        .copied()
        .unwrap_or(HANDOFF_SILENCE_S);
    let (res, ready) = match rt.engine_for(slot) {
        Ok(e) => run_watched(e, params, io, real_evt, (silence, silence)).await,
        Err(e) => (Err(e), false),
    };
    let Err(e) = res else {
        rt.mark_up_slot(slot);
        return;
    };
    if *io.stop_rx.borrow() {
        return;
    }
    let msg = format!("{e:#}");
    rt.log_error(&rt.slot_label(slot), &msg);
    let _ = real_evt.send(ServerMsg::Error { message: msg }).await;
    if !ready {
        notice::say(rt, Notice::Failed, &rt.lang2(), &io.spk_tx).await;
    }
    let _ = real_evt
        .send(ServerMsg::End {
            reason: "error".into(),
        })
        .await;
}

fn short(s: &str) -> String {
    s.chars().take(160).collect()
}

/// Запустить звонок в фоне.
pub fn spawn(params: CallParams, io: EngineIo) -> tokio::task::JoinHandle<()> {
    tokio::spawn(run_call(params, io))
}
