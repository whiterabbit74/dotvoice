//! Gemini Live API по ключу AI Studio (WebSocket, BidiGenerateContent).
//!
//! Документация: ai.google.dev/gemini-api/docs/live (проверено 2026-12-02).
//! - URL: wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key=KEY
//! - первое сообщение: {"setup": {model: "models/<m>",
//!   generationConfig: {responseModalities: ["AUDIO"], speechConfig?: ..., thinkingConfig?: ...},
//!   systemInstruction: {parts: [{text}]}, tools: [{googleSearch}, {functionDeclarations}]}};
//!   ждём setupComplete. Поиск Google выполняет сам сервер Gemini.
//! - вход: {"realtimeInput": {"audio": {data: base64 PCM16 LE, mimeType: "audio/pcm;rate=16000"}}}.
//! - выход: serverContent.modelTurn.parts[].inlineData.data — PCM16 24 kHz;
//!   serverContent.interrupted — пользователь перебил; turnComplete — ход окончен.
//! - инструменты: toolCall.functionCalls[{id,name,args}] ->
//!   {"toolResponse": {"functionResponses": [{id, name, response: {result}}]}}.
//!
//! - модель "auto": GET {api_base}/models, самая новая Live-модель ключа
//!   (Gemini 4 Live = gemini-4-live, страница модели 2026-12-05); иначе fallback_model.
//! - thinking_level -> setup.generationConfig.thinkingConfig.thinkingLevel
//!   (не для gemini-3.8-live); режим размышлений или async_tools -> NON_BLOCKING,
//!   scheduling WHEN_IDLE только в быстром режиме (страница gemini-4-live).
//!
//! Сервер шлёт JSON и текстовыми, и бинарными кадрами — разбираем оба.
//! По документации Live API поля responseModalities и speechConfig лежат в
//! setup.generationConfig; [gemini_live].setup_extra позволяет переопределить
//! поля setup (ключи responseModalities, speechConfig и generationConfig
//! сливаются внутрь setup.generationConfig).

use super::{CallParams, Command, EngineIo};
use crate::config::{EngineKind, GeminiSection, secret};
use crate::dsp::Resampler;
use crate::proto::{MIC_RATE, SPK_RATE, ServerMsg};
use crate::tools::Toolbox;
use anyhow::{Context, Result, bail};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

const OUT_RATE: u32 = 24_000;
/// Сколько микрофона копить перед отправкой: 100 мс при 16 kHz.
const SEND_CHUNK: usize = 1_600;

pub struct GeminiConfig {
    pub section: GeminiSection,
    /// Ключ можно задать напрямую (тесты); иначе из окружения.
    pub api_key: Option<String>,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// Модели, которые не принимают thinkingConfig (дока Live API, 2026-12-02;
/// у gemini-4-live уровень есть — страница модели, 2026-12-05).
const NO_THINKING: &[&str] = &["gemini-3.8-live", "gemini-3.1-flash-live-preview"];

fn bare(model: &str) -> &str {
    model.strip_prefix("models/").unwrap_or(model)
}

fn thinking_sent(s: &GeminiSection, model: &str) -> bool {
    s.thinking_level.as_deref().is_some_and(|l| !l.is_empty())
        && !NO_THINKING.contains(&bare(model))
}

/// Режим глубоких размышлений: *-extended-thinking или уровень low/medium/high
/// у модели, которая его принимает (gemini-4-live). Тут блокирующие
/// инструменты запрещены и scheduling в ответе не поддерживается
/// (страница gemini-4-live, 2026-12-05).
pub fn deeper_thinking(s: &GeminiSection, model: &str) -> bool {
    bare(model).contains("extended-thinking") || thinking_sent(s, model)
}

/// Инструменты не блокируют разговор (behavior NON_BLOCKING).
/// В режиме глубоких размышлений — всегда; иначе по async_tools (пусто = нет).
pub fn async_tools(s: &GeminiSection, model: &str) -> bool {
    deeper_thinking(s, model) || s.async_tools.unwrap_or(false)
}

/// Слать scheduling WHEN_IDLE в ответах инструментов: только для
/// неблокирующих вне режима глубоких размышлений.
pub fn tool_scheduling(s: &GeminiSection, model: &str) -> bool {
    async_tools(s, model) && !deeper_thinking(s, model)
}

/// Первое сообщение сессии. model — уже выбранная модель (см. resolve_model).
pub fn setup_message(
    s: &GeminiSection,
    model: &str,
    instructions: &str,
    voice: Option<&str>,
    mut tools: Vec<Value>,
) -> Value {
    if async_tools(s, model) {
        for t in tools.iter_mut() {
            if let Some(decls) = t
                .get_mut("functionDeclarations")
                .and_then(|d| d.as_array_mut())
            {
                for d in decls {
                    d["behavior"] = json!("NON_BLOCKING");
                }
            }
        }
    }
    if s.google_search {
        tools.insert(0, json!({"googleSearch": {}}));
    }
    let mut gen_cfg = json!({
        "responseModalities": ["AUDIO"],
    });
    if let Some(v) = voice.filter(|v| !v.is_empty()) {
        // Готовый голос — по имени; свой голос из /v1beta/voices — по id.
        gen_cfg["speechConfig"] = if v.starts_with("voice_") || v.starts_with("voicekey_") {
            json!({"voiceConfig": {"voice": v}})
        } else {
            json!({"voiceConfig": {"prebuiltVoiceConfig": {"voiceName": v}}})
        };
    }
    if let Some(level) = s.thinking_level.as_deref()
        && thinking_sent(s, model)
    {
        gen_cfg["thinkingConfig"] = json!({"thinkingLevel": level.to_ascii_uppercase()});
    }
    let mut setup = json!({
        "model": format!("models/{}", bare(model)),
        "generationConfig": gen_cfg,
        "systemInstruction": {"parts": [{"text": instructions}]},
    });
    if !tools.is_empty() {
        setup["tools"] = Value::Array(tools);
    }
    if let Ok(Value::Object(extra)) = serde_json::to_value(&s.setup_extra) {
        for (k, v) in extra {
            match k.as_str() {
                "responseModalities" | "speechConfig" => {
                    setup["generationConfig"][k] = v;
                }
                "generationConfig" => match (setup["generationConfig"].as_object_mut(), v) {
                    (Some(dst), Value::Object(src)) => {
                        for (gk, gv) in src {
                            dst.insert(gk, gv);
                        }
                    }
                    (_, v) => setup["generationConfig"] = v,
                },
                _ => {
                    setup[k] = v;
                }
            }
        }
    }
    json!({"setup": setup})
}

/// Версия из имени: "gemini-3.8-live" -> [3, 8], "gemini-4-live" -> [4].
fn version(name: &str) -> Vec<u32> {
    let rest = bare(name).strip_prefix("gemini-").unwrap_or("");
    let v = rest.split('-').next().unwrap_or("");
    v.split('.').map_while(|p| p.parse().ok()).collect()
}

/// Самая новая разговорная Live-модель из ответа GET /models.
/// Берём модели с методом bidiGenerateContent и "live" в имени, без
/// перевода, расшифровки и TTS. Наибольшая версия; при равенстве — самое
/// короткое имя (основная модель, а не вариант).
pub fn pick_live_model(models: &[Value]) -> Option<String> {
    models
        .iter()
        .filter(|m| {
            let methods = m
                .get("supportedGenerationMethods")
                .or_else(|| m.get("supportedActions"))
                .and_then(|v| v.as_array());
            methods.is_some_and(|a| a.iter().any(|x| x == "bidiGenerateContent"))
        })
        .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
        .map(|n| bare(n).to_string())
        .filter(|n| {
            n.contains("live")
                && !["translate", "transcri", "tts"]
                    .iter()
                    .any(|x| n.contains(x))
                && !version(n).is_empty()
        })
        .max_by(|a, b| {
            version(a)
                .cmp(&version(b))
                .then_with(|| b.len().cmp(&a.len()))
                .then_with(|| b.cmp(a))
        })
}

static MODEL_CACHE: std::sync::Mutex<Option<(Instant, String, String)>> =
    std::sync::Mutex::new(None);
const MODEL_TTL: Duration = Duration::from_secs(24 * 3600);

/// Модель для звонка. "auto" — самая новая Live-модель из списка моделей
/// ключа (кэш на сутки); если список не получен — fallback_model.
pub async fn resolve_model(s: &GeminiSection, key: &str) -> String {
    if s.model != "auto" && !s.model.is_empty() {
        return bare(&s.model).to_string();
    }
    if let Some((t, base, m)) = MODEL_CACHE.lock().unwrap().clone()
        && base == s.api_base
        && t.elapsed() < MODEL_TTL
    {
        return m;
    }
    match list_models(&s.api_base, key).await {
        Ok(list) => match pick_live_model(&list) {
            Some(m) => {
                tracing::info!("gemini: model auto -> {m}");
                *MODEL_CACHE.lock().unwrap() =
                    Some((Instant::now(), s.api_base.clone(), m.clone()));
                m
            }
            None => {
                tracing::warn!(
                    "{}",
                    crate::tr!(
                        "gemini: в списке нет Live-моделей, беру {}",
                        "gemini: no Live models in the list, using {}",
                        s.fallback_model
                    )
                );
                bare(&s.fallback_model).to_string()
            }
        },
        Err(e) => {
            tracing::warn!(
                "{}",
                crate::tr!(
                    "gemini: список моделей: {}; беру {}",
                    "gemini: model list: {}; using {}",
                    strip_key(&format!("{e:#}"), key),
                    s.fallback_model
                )
            );
            bare(&s.fallback_model).to_string()
        }
    }
}

fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?)
}

/// GET {api_base}/models, до 5 страниц.
async fn list_models(api_base: &str, key: &str) -> Result<Vec<Value>> {
    let http = http()?;
    let mut out = vec![];
    let mut token = String::new();
    for _ in 0..5 {
        let mut req = http
            .get(format!("{}/models", api_base.trim_end_matches('/')))
            .header("x-goog-api-key", key)
            .query(&[("pageSize", "1000")]);
        if !token.is_empty() {
            req = req.query(&[("pageToken", token.as_str())]);
        }
        let r = req.send().await?;
        if !r.status().is_success() {
            bail!("HTTP {}", r.status());
        }
        let v: Value = r.json().await?;
        out.extend(v["models"].as_array().cloned().unwrap_or_default());
        token = v["nextPageToken"].as_str().unwrap_or("").to_string();
        if token.is_empty() {
            break;
        }
    }
    Ok(out)
}

/// Голос из каталога Gemini (GET {api_base}/voices).
#[derive(Debug, Clone, serde::Serialize)]
pub struct Voice {
    pub id: String,
    pub name: String,
    pub lang: String,
    pub gender: String,
}

/// Каталог голосов ключа: сначала русские (фильтр language_code=ru-RU),
/// потом остальные, до 5 страниц по 1000. Поля языка и пола в ответе
/// документация не обещает — если их нет, пусто.
pub async fn list_voices(s: &GeminiSection, key: &str) -> Result<Vec<Voice>> {
    let http = http()?;
    let mut out: Vec<Voice> = vec![];
    // Русские: одна страница; ошибка фильтра не мешает общему списку.
    if let Ok((mut ru, _)) = voices_page(&http, s, key, Some("ru-RU"), "").await {
        for v in ru.iter_mut() {
            if v.lang.is_empty() {
                v.lang = "ru-RU".into();
            }
        }
        out.extend(ru);
    }
    let mut token = String::new();
    for _ in 0..5 {
        let (page, next) = voices_page(&http, s, key, None, &token).await?;
        for v in page {
            if !out.iter().any(|x| x.id == v.id) {
                out.push(v);
            }
        }
        token = next;
        if token.is_empty() {
            break;
        }
    }
    out.sort_by_key(|v| !v.lang.to_ascii_lowercase().starts_with("ru"));
    Ok(out)
}

async fn voices_page(
    http: &reqwest::Client,
    s: &GeminiSection,
    key: &str,
    lang: Option<&str>,
    token: &str,
) -> Result<(Vec<Voice>, String)> {
    let mut req = http
        .get(format!("{}/voices", s.api_base.trim_end_matches('/')))
        .header("x-goog-api-key", key)
        .query(&[("page_size", "1000")]);
    if let Some(l) = lang {
        req = req.query(&[("language_code", l)]);
    }
    if !token.is_empty() {
        req = req.query(&[("page_token", token)]);
    }
    let r = req
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("{}", strip_key(&e.to_string(), key)))?;
    if !r.status().is_success() {
        bail!("Gemini voices: HTTP {}", r.status());
    }
    let v: Value = r.json().await?;
    Ok(parse_voices_page(&v))
}

pub fn parse_voices_page(v: &Value) -> (Vec<Voice>, String) {
    let txt = |x: &Value, a: &str, b: &str, n: usize| -> String {
        x[a].as_str()
            .or_else(|| x[b].as_str())
            .unwrap_or("")
            .chars()
            .take(n)
            .collect()
    };
    let list = v["voices"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    // Свой голос без хранения: id нет, есть key (voicekey_…).
                    let id = x["id"].as_str().or_else(|| x["key"].as_str())?;
                    let name = txt(x, "display_name", "displayName", 60);
                    let prompted = &x["prompted"];
                    let mut lang = txt(x, "language_code", "languageCode", 20);
                    if lang.is_empty() {
                        lang = txt(prompted, "language_code", "languageCode", 20);
                    }
                    let mut gender = txt(x, "gender", "gender", 20);
                    if gender.is_empty() {
                        gender = txt(prompted, "gender", "gender", 20);
                    }
                    Some(Voice {
                        id: id.chars().take(120).collect(),
                        name: if name.is_empty() {
                            id.chars().take(60).collect()
                        } else {
                            name
                        },
                        lang,
                        gender,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let next = v["next_page_token"]
        .as_str()
        .or_else(|| v["nextPageToken"].as_str())
        .unwrap_or("")
        .to_string();
    (list, next)
}

/// Аудио из serverContent (может быть несколько частей).
pub fn audio_parts(ev: &Value) -> Vec<Vec<u8>> {
    let Some(parts) = ev
        .pointer("/serverContent/modelTurn/parts")
        .and_then(|p| p.as_array())
    else {
        return vec![];
    };
    parts
        .iter()
        .filter_map(|p| p.pointer("/inlineData/data").and_then(|d| d.as_str()))
        .filter_map(|d| b64().decode(d).ok())
        .collect()
}

pub async fn run(cfg: Arc<GeminiConfig>, params: CallParams, io: &mut EngineIo) -> Result<()> {
    let s = &cfg.section;
    let key = match &cfg.api_key {
        Some(k) => k.clone(),
        None => secret(&s.api_key_env)?,
    };
    let rt = Arc::clone(&params.rt);
    let lang = rt.lang2();
    let toolbox = Arc::new(
        Toolbox::new(Arc::clone(&rt), &params.device_id, s.home_assistant_tool)
            .with_handoff(&params.handoff),
    );
    let url = format!("{}?key={key}", s.url);
    let (ws, _) = tokio::time::timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async(url.as_str()),
    )
    .await
    .context(crate::trs!(
        "gemini: таймаут подключения",
        "gemini: connection timeout"
    ))?
    .map_err(|e| {
        anyhow::anyhow!(crate::tr!(
            "gemini: подключение: {}",
            "gemini: connect: {}",
            strip_key(&e.to_string(), &key)
        ))
    })?;
    let (mut sink, mut src) = ws.split();

    let voice = params.voice.clone().or_else(|| s.voice.clone());
    let model = resolve_model(s, &key).await;
    let nonblocking = async_tools(s, &model);
    let schedule = tool_scheduling(s, &model);
    let setup = setup_message(
        s,
        &model,
        &rt.instructions(&s.instructions),
        voice.as_deref(),
        toolbox.gemini_tools(),
    );
    sink.send(Message::text(setup.to_string())).await?;

    // Ждём setupComplete: до него звонок считается «не поднялся».
    let deadline = tokio::time::sleep(Duration::from_secs(15));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            _ = &mut deadline => bail!(crate::tr!(
                "gemini: нет setupComplete за 15 с",
                "gemini: no setupComplete within 15 s"
            )),
            msg = src.next() => {
                let ev = match parse(msg)? {
                    Parsed::Json(v) => v,
                    Parsed::Skip => continue,
                    Parsed::Closed(r) => bail!(crate::tr!(
                        "gemini: сервер закрыл соединение до setupComplete: {r}",
                        "gemini: the server closed the connection before setupComplete: {r}"
                    )),
                };
                if ev.get("setupComplete").is_some() { break; }
                if let Some(e) = ev.get("error") { bail!("gemini: {e}"); }
            }
        }
    }

    let _ = io
        .evt_tx
        .send(ServerMsg::Ready {
            engine: "gemini_live".into(),
        })
        .await;
    let _ = io
        .evt_tx
        .send(ServerMsg::State {
            state: "listening".into(),
        })
        .await;

    let started = Instant::now();
    let mut down = Resampler::new(OUT_RATE, SPK_RATE);
    let mut pending: Vec<i16> = Vec::with_capacity(SEND_CHUNK * 2);
    let mut speaking = false;
    // После локального перебивания глушим остаток ответа до turnComplete.
    let mut muted = false;
    let mut end_reason = "client_request".to_string();
    // Ответ после результата инструмента: None — результата не было,
    // Some(false) — отправлен, Some(true) — модель уже говорит после него.
    let mut after_tool: Option<bool> = None;
    // Неблокирующие инструменты: результаты приходят сюда, разговор идёт.
    let (tool_tx, mut tool_rx) = tokio::sync::mpsc::channel::<Value>(16);
    // Инструменты, запущенные моделью: живут не дольше звонка (JoinSet
    // при выходе из функции снимает незаконченные), уже закончившиеся убираются.
    let mut tools: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
    // Эхо ответа в микрофоне перебивает модель: приглушаем его.
    let mut gate = crate::echo::MicGate::default();

    loop {
        tokio::select! {
            Some(resp) = tool_rx.recv() => {
                let msg = json!({"toolResponse": {"functionResponses": [resp]}});
                sink.send(Message::text(msg.to_string())).await?;
                after_tool = Some(false);
            }
            changed = io.stop_rx.changed() => {
                if changed.is_err() || *io.stop_rx.borrow() { break; }
            }
            Some(cmd) = io.cmd_rx.recv() => {
                if let Command::Speaker { playing, echo_rms } = cmd {
                    gate.on_speaker(playing, echo_rms);
                }
                if cmd == Command::Interrupt && speaking {
                    muted = true;
                    speaking = false;
                    let _ = io.evt_tx.send(ServerMsg::Interrupt).await;
                }
            }
            frame = io.mic_rx.recv() => {
                let Some(mut frame) = frame else { break };
                gate.process(&mut frame);
                debug_assert_eq!(MIC_RATE, 16_000);
                pending.extend_from_slice(&frame);
                if pending.len() >= SEND_CHUNK {
                    let bytes = crate::proto::pcm_to_le(&pending);
                    pending.clear();
                    let ev = json!({"realtimeInput": {"audio": {
                        "data": b64().encode(bytes), "mimeType": "audio/pcm;rate=16000"}}});
                    sink.send(Message::text(ev.to_string())).await?;
                }
            }
            msg = src.next() => {
                let ev = match parse(msg)? {
                    Parsed::Json(v) => v,
                    Parsed::Skip => continue,
                    Parsed::Closed(r) => { end_reason = format!("server_close:{r}"); break; }
                };
                if let Some(sc) = ev.get("serverContent") {
                    if sc.get("interrupted").and_then(|v| v.as_bool()) == Some(true) {
                        if speaking {
                            let _ = io.evt_tx.send(ServerMsg::Interrupt).await;
                        }
                        speaking = false;
                        muted = false;
                        let _ = io.evt_tx.send(ServerMsg::State { state: "listening".into() }).await;
                    }
                    if !muted {
                        for bytes in audio_parts(&ev) {
                            if !speaking {
                                speaking = true;
                                let _ = io.evt_tx.send(ServerMsg::State { state: "speaking".into() }).await;
                            }
                            if after_tool == Some(false) { after_tool = Some(true); }
                            let pcm = down.process(&crate::proto::pcm_from_le(&bytes));
                            if io.spk_tx.send(pcm).await.is_err() { break; }
                        }
                    }
                    // Модель искала в Google: ответ построен на чужом тексте.
                    if sc.get("groundingMetadata").is_some_and(|g| !g.is_null()) {
                        toolbox.mark_external();
                    }
                    if sc.get("turnComplete").and_then(|v| v.as_bool()) == Some(true) {
                        speaking = false;
                        muted = false;
                        // Ход окончен: следующая просьба владельца начнёт новый.
                        toolbox.new_turn();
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
                }
                if let Some(calls) = ev.pointer("/toolCall/functionCalls").and_then(|c| c.as_array()) {
                    if nonblocking {
                        // Модель продолжает говорить; ответ придёт в tool_rx.
                        for c in calls.clone() {
                            let (tb, tx, lang) = (Arc::clone(&toolbox), tool_tx.clone(), lang.clone());
                            while tools.try_join_next().is_some() {}
                            tools.spawn(async move {
                                let _ = tx.send(tool_response(&tb, &c, &lang, schedule).await).await;
                            });
                        }
                    } else {
                        let _ = io.evt_tx.send(ServerMsg::State { state: "thinking".into() }).await;
                        let mut responses = vec![];
                        for c in calls {
                            responses.push(tool_response(&toolbox, c, &lang, false).await);
                        }
                        let msg = json!({"toolResponse": {"functionResponses": responses}});
                        sink.send(Message::text(msg.to_string())).await?;
                        after_tool = Some(false);
                    }
                }
                if ev.get("goAway").is_some() {
                    tracing::info!(
                        "{}",
                        crate::tr!(
                            "gemini: goAway, сессия скоро закроется",
                            "gemini: goAway, the session will close soon"
                        )
                    );
                }
                if let Some(e) = ev.get("error") {
                    let _ = io.evt_tx.send(ServerMsg::Error { message: format!("gemini: {e}") }).await;
                }
            }
        }
    }
    let _ = sink.close().await;
    let over = rt.budget.charge_use(crate::budget::Use::Minutes {
        kind: EngineKind::GeminiLive,
        model: model.clone(),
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

/// Выполнить вызов инструмента и собрать functionResponse.
/// schedule: scheduling WHEN_IDLE — модель скажет результат, когда
/// договорит, а не перебивая себя.
async fn tool_response(toolbox: &Toolbox, c: &Value, lang: &str, schedule: bool) -> Value {
    let id = c.get("id").cloned().unwrap_or(Value::Null);
    let name = c.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let args = c.get("args").cloned().unwrap_or(json!({})).to_string();
    let out = toolbox.call(name, &args, lang).await;
    function_response(id, name, out, schedule)
}

fn function_response(id: Value, name: &str, out: String, schedule: bool) -> Value {
    let mut response = json!({"result": out});
    if schedule {
        response["scheduling"] = json!("WHEN_IDLE");
    }
    json!({"id": id, "name": name, "response": response})
}

enum Parsed {
    Json(Value),
    Skip,
    Closed(String),
}

fn parse(msg: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>) -> Result<Parsed> {
    Ok(match msg {
        Some(Ok(Message::Text(t))) => serde_json::from_str(&t)
            .map(Parsed::Json)
            .unwrap_or(Parsed::Skip),
        Some(Ok(Message::Binary(b))) => serde_json::from_slice(&b)
            .map(Parsed::Json)
            .unwrap_or(Parsed::Skip),
        Some(Ok(Message::Close(c))) => Parsed::Closed(
            c.map(|c| format!("{} {}", c.code, c.reason))
                .unwrap_or_default(),
        ),
        Some(Ok(_)) => Parsed::Skip,
        Some(Err(e)) => bail!("gemini: {e}"),
        None => Parsed::Closed(String::new()),
    })
}

/// Не печатать ключ в логах.
fn strip_key(s: &str, key: &str) -> String {
    if key.is_empty() {
        s.to_string()
    } else {
        s.replace(key, "***")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_shape() {
        let s = GeminiSection::default();
        assert_eq!(s.model, "auto");
        let v = setup_message(
            &s,
            "gemini-3.8-live",
            "hi",
            Some("Kore"),
            vec![json!({"functionDeclarations": [{"name": "f"}]})],
        );
        assert_eq!(v["setup"]["model"], "models/gemini-3.8-live");
        assert_eq!(v["setup"]["generationConfig"]["responseModalities"][0], "AUDIO");
        assert_eq!(v["setup"]["systemInstruction"]["parts"][0]["text"], "hi");
        assert_eq!(
            v["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"],
            "Kore"
        );
        assert_eq!(v["setup"]["tools"][0], json!({"googleSearch": {}}));
        assert!(v["setup"]["tools"][1]["functionDeclarations"].is_array());
        // 3.8 Live: блокирующие инструменты, без thinkingConfig.
        assert!(
            v["setup"]["tools"][1]["functionDeclarations"][0]
                .get("behavior")
                .is_none()
        );
        assert!(v["setup"]["generationConfig"].get("thinkingConfig").is_none());
    }

    #[test]
    fn thinking_and_async_tools() {
        let s = GeminiSection {
            thinking_level: Some("low".into()),
            ..Default::default()
        };
        let tools = || vec![json!({"functionDeclarations": [{"name": "f"}]})];
        // 3.8 Live не принимает thinkingConfig.
        let v = setup_message(&s, "models/gemini-3.8-live", "x", None, tools());
        assert!(v["setup"]["generationConfig"].get("thinkingConfig").is_none());
        // Extended thinking: уровень и NON_BLOCKING (иначе ошибка API).
        let v = setup_message(&s, "gemini-3.8-live-extended-thinking", "x", None, tools());
        assert_eq!(
            v["setup"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "LOW"
        );
        assert_eq!(
            v["setup"]["tools"][1]["functionDeclarations"][0]["behavior"],
            "NON_BLOCKING"
        );
        assert!(!tool_scheduling(&s, "gemini-3.8-live-extended-thinking"));
        // gemini-4-live с уровнем: глубокий режим — NON_BLOCKING даже при
        // async_tools = false, без scheduling.
        let s_off = GeminiSection {
            async_tools: Some(false),
            ..s.clone()
        };
        let v = setup_message(&s_off, "gemini-4-live", "x", None, tools());
        assert_eq!(v["setup"]["model"], "models/gemini-4-live");
        assert_eq!(
            v["setup"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "LOW"
        );
        assert_eq!(
            v["setup"]["tools"][1]["functionDeclarations"][0]["behavior"],
            "NON_BLOCKING"
        );
        assert!(!tool_scheduling(&s_off, "gemini-4-live"));
        // gemini-4-live без уровня: быстрый режим, инструменты блокирующие.
        let s0 = GeminiSection::default();
        let v = setup_message(&s0, "gemini-4-live", "x", None, tools());
        assert!(v["setup"]["generationConfig"].get("thinkingConfig").is_none());
        assert!(
            v["setup"]["tools"][1]["functionDeclarations"][0]
                .get("behavior")
                .is_none()
        );
        // Быстрый режим + async_tools: NON_BLOCKING и scheduling WHEN_IDLE.
        let s2 = GeminiSection {
            async_tools: Some(true),
            ..Default::default()
        };
        let v = setup_message(&s2, "gemini-4-live", "x", None, tools());
        assert_eq!(
            v["setup"]["tools"][1]["functionDeclarations"][0]["behavior"],
            "NON_BLOCKING"
        );
        assert!(tool_scheduling(&s2, "gemini-4-live"));
        let r = function_response(json!("c1"), "f", "ok".into(), true);
        assert_eq!(r["response"]["scheduling"], "WHEN_IDLE");
        let r = function_response(json!("c1"), "f", "ok".into(), false);
        assert!(r["response"].get("scheduling").is_none());
    }

    #[test]
    fn custom_voice_id() {
        let s = GeminiSection::default();
        let v = setup_message(&s, "gemini-4-live", "x", Some("voice_abc"), vec![]);
        assert_eq!(
            v["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["voice"],
            "voice_abc"
        );
    }

    #[test]
    fn pick_newest_live() {
        let m = |n: &str, methods: &[&str]| json!({"name": format!("models/{n}"), "supportedGenerationMethods": methods});
        let list = vec![
            m("gemini-3.8-live", &["bidiGenerateContent"]),
            m(
                "gemini-3.8-live-extended-thinking",
                &["bidiGenerateContent"],
            ),
            m("gemini-4-live-translate", &["bidiGenerateContent"]),
            m("gemini-4-live-extended-thinking", &["bidiGenerateContent"]),
            m("gemini-4-live", &["bidiGenerateContent"]),
            m("gemini-5-pro", &["generateContent"]),
            m("gemini-3.1-flash-live-preview", &["bidiGenerateContent"]),
        ];
        assert_eq!(pick_live_model(&list).as_deref(), Some("gemini-4-live"));
        assert_eq!(
            pick_live_model(&list[..2]).as_deref(),
            Some("gemini-3.8-live")
        );
        assert_eq!(pick_live_model(&list[5..6]), None);
        assert_eq!(version("gemini-3.10-live"), vec![3, 10]);
        assert!(version("gemini-3.10-live") > version("gemini-3.8-live"));
    }

    #[test]
    fn google_search_off() {
        let s = GeminiSection {
            google_search: false,
            ..Default::default()
        };
        let v = setup_message(&s, "gemini-3.8-live", "x", None, vec![]);
        assert!(v["setup"].get("tools").is_none());
    }

    #[test]
    fn setup_extra_overrides() {
        let s = GeminiSection {
            setup_extra: toml::from_str(
                "responseModalities = [\"TEXT\"]\n\
                 speechConfig = { voiceConfig = { prebuiltVoiceConfig = { voiceName = \"Puck\" } } }\n\
                 [generationConfig]\n\
                 temperature = 0.7\n",
            )
            .unwrap(),
            ..Default::default()
        };
        let v = setup_message(&s, "gemini-3.8-live", "x", None, vec![]);
        assert_eq!(
            v["setup"]["generationConfig"]["responseModalities"][0],
            "TEXT"
        );
        assert_eq!(
            v["setup"]["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]
                ["voiceName"],
            "Puck"
        );
        assert_eq!(v["setup"]["generationConfig"]["temperature"], 0.7);
        assert!(v["setup"].get("responseModalities").is_none());
        assert!(v["setup"].get("speechConfig").is_none());
    }

    #[test]
    fn audio_extract() {
        let data = b64().encode([1u8, 0, 2, 0]);
        let ev = json!({"serverContent": {"modelTurn": {"parts": [{"inlineData": {"mimeType": "audio/pcm;rate=24000", "data": data}}]}}});
        assert_eq!(audio_parts(&ev), vec![vec![1, 0, 2, 0]]);
    }
}
