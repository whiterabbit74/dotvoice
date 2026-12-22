//! Конвейер STT -> LLM -> TTS. Любая комбинация провайдеров из конфига.
//!
//! Ход: VAD по уровню находит фразу -> STT -> LLM (поток, инструмент
//! home_assistant) -> фразы по одной в TTS -> динамик. Перебивание голосом —
//! только при `barge_in = true` (нужен AEC на Echo), кнопкой — всегда.
//! Перед LLM фраза проверяется на локальные команды (таймер, громкость,
//! «запомни»): они выполняются сразу, без LLM. language = "auto" —
//! язык каждой фразы определяется по распознанному тексту.

use super::providers::{self, LlmEvent, SentenceSplitter};
use super::{CallParams, Command, EngineIo};
use crate::budget::{Use, llm_service, svc};
use crate::config::{LlmProvider, PipelineSection, secret_opt};
use crate::ha::HomeAssistant;
use crate::journal::Draft;
use crate::notice::{self, Notice};
use crate::proto::{MIC_RATE, ServerMsg};
use crate::runtime::Runtime;
use crate::tools::Toolbox;
use crate::{echo, lang};
use anyhow::Result;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

pub struct PipelineConfig {
    pub section: PipelineSection,
    pub language: String,
    pub ha: Option<HomeAssistant>,
}

/// Предел проверки фразы поверх ответа (распознавание кандидата).
const CAND_CHECK_TIMEOUT: Duration = Duration::from_secs(10);
const PREROLL_MS: usize = 300;
const BARGE_MS: u32 = 300;
/// Короче — щелчок. «Стоп» хозяина — 100–120 мс громкого (записи 21.12.2026).
const WORD_MIN_SPEECH_MS: u32 = 100;
/// И звучит слово слитно: у «стоп» 100–120 мс подряд, у щелчков эха и стука
/// не больше 40, сколько бы их ни набралось.
const WORD_MIN_RUN_MS: u32 = 80;
/// Блок VAD: 20 мс при 16 кГц.
const VAD_BLOCK: usize = 320;
/// Раундов модели на одну фразу: вызовы инструментов и pause_turn Claude.
const MAX_TOOL_ROUNDS: usize = 4;

struct TurnResult {
    user: String,
    assistant: String,
}

/// Фразы, сказанные колонкой, пока динамик занят.
type Spoken = Arc<std::sync::Mutex<Vec<String>>>;

/// Фраза, начатая поверх ответа или пока ход думает.
struct Candidate {
    audio: Vec<i16>,
    speech_ms: u32,
    silence_ms: u32,
    /// Во сколько раз громкие кадры громче ожидаемого эха.
    margins: Vec<f32>,
    /// Намного громче эха: человек, даже если слова совпали с ответом.
    strong: bool,
}

struct TurnInput<'a> {
    cfg: &'a Arc<PipelineConfig>,
    rt: &'a Arc<Runtime>,
    toolbox: &'a Arc<Toolbox>,
    http: &'a reqwest::Client,
    language: &'a str,
    history: &'a [Value],
    spoken: &'a Spoken,
    evt: &'a mpsc::Sender<ServerMsg>,
    spk: &'a mpsc::Sender<Vec<i16>>,
}

/// Запустить ход. `heard` — фраза уже распознана (проверка кандидата).
/// `only_dismiss` — кусок короткий: слушаться, только если это «стоп», иначе
/// промолчать, как будто его не было.
async fn spawn_turn(
    i: TurnInput<'_>,
    audio: Vec<i16>,
    heard: Option<String>,
    only_dismiss: bool,
    done: mpsc::Sender<Result<Option<TurnResult>, String>>,
) -> JoinHandle<()> {
    if !only_dismiss {
        let _ = i.evt.send(state("thinking")).await;
    }
    let t = Turn {
        cfg: Arc::clone(i.cfg),
        rt: Arc::clone(i.rt),
        toolbox: Arc::clone(i.toolbox),
        http: i.http.clone(),
        language: i.language.to_string(),
        history: i.history.to_vec(),
        audio,
        heard,
        only_dismiss,
        spoken: Arc::clone(i.spoken),
        spk: i.spk.clone(),
        evt: i.evt.clone(),
    };
    tokio::spawn(async move {
        let evt = t.evt.clone();
        let r = match run_turn(t).await {
            Ok(r) => Ok(r),
            Err(e) => {
                let msg = format!("{e:#}");
                tracing::warn!("turn: {msg}");
                let _ = evt
                    .send(ServerMsg::Error {
                        message: msg.clone(),
                    })
                    .await;
                Err(msg)
            }
        };
        let _ = done.send(r).await;
    })
}

pub async fn run(cfg: Arc<PipelineConfig>, params: CallParams, io: &mut EngineIo) -> Result<()> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(8))
        .build()?;
    // "" = определять язык по каждой фразе.
    let language = match params.language.clone() {
        Some(l) => l,
        None if cfg.language == "auto" => String::new(),
        None => cfg.language.clone(),
    };
    let rt = Arc::clone(&params.rt);
    let llm = &cfg.section.llm;
    let toolbox = Arc::new(
        Toolbox::new(Arc::clone(&rt), &params.device_id, llm.home_assistant_tool)
            .with_web_search(llm.web_search && !llm.native_search())
            .with_handoff(&params.handoff),
    );
    let p = &cfg.section;
    // Нет ключа — сразу на запасную, а не «извините» на каждый ход.
    preflight(p)?;
    let _ = io
        .evt_tx
        .send(ServerMsg::Ready {
            engine: "pipeline".into(),
        })
        .await;
    let _ = io.evt_tx.send(state("listening")).await;

    let preroll_max = MIC_RATE as usize * PREROLL_MS / 1000;
    let max_utt = MIC_RATE as usize * p.max_utterance_s as usize;
    let mut preroll: Vec<i16> = Vec::new();
    let mut utt: Vec<i16> = Vec::new();
    let mut in_speech = false;
    let mut speech_ms = 0u32;
    // Громкое подряд: сейчас и самое длинное за фразу.
    let mut run_ms = 0u32;
    let mut best_run_ms = 0u32;
    let mut silence_ms = 0u32;
    let mut history: Vec<Value> = Vec::new();
    let mut turn: Option<JoinHandle<()>> = None;
    let (done_tx, mut done_rx) = mpsc::channel::<Result<Option<TurnResult>, String>>(4);
    let mut end_reason = "client_request".to_string();
    // Ход ещё ни разу не удался / сколько подряд не удалось: тогда звонок
    // уходит на запасную связку.
    let mut answered = false;
    // Человек уже сказал что-то внятное: дальше короткое — только отбой.
    let mut talked = false;
    let mut fails = 0u32;
    // Динамик доигрывает слышимый ответ, и сколько эха ждать в микрофоне
    // (Command::Speaker от edge, docs/plan-echo-noise.md).
    let mut speaker_busy = false;
    let mut echo_rms = 0.0f32;
    // Что колонка сказала, пока динамик занят: для отсева эха по тексту.
    let spoken: Spoken = Arc::default();
    let mut floor = echo::NoiseFloor::new(p.vad_rms);
    let mut hp = echo::HighPass::default();
    // Кандидат в реплику, пока колонка занята (думает или говорит):
    // громче эха BARGE_MS подряд. Проверяется распознаванием (checking).
    let mut cand: Option<Candidate> = None;
    let mut cand_run_ms = 0u32;
    let mut checking = false;
    // Задача проверки кандидата: отменяется вместе со звонком (иначе платный
    // запрос STT уходит и после того, как положили трубку).
    let mut _check: Option<AbortOnDrop<()>> = None;
    let mut ducked = false;
    let (cand_tx, mut cand_rx) = mpsc::channel::<(Candidate, Result<String, String>)>(2);
    // Человек сказал фразу поверх ответа без перебивания: ответить после.
    let mut pending: Option<(Vec<i16>, String)> = None;
    // Диагностика: самый громкий кадр за звонок и число фраз, чтобы по логу
    // было видно, почему звонок кончился без хода (тихо или слишком коротко).
    let mut sess_peak = 0.0f32;
    let mut seg_peak = 0.0f32;
    let mut segments = 0u32;

    loop {
        if turn.is_none()
            && !speaker_busy
            && let Some((audio, heard)) = pending.take()
        {
            turn = Some(
                spawn_turn(
                    TurnInput {
                        cfg: &cfg,
                        rt: &rt,
                        toolbox: &toolbox,
                        http: &http,
                        language: &language,
                        history: &history,
                        spoken: &spoken,
                        evt: &io.evt_tx,
                        spk: &io.spk_tx,
                    },
                    audio,
                    Some(heard),
                    false,
                    done_tx.clone(),
                )
                .await,
            );
        }
        tokio::select! {
            changed = io.stop_rx.changed() => {
                if changed.is_err() || *io.stop_rx.borrow() { break; }
            }
            Some(cmd) = io.cmd_rx.recv() => match cmd {
                Command::Interrupt => {
                    if let Some(t) = turn.take() {
                        t.abort();
                        let _ = io.evt_tx.send(ServerMsg::Interrupt).await;
                        let _ = io.evt_tx.send(state("listening")).await;
                    }
                }
                Command::Speaker { playing, echo_rms: e } => {
                    speaker_busy = playing;
                    echo_rms = if playing { e } else { 0.0 };
                    if !playing && turn.is_none() {
                        spoken.lock().unwrap().clear();
                    }
                }
            },
            Some((c, res)) = cand_rx.recv() => {
                checking = false;
                let text = res.unwrap_or_else(|e| {
                    tracing::warn!("{}", crate::tr!("stt кандидата: {e}", "candidate stt: {e}"));
                    String::new()
                });
                let said = spoken.lock().unwrap().clone();
                let echo_like = text.trim().is_empty()
                    || echo::is_verbatim_echo(&text, &said)
                    || (!c.strong && echo::is_echo_text(&text, &said));
                if ducked {
                    ducked = false;
                    let _ = io.evt_tx.send(ServerMsg::SpeakerDuck { on: false }).await;
                }
                if echo_like {
                    tracing::info!(
                        heard = %text,
                        strong = c.strong,
                        "{}",
                        crate::tr!("эхо или пусто: не отвечаю", "echo or empty: not answering")
                    );
                    let mut d = Draft::new(Arc::clone(&rt.journal), "pipeline", c.audio, MIC_RATE);
                    d.entry.heard = text;
                    d.finish("echo");
                    let busy = turn.is_some() || speaker_busy;
                    let _ = io.evt_tx.send(state(if busy { "speaking" } else { "listening" })).await;
                    continue;
                }
                tracing::info!(
                    heard = %text,
                    barge_in = p.barge_in,
                    "{}",
                    crate::tr!("фраза поверх ответа", "phrase over the answer")
                );
                if p.barge_in {
                    if let Some(t) = turn.take() { t.abort(); }
                    speaker_busy = false;
                    let _ = io.evt_tx.send(ServerMsg::Interrupt).await;
                }
                pending = Some((c.audio, text));
            }
            Some(res) = done_rx.recv() => {
                turn = None;
                let res = match res {
                    Ok(r) => {
                        answered = true;
                        fails = 0;
                        r
                    }
                    Err(msg) => {
                        fails += 1;
                        let limit = msg.contains("лимит трат") || msg.contains("spending limit");
                        if !answered || fails >= 2 || limit {
                            if let Some(t) = turn.take() { t.abort(); }
                            return Err(super::Failover(msg).into());
                        }
                        let (rt2, spk) = (Arc::clone(&rt), io.spk_tx.clone());
                        tokio::spawn(async move {
                            let l = rt2.lang2();
                            notice::say(&rt2, Notice::TurnFailed, &l, &spk).await;
                        });
                        rt.notify(
                            "pipeline_turn",
                            &crate::tr!("Колонка: ошибка конвейера", "Speaker: pipeline error"),
                            &msg.chars().take(160).collect::<String>(),
                        );
                        None
                    }
                };
                talked |= res.is_some();
                if let Some(r) = &res {
                    let _ = io
                        .evt_tx
                        .send(ServerMsg::Turn {
                            question: crate::proto::asks_question(&r.assistant),
                        })
                        .await;
                }
                if let Some(r) = res {
                    history.push(json!({"role": "user", "content": r.user}));
                    if !r.assistant.is_empty() {
                        history.push(json!({"role": "assistant", "content": r.assistant}));
                    }
                    let keep = p.llm.history_messages;
                    if history.len() > keep {
                        let cut = history.len() - keep;
                        history.drain(..cut);
                    }
                }
                // Локальная команда или запуск музыки: ответ уже в динамике,
                // кладём трубку без окна follow_up.
                if toolbox.take_end_after_reply() {
                    end_reason = "command_done".into();
                    break;
                }
                if !checking && cand.is_none() && pending.is_none() {
                    let _ = io.evt_tx.send(state("listening")).await;
                }
            }
            frame = io.mic_rx.recv() => {
                let Some(frame) = frame else { end_reason = "mic_closed".into(); break };
                let ms = (frame.len() as u32 * 1000) / MIC_RATE;
                // Уровень без гула ниже ~100 Гц (вытяжка и сеть не держат VAD),
                // по блокам 20 мс: короткий щелчок эха не засчитывается как
                // целый кусок речи (кадры Echo бывают длиннее 20 мс).
                let subs: Vec<f32> = frame.chunks(VAD_BLOCK).map(|c| hp.rms(c)).collect();
                let lvl = subs.iter().copied().fold(0.0f32, f32::max);
                let loud_ms = |thr: f32| {
                    frame
                        .chunks(VAD_BLOCK)
                        .zip(&subs)
                        .filter(|(_, l)| **l >= thr)
                        .map(|(c, _)| c.len() as u32 * 1000 / MIC_RATE)
                        .sum::<u32>()
                };
                // Колонка занята: ход готовит ответ, динамик его играет или
                // проверяется прошлая фраза. Микрофон слышит и колонку: фраза
                // человека — только то, что громче ожидаемого эха.
                if turn.is_some() || speaker_busy || cand.is_some() || checking {
                    in_speech = false;
                    utt.clear();
                    if checking || pending.is_some() { continue; }
                    let thr = floor.threshold(p.vad_rms).max(echo_rms * echo::BARGE_MARGIN);
                    let lms = loud_ms(thr);
                    let loud = lms * 2 >= ms;
                    let Some(c) = cand.as_mut() else {
                        cand_run_ms = if loud { cand_run_ms + ms } else { 0 };
                        preroll.extend_from_slice(&frame);
                        trim_front(&mut preroll, preroll_max + MIC_RATE as usize * BARGE_MS as usize / 1000);
                        if cand_run_ms >= BARGE_MS {
                            cand = Some(Candidate {
                                audio: std::mem::take(&mut preroll),
                                speech_ms: cand_run_ms,
                                silence_ms: 0,
                                margins: Vec::new(),
                                strong: false,
                            });
                            cand_run_ms = 0;
                            if speaker_busy {
                                ducked = true;
                                let _ = io.evt_tx.send(ServerMsg::SpeakerDuck { on: true }).await;
                            }
                        }
                        continue;
                    };
                    c.audio.extend_from_slice(&frame);
                    if loud {
                        c.speech_ms += lms;
                        c.silence_ms = 0;
                        c.margins.push(lvl / echo_rms.max(1e-4));
                    } else {
                        c.silence_ms += ms;
                    }
                    if c.silence_ms >= p.silence_ms || c.audio.len() >= max_utt {
                        let mut c = cand.take().unwrap();
                        c.margins.sort_by(|a, b| a.total_cmp(b));
                        let median = c.margins.get(c.margins.len() / 2).copied().unwrap_or(0.0);
                        c.strong = echo_rms < 0.0005 || median >= echo::STRONG_MARGIN;
                        checking = true;
                        // Ход не закрывать, пока фраза проверяется.
                        let _ = io.evt_tx.send(state("checking")).await;
                        let tx = cand_tx.clone();
                        let (cfg2, rt2, http2, lang2) =
                            (Arc::clone(&cfg), Arc::clone(&rt), http.clone(), language.clone());
                        _check = Some(AbortOnDrop(tokio::spawn(async move {
                            // Пока идёт проверка, микрофон не слушается: медленный
                            // STT не должен держать колонку глухой до минуты.
                            let r = match tokio::time::timeout(
                                CAND_CHECK_TIMEOUT,
                                stt_text(&cfg2, &rt2, &http2, &lang2, &c.audio),
                            )
                            .await
                            {
                                Ok(r) => r.map_err(|e| format!("{e:#}")),
                                Err(_) => Err(crate::tr!(
                                    "нет ответа за 10 с",
                                    "no answer within 10 s"
                                )),
                            };
                            let _ = tx.send((c, r)).await;
                        })));
                    }
                    continue;
                }
                let thr = floor.threshold(p.vad_rms);
                let lms = loud_ms(thr);
                let loud = lms > 0;
                if !in_speech { best_run_ms = 0; }
                for l in &subs {
                    run_ms = if *l >= thr { run_ms + 20 } else { 0 };
                    best_run_ms = best_run_ms.max(run_ms);
                }
                sess_peak = sess_peak.max(lvl);
                if !in_speech {
                    if !loud { floor.update(lvl); }
                    preroll.extend_from_slice(&frame);
                    trim_front(&mut preroll, preroll_max);
                    if loud {
                        in_speech = true;
                        speech_ms = lms;
                        silence_ms = 0;
                        seg_peak = lvl;
                        utt = std::mem::take(&mut preroll);
                    }
                    continue;
                }
                utt.extend_from_slice(&frame);
                seg_peak = seg_peak.max(lvl);
                if loud { speech_ms += lms; silence_ms = 0; } else { silence_ms += ms; }
                if silence_ms >= p.silence_ms || utt.len() >= max_utt {
                    in_speech = false;
                    let audio = std::mem::take(&mut utt);
                    segments += 1;
                    // Первая фраза после «Hey Jarvis» часто одно короткое слово:
                    // для неё порог ниже, распознаватель отсеет шум. Пустой
                    // кусок (хвост слова, стук) первой фразой не считается.
                    // Позже такое же короткое — эхо или шум, если это не «стоп».
                    let short = speech_ms < p.min_speech_ms
                        && (speech_ms < WORD_MIN_SPEECH_MS || best_run_ms < WORD_MIN_RUN_MS);
                    let only_dismiss = talked && speech_ms < p.min_speech_ms;
                    tracing::info!(
                        speech_ms,
                        run_ms = best_run_ms,
                        peak = seg_peak,
                        thr,
                        short,
                        only_dismiss,
                        "{}",
                        crate::tr!("vad: фраза", "vad: phrase")
                    );
                    if short {
                        let mut d = Draft::new(Arc::clone(&rt.journal), "pipeline", audio, MIC_RATE);
                        d.entry.heard = crate::tr!(
                            "(коротко: {speech_ms} мс)",
                            "(short: {speech_ms} ms)"
                        );
                        d.finish("short");
                        continue;
                    }
                    turn = Some(spawn_turn(
                        TurnInput {
                            cfg: &cfg,
                            rt: &rt,
                            toolbox: &toolbox,
                            http: &http,
                            language: &language,
                            history: &history,
                            spoken: &spoken,
                            evt: &io.evt_tx,
                            spk: &io.spk_tx,
                        },
                        audio,
                        None,
                        only_dismiss,
                        done_tx.clone(),
                    )
                    .await);
                }
            }
        }
    }
    if let Some(t) = turn.take() {
        t.abort();
    }
    tracing::info!(
        reason = %end_reason,
        answered,
        segments,
        peak = sess_peak,
        floor = floor.level(),
        thr = floor.threshold(p.vad_rms),
        "{}",
        crate::tr!("pipeline: звонок окончен", "pipeline: call ended")
    );
    let _ = io.evt_tx.send(ServerMsg::End { reason: end_reason }).await;
    Ok(())
}

/// Задача, которая отменяется вместе с владельцем (перебивание отменяет ход
/// целиком, вместе с озвучкой и запросом к LLM).
struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Ключи частей конвейера есть (у официальных адресов провайдеров).
pub fn preflight(p: &crate::config::PipelineSection) -> Result<()> {
    for k in crate::bundles::keys_of_pipeline(p) {
        if !k.present {
            anyhow::bail!("{}", k.missing_text());
        }
    }
    Ok(())
}

fn state(s: &str) -> ServerMsg {
    ServerMsg::State { state: s.into() }
}

fn trim_front(v: &mut Vec<i16>, max: usize) {
    if v.len() > max {
        let cut = v.len() - max;
        v.drain(..cut);
    }
}

struct Turn {
    cfg: Arc<PipelineConfig>,
    rt: Arc<Runtime>,
    toolbox: Arc<Toolbox>,
    http: reqwest::Client,
    /// "" = определить по фразе.
    language: String,
    history: Vec<Value>,
    audio: Vec<i16>,
    /// Уже распознано (фраза проверялась как кандидат).
    heard: Option<String>,
    /// Ответить только на отбой («стоп»).
    only_dismiss: bool,
    spoken: Spoken,
    spk: mpsc::Sender<Vec<i16>>,
    evt: mpsc::Sender<ServerMsg>,
}

/// Озвучивает фразы по очереди в отдельной задаче.
fn speaker(
    rt: &Arc<Runtime>,
    http: &reqwest::Client,
    tts: crate::config::TtsSection,
    lang: String,
    spk: mpsc::Sender<Vec<i16>>,
    evt: mpsc::Sender<ServerMsg>,
    spoken: Spoken,
) -> (mpsc::Sender<String>, AbortOnDrop<()>) {
    let (say_tx, mut say_rx) = mpsc::channel::<String>(16);
    let http = http.clone();
    let rt = Arc::clone(rt);
    let task = tokio::spawn(async move {
        let mut first = true;
        // Теги интонации: max_tags_per_reply на весь ответ (по умолчанию без лимита).
        let mut tags_left = tts.max_tags_per_reply.unwrap_or(usize::MAX);
        while let Some(sentence) = say_rx.recv().await {
            let sentence = providers::limit_tags(&sentence, &mut tags_left);
            spoken.lock().unwrap().push(sentence.clone());
            if first {
                first = false;
                let _ = evt.send(state("speaking")).await;
            }
            match providers::speak(&http, &tts, &lang, &sentence, &spk).await {
                Ok(()) => {
                    rt.budget.charge_use(Use::Tts {
                        service: svc(&tts.provider),
                        model: tts.model.clone(),
                        chars: sentence.chars().count() as u64,
                    });
                }
                Err(e) => {
                    tracing::warn!("tts: {e:#}");
                    let _ = evt
                        .send(ServerMsg::Error {
                            message: format!("{e:#}"),
                        })
                        .await;
                }
            }
        }
    });
    (say_tx, AbortOnDrop(task))
}

/// Подсказка распознавателю: только своя из конфига или со страницы.
/// По умолчанию её нет — каждый токен подсказки оплачивается при каждой фразе.
pub fn stt_prompt(c: &crate::config::SttSection, _language: &str, _rt: &Runtime) -> Option<String> {
    let p = c.prompt.as_deref()?.trim();
    (!p.is_empty()).then(|| p.to_string())
}

/// Убрать из распознанного пометки не-речи: «[звук уведомления]», «[стук]»,
/// «(музыка)», «♪». Если речи не осталось (меньше двух букв, как «с.»),
/// фраза пустая: ход не отвечает. 08.12.2026 колонка проснулась от шума
/// и ответила на «[стук]» и «[звук уведомления]».
pub fn strip_noise_tags(text: &str) -> String {
    // Пометка шума становится разделителем: однобуквенный обрывок слова
    // рядом с ней («с [звук уведомления]. Старт.») тоже уходит.
    const MARK: char = '\u{1}';
    let mut out = String::with_capacity(text.len());
    let mut depth = 0u32;
    for ch in text.chars() {
        match ch {
            '[' | '(' => {
                if depth == 0 {
                    out.push(' ');
                    out.push(MARK);
                    out.push(' ');
                }
                depth += 1;
            }
            ']' | ')' => depth = depth.saturating_sub(1),
            '♪' | '♫' => {
                out.push(' ');
                out.push(MARK);
                out.push(' ');
            }
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    let toks: Vec<&str> = out.split_whitespace().collect();
    let letters = |t: &str| t.chars().filter(|c| c.is_alphabetic()).count();
    let near_mark = |i: usize| {
        // Соседний токен — пометка, возможно через голую пунктуацию.
        let is_mark = |t: &str| t.starts_with(MARK);
        let punct = |t: &str| !is_mark(t) && !t.chars().any(|c| c.is_alphanumeric());
        let mut j = i + 1;
        while j < toks.len() && punct(toks[j]) { j += 1; }
        if j < toks.len() && is_mark(toks[j]) { return true; }
        let mut k = i;
        while k > 0 {
            k -= 1;
            if is_mark(toks[k]) { return true; }
            if !punct(toks[k]) { break; }
        }
        false
    };
    let kept: Vec<&str> = toks
        .iter()
        .enumerate()
        .filter(|(i, t)| {
            if t.starts_with(MARK) { return false; }
            let n = letters(t);
            !(n == 1 && near_mark(*i))
        })
        .map(|(_, t)| *t)
        .collect();
    // Пунктуация, оставшаяся от вырезанной пометки («. Старт.»), отдельным
    // токеном; без пометок текст не трогаем.
    let had_mark = toks.iter().any(|t| t.starts_with(MARK));
    let words: Vec<&str> = kept
        .into_iter()
        .filter(|t| !(had_mark && !t.chars().any(|c| c.is_alphanumeric())))
        .collect();
    let out = words.join(" ");
    if out.chars().filter(|c| c.is_alphabetic()).count() < 2 {
        String::new()
    } else {
        out
    }
}

/// Распознаватель на тишине иногда возвращает саму подсказку.
pub fn echoes_prompt(text: &str, prompt: &str) -> bool {
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| c.is_alphanumeric() || c.is_whitespace())
            .collect::<String>()
            .to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let (t, p) = (norm(text), norm(prompt));
    t.chars().count() >= 12 && p.contains(&t)
}

const ASR_NOTE: &str = "The user's lines come from speech recognition and may contain \
    errors: words that sound alike, garbled names, artists and titles, no punctuation. \
    Understand them by meaning and fix the obvious silently; if the meaning is unclear, \
    briefly ask again.";

/// Что код дописывает к промпту со страницы «Модель»: (заголовок, текст).
/// Правило языка для auto сюда не входит — оно зависит от языка хода.
pub fn prompt_extras(
    llm: &crate::config::LlmSection,
    rt: &Runtime,
    tags: Option<String>,
) -> Vec<(&'static str, String)> {
    let mut v = Vec::new();
    if llm.asr_note {
        v.push(("Ошибки распознавания", ASR_NOTE.to_string()));
    }
    if let Some(m) = rt.memory.prompt_block() {
        v.push(("Что попросили запомнить", m));
    }
    v.push(("Внешние данные", crate::tools::EXTERNAL_NOTE.to_string()));
    if let Some(r) = tags {
        v.push(("Эмоции в голосе", r));
    }
    v.extend(rt.context_parts());
    v
}

/// Текущие дата и время колонки: на «который час» модель отвечает сама,
/// без поиска в интернете.
pub fn now_note(tz: jiff::tz::TimeZone, tz_name: &str, ts: jiff::Timestamp) -> String {
    let z = ts.to_zoned_datetime(tz);
    format!(
        "It is now {} ({}), time zone {} (UTC{}). Take the time, date and day of \
         the week from here and don't look them up on the internet.",
        z.strftime("%Y-%m-%d %H:%M"),
        z.strftime("%A"),
        tz_name,
        z.strftime("%:z"),
    )
}

fn system_prompt(
    llm: &crate::config::LlmSection,
    rt: &Runtime,
    lang: &str,
    auto: bool,
    tags: Option<String>,
) -> String {
    let mut s = llm.system_prompt.clone();
    for (_, t) in prompt_extras(llm, rt, tags) {
        s.push_str("\n\n");
        s.push_str(&t);
    }
    s.push_str("\n\n");
    if auto {
        s.push_str(&lang::reply_rule(rt.languages()));
        s.push_str(&format!(" This time answer in {}.", lang::name(lang)));
    } else {
        s.push_str(&lang::answer_in(lang));
    }
    s
}

/// Ход с записью в журнал: что услышали, что сделали, что ответили.
/// Распознать фразу (с подсказкой и учётом трат).
async fn stt_text(
    cfg: &PipelineConfig,
    rt: &Arc<Runtime>,
    http: &reqwest::Client,
    language: &str,
    audio: &[i16],
) -> Result<String> {
    let p = &cfg.section;
    let mut stt = p.stt.clone();
    stt.prompt = stt_prompt(&p.stt, language, rt);
    let mut user = providers::transcribe(http_ref(http), &stt, language, audio).await?;
    if stt
        .prompt
        .as_deref()
        .is_some_and(|pr| echoes_prompt(&user, pr))
    {
        tracing::info!(
            "{}",
            crate::tr!(
                "stt: вернулась подсказка вместо речи, считаю пустым",
                "stt: got the prompt back instead of speech, treating it as empty"
            )
        );
        user.clear();
    }
    let clean = strip_noise_tags(&user);
    if clean != user {
        tracing::info!(
            raw = %user,
            heard = %clean,
            "{}",
            crate::tr!("stt: убраны пометки шума", "stt: noise marks removed")
        );
        user = clean;
    }
    rt.budget.charge_use(Use::Stt {
        service: svc(&p.stt.provider),
        model: p.stt.model.clone(),
        secs: audio.len() as f64 / MIC_RATE as f64,
    });
    Ok(user)
}

async fn run_turn(mut t: Turn) -> Result<Option<TurnResult>> {
    let audio = std::mem::take(&mut t.audio);
    let mut d = Draft::new(Arc::clone(&t.rt.journal), "pipeline", audio, MIC_RATE);
    match turn_inner(t, &mut d).await {
        Ok((r, route)) => {
            d.finish(route);
            Ok(r)
        }
        Err(e) => {
            d.fail(&format!("{e:#}"));
            Err(e)
        }
    }
}

async fn turn_inner(t: Turn, d: &mut Draft) -> Result<(Option<TurnResult>, &'static str)> {
    let Turn {
        cfg,
        rt,
        toolbox,
        http,
        language,
        history,
        audio: _,
        heard,
        only_dismiss,
        spoken,
        spk,
        evt,
    } = t;
    let p = &cfg.section;
    let budget = &rt.budget;
    if budget.exceeded().is_some() && budget.is_paid(crate::config::EngineKind::Pipeline, &rt.cfg) {
        anyhow::bail!(crate::tr!("лимит трат исчерпан", "spending limit reached"));
    }
    d.entry.stt = format!("{:?}/{}", p.stt.provider, p.stt.model).to_lowercase();
    let user = match heard {
        Some(h) => h,
        None => stt_text(&cfg, &rt, &http, &language, &d.audio).await?,
    };
    d.entry.stt_ms = d.elapsed_ms();
    d.entry.heard = user.clone();
    tracing::info!(chars = user.chars().count(), "stt done");
    if user.is_empty() {
        return Ok((None, "empty"));
    }
    if only_dismiss && toolbox.local_intent(&user) != Some(crate::intents::Intent::Dismiss) {
        return Ok((None, "short"));
    }
    // Новая реплика владельца: прочитанное в прошлых ходах уже не в счёт.
    toolbox.new_turn();
    let auto = language.is_empty();
    let lang: String = if auto {
        let fb = rt.lang2();
        lang::detect(&user, rt.languages(), &fb).to_string()
    } else {
        language
            .split(['-', '_'])
            .next()
            .unwrap_or("ru")
            .to_lowercase()
    };
    d.entry.lang = lang.clone();
    let tts = providers::tts_for_lang(&p.tts, &lang);

    // Локальная команда: без LLM.
    if let Some(intent) = toolbox.local_intent(&user) {
        tracing::info!(
            ?intent,
            "{}",
            crate::tr!("локальная команда", "local command")
        );
        d.entry.intent = Some(format!("{intent:?}"));
        let reply = toolbox.run(intent, &lang).await;
        // Команда — ответ — трубка: окно продолжения после «дальше», «тише»,
        // таймера и т. п. только ловит музыку и свой голос (жалоба 10.12).
        toolbox.end_after_reply();
        d.entry.reply = reply.clone();
        // Пустой ответ (отбой): молча, без синтеза.
        if !reply.is_empty() {
            let (say_tx, mut sp) =
                speaker(&rt, &http, tts, lang.clone(), spk, evt, Arc::clone(&spoken));
            let _ = say_tx.send(reply.clone()).await;
            drop(say_tx);
            let _ = (&mut sp.0).await;
        }
        return Ok((
            Some(TurnResult {
                user,
                assistant: reply,
            }),
            "local",
        ));
    }

    let llm = &p.llm;
    d.entry.model = llm.model();
    let anthropic = llm.provider == LlmProvider::Anthropic;
    let system = system_prompt(llm, &rt, &lang, auto, providers::tags_rule(&tts));
    let (say_tx, mut speaker_task) =
        speaker(&rt, &http, tts, lang.clone(), spk, evt, Arc::clone(&spoken));
    let mut messages = vec![];
    if !anthropic {
        messages.push(json!({"role": "system", "content": system}));
    }
    messages.extend(history);
    messages.push(json!({"role": "user", "content": user}));
    let tools = llm_tools(llm, toolbox.chat_tools());
    let key = secret_opt(&llm.key_env());
    let base = llm.base();
    let mut spoken = String::new();

    for _round in 0..MAX_TOOL_ROUNDS {
        let body = if anthropic {
            // Без temperature/top_p/top_k: новые модели Claude отвечают 400.
            // Размышление не выключаем, глубину задаёт effort.
            let mut b = json!({
                "model": llm.model(),
                "max_tokens": llm.max_tokens.unwrap_or(2000),
                "system": system,
                "messages": messages,
                "stream": true,
                "output_config": {"effort": llm.effort.as_deref().unwrap_or("low")},
            });
            if !tools.is_empty() {
                b["tools"] = json!(tools);
            }
            b
        } else {
            let mut b = json!({"model": llm.model(), "messages": messages, "stream": true});
            if let Some(t) = llm.temperature {
                b["temperature"] = json!(t);
            }
            // OpenRouter: размышляющие модели (Claude, Gemini) тратят max_tokens
            // и на размышление — с 400 токенами после поиска ответ выходил пустым.
            let openrouter = base.contains("openrouter.ai");
            if openrouter {
                b["reasoning"] = json!({"effort": llm.effort.as_deref().unwrap_or("low")});
            }
            if let Some(m) = llm.max_tokens {
                let m = if openrouter {
                    m.max(OPENROUTER_MIN_TOKENS)
                } else {
                    m
                };
                // OpenAI для новых моделей принимает только max_completion_tokens.
                let field = if base.contains("api.openai.com") {
                    "max_completion_tokens"
                } else {
                    "max_tokens"
                };
                b[field] = json!(m);
            }
            if !tools.is_empty() {
                b["tools"] = json!(tools);
            }
            if budget.cfg.enabled {
                b["stream_options"] = json!({"include_usage": true});
            }
            b
        };
        let in_chars = body["messages"].to_string().chars().count() as u64;
        let (tx, mut rx) = mpsc::channel::<LlmEvent>(64);
        let base2 = base.clone();
        let http3 = http.clone();
        let k = key.clone();
        let mut stream = AbortOnDrop(tokio::spawn(async move {
            if anthropic {
                providers::messages_stream(&http3, &base2, k.as_deref(), body, tx).await
            } else {
                providers::chat_stream(&http3, &base2, k.as_deref(), body, tx).await
            }
        }));
        let mut splitter = SentenceSplitter::default();
        let mut text = String::new();
        let mut calls = vec![];
        let mut usage = None;
        let mut searches = 0;
        let mut content = vec![];
        let mut stop = String::new();
        let mut cost: Option<(f64, f64)> = None;
        while let Some(ev) = rx.recv().await {
            match ev {
                LlmEvent::Text(t) => {
                    text.push_str(&t);
                    for s in splitter.push(&t) {
                        let _ = say_tx.send(providers::speakable(&s)).await;
                    }
                }
                LlmEvent::Done {
                    tool_calls,
                    usage: u,
                    searches: n,
                    content: c,
                    stop: st,
                    cost: cst,
                } => {
                    calls = tool_calls;
                    usage = u;
                    searches = n;
                    content = c;
                    stop = st;
                    cost = cst;
                }
            }
        }
        (&mut stream.0).await??;
        // Нет usage от сервера — грубо: 3 символа на токен.
        let (tin, tout) = usage.unwrap_or((in_chars / 3, text.chars().count() as u64 / 3));
        budget.charge_use(Use::Llm {
            service: llm_service(llm),
            model: llm.model(),
            tok_in: tin,
            tok_out: tout,
            usd: cost.map(|c| c.0),
        });
        // Цена поиска от провайдера: всё, что сверх модели.
        let search_usd = cost.map(|(m, t)| (t - m).max(0.0));
        if searches > 0 || search_usd.is_some_and(|x| x > 1e-6) {
            toolbox.mark_external();
            tracing::info!(
                searches,
                ?search_usd,
                "{}",
                crate::tr!("поиск на стороне модели", "model-side search")
            );
            budget.charge_use(Use::Search {
                service: llm_service(llm),
                count: searches.max(1),
                usd: search_usd,
            });
        }
        if text.trim().is_empty() && calls.iter().all(|c| c.name.is_empty()) {
            tracing::warn!(
                stop = %stop,
                tok_out = tout,
                "{}",
                crate::tr!("модель не дала текста", "the model gave no text")
            );
        }
        if let Some(s) = splitter.finish() {
            let _ = say_tx.send(providers::speakable(&s)).await;
        }
        spoken.push_str(&providers::strip_tags(&text));
        let calls: Vec<_> = calls.into_iter().filter(|c| !c.name.is_empty()).collect();
        if anthropic {
            if stop == "refusal" {
                tracing::warn!(
                    "{}",
                    crate::tr!("Claude отказался отвечать", "Claude refused to answer")
                );
            }
            // pause_turn: сервер прервал долгий ход с поиском — продолжить.
            if calls.is_empty() && stop != "pause_turn" {
                break;
            }
            messages.push(json!({"role": "assistant", "content": content}));
            if !calls.is_empty() {
                let mut results = vec![];
                for c in &calls {
                    d.entry.tools.push(tool_note(&c.name, &c.arguments));
                    let out = toolbox.call(&c.name, &c.arguments, &lang).await;
                    results
                        .push(json!({"type": "tool_result", "tool_use_id": c.id, "content": out}));
                }
                messages.push(json!({"role": "user", "content": results}));
            }
            continue;
        }
        if calls.is_empty() {
            break;
        }
        // Выполнить инструменты и спросить модель ещё раз.
        messages.push(json!({"role": "assistant", "content": if text.is_empty() { Value::Null } else { json!(text) },
            "tool_calls": calls.iter().map(|c| json!({"id": c.id, "type": "function",
                "function": {"name": c.name, "arguments": c.arguments}})).collect::<Vec<_>>()}));
        for c in &calls {
            d.entry.tools.push(tool_note(&c.name, &c.arguments));
            let out = toolbox.call(&c.name, &c.arguments, &lang).await;
            messages.push(json!({"role": "tool", "tool_call_id": c.id, "content": out}));
        }
    }
    drop(say_tx);
    let _ = (&mut speaker_task.0).await;
    d.entry.reply = spoken.clone();
    Ok((
        Some(TurnResult {
            user,
            assistant: spoken,
        }),
        "llm",
    ))
}

/// Нижняя граница max_tokens для OpenRouter (размышление + ответ).
pub const OPENROUTER_MIN_TOKENS: u32 = 2000;

/// Инструменты в формате провайдера плюс серверный поиск.
pub fn llm_tools(llm: &crate::config::LlmSection, chat_tools: Vec<Value>) -> Vec<Value> {
    if llm.provider == LlmProvider::Anthropic {
        let mut t: Vec<Value> = chat_tools
            .into_iter()
            .map(|t| {
                let f = &t["function"];
                json!({"name": f["name"], "description": f["description"], "input_schema": f["parameters"]})
            })
            .collect();
        if llm.web_search {
            t.push(json!({"type": "web_search_20250305", "name": "web_search",
                "max_uses": llm.search_max_uses}));
        }
        return t;
    }
    let mut t = chat_tools;
    if llm.web_search && llm.base().contains("openrouter.ai") {
        t.push(json!({"type": "openrouter:web_search", "parameters": {
            "engine": llm.search_engine, "max_results": llm.search_max_results}}));
    }
    t
}

/// Инструмент для журнала: имя и аргументы, коротко.
fn tool_note(name: &str, args: &str) -> String {
    let a: String = args.chars().take(200).collect();
    if a.is_empty() || a == "{}" {
        name.to_string()
    } else {
        format!("{name} {a}")
    }
}

fn http_ref(h: &reqwest::Client) -> &reqwest::Client {
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, SttSection};

    fn rt() -> Arc<Runtime> {
        let toml = r#"
engine = "pipeline"
[media]
builtin_radio = false
radio_catalog = false
[[media.radio]]
name = "Радио Рекорд"
url = "http://example.invalid/r.mp3"
"#;
        Runtime::in_memory(Config::parse(toml).unwrap())
    }

    #[test]
    fn stt_prompt_off_by_default() {
        let rt = rt();
        let mut c = SttSection::default();
        assert_eq!(stt_prompt(&c, "ru-RU", &rt), None);
        c.prompt = Some("  Исполнители: Карандаш ".into());
        assert_eq!(
            stt_prompt(&c, "ru", &rt).as_deref(),
            Some("Исполнители: Карандаш")
        );
        c.prompt = Some("  ".into());
        assert_eq!(stt_prompt(&c, "ru", &rt), None);
    }

    #[test]
    fn now_note_has_local_time() {
        let tz = jiff::tz::TimeZone::get("Europe/Moscow").unwrap();
        let ts: jiff::Timestamp = "2026-12-08T21:54:00Z".parse().unwrap();
        let n = now_note(tz, "Europe/Moscow", ts);
        assert!(n.contains("2026-12-09 00:54"), "{n}");
        assert!(n.contains("Wednesday") && n.contains("UTC+03:00"), "{n}");
    }

    #[test]
    fn noise_tags_are_not_speech() {
        assert_eq!(strip_noise_tags("[стук]"), "");
        assert_eq!(strip_noise_tags("[звук уведомления]"), "");
        assert_eq!(strip_noise_tags("с."), "");
        assert_eq!(strip_noise_tags("(музыка) ♪"), "");
        assert_eq!(
            strip_noise_tags("[звук уведомления] Включи Сиа."),
            "Включи Сиа."
        );
        assert_eq!(strip_noise_tags("Включи \"Карандаш. Голод\""), "Включи \"Карандаш. Голод\"");
        assert_eq!(strip_noise_tags("Stop"), "Stop");
        assert_eq!(strip_noise_tags("Да"), "Да");
        // Обрывок слова, задетый пометкой (реальный случай 08.12).
        assert_eq!(strip_noise_tags("с [звук уведомления]. Старт."), "Старт.");
        assert_eq!(strip_noise_tags("[звук уведомления] с стоп"), "стоп");
        assert_eq!(strip_noise_tags("Поставь будильник в 7 [стук]"), "Поставь будильник в 7");
        assert_eq!(strip_noise_tags("Скажи — как дела"), "Скажи — как дела");
    }

    #[test]
    fn prompt_echo_is_detected() {
        let p = "Голосовая команда умной колонке: музыка, радио, таймеры.";
        assert!(echoes_prompt("голосовая команда умной колонке", p));
        assert!(echoes_prompt(
            "Голосовая команда умной колонке: музыка, радио, таймеры.",
            p
        ));
        assert!(!echoes_prompt("включи радио", p));
        assert!(!echoes_prompt("радио", p));
    }

    #[test]
    fn asr_note_in_system_prompt() {
        let rt = rt();
        let mut llm = crate::config::LlmSection::default();
        assert!(system_prompt(&llm, &rt, "ru", false, None).contains("speech recognition"));
        llm.asr_note = false;
        assert!(!system_prompt(&llm, &rt, "ru", false, None).contains("speech recognition"));
    }
}
