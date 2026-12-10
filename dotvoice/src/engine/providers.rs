//! Провайдеры конвейера: распознавание (STT), языковая модель (LLM), синтез (TTS).
//!
//! Форматы запросов сверены по документации на 2026-12-02 (ссылки в docs/ENGINES.md):
//! - OpenAI STT: POST {base}/audio/transcriptions, multipart file+model(+language,prompt).
//! - ElevenLabs STT: POST {base}/v1/speech-to-text, multipart file+model_id+no_verbatim+tag_audio_events(+language_code),
//!   заголовок xi-api-key. Ответ: {"text": ...}.
//! - OpenRouter STT: POST {base}/audio/transcriptions, JSON
//!   {model, input_audio: {data: base64, format: "wav"}, language}.
//! - OpenAI TTS: POST {base}/audio/speech {model, input, voice, response_format: "pcm"}
//!   -> PCM s16le 24 kHz без заголовка.
//! - ElevenLabs TTS: POST {base}/v1/text-to-speech/{voice}/stream?output_format=pcm_{rate}
//!   {text, model_id}, заголовок xi-api-key -> PCM s16le.
//! - OpenRouter TTS: POST {base}/audio/speech {model, input, voice, response_format: "pcm"|"wav"}
//!   (по умолчанию pcm; wav по документации только у Gemini TTS).
//! - Piper HTTP (piper1-gpl): POST {base}/synthesize {text, voice?} -> WAV.
//! - command: программа, текст в stdin, сырой PCM s16le в stdout.
//! - LLM: любой OpenAI-совместимый POST {base}/chat/completions со stream: true.
//! - Anthropic: POST {base}/messages, заголовки x-api-key и anthropic-version,
//!   stream: true; SSE message_start / content_block_* / message_delta / message_stop.
//!
//! Язык "" = определить автоматически (language = "auto").

use crate::config::{SttProvider, SttSection, TtsProvider, TtsSection, secret, secret_opt};
use crate::dsp;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// Предел поля `index` в потоке LLM (вызовы инструментов, блоки ответа).
const MAX_STREAM_INDEX: usize = 64;

fn lang2(language: &str) -> String {
    language
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_lowercase()
}

/// TTS с голосом под язык из `voices`, если он там есть.
pub fn tts_for_lang(c: &TtsSection, lang: &str) -> TtsSection {
    let mut t = c.clone();
    if let Some(v) = c.voices.get(&lang2(lang)) {
        t.voice = v.clone();
    }
    t
}

async fn check(r: reqwest::Response, what: &str) -> Result<reqwest::Response> {
    if r.status().is_success() {
        return Ok(r);
    }
    let st = r.status();
    let body: String = r
        .text()
        .await
        .unwrap_or_default()
        .chars()
        .take(300)
        .collect();
    bail!("{what}: HTTP {st}: {body}")
}

// ---------------- STT ----------------

pub async fn transcribe(
    http: &reqwest::Client,
    c: &SttSection,
    language: &str,
    pcm16k: &[i16],
) -> Result<String> {
    let wav = dsp::wav_encode(pcm16k, 16_000);
    let base = c.base();
    let lang = lang2(language);
    let r = match c.provider {
        SttProvider::Openai => {
            let part = reqwest::multipart::Part::bytes(wav)
                .file_name("speech.wav")
                .mime_str("audio/wav")?;
            let mut form = reqwest::multipart::Form::new()
                .part("file", part)
                .text("model", c.model.clone())
                .text("response_format", "json");
            if !lang.is_empty() {
                form = form.text("language", lang.clone());
            }
            if let Some(p) = &c.prompt {
                form = form.text("prompt", p.clone());
            }
            let mut req = http
                .post(format!("{base}/audio/transcriptions"))
                .multipart(form);
            if let Some(k) = secret_opt(&c.api_key_env) {
                req = req.bearer_auth(k);
            }
            req.send().await.context("STT openai")?
        }
        SttProvider::Elevenlabs => {
            let part = reqwest::multipart::Part::bytes(wav)
                .file_name("speech.wav")
                .mime_str("audio/wav")?;
            // no_verbatim: без «э-э», запинок и звуков; tag_audio_events=false:
            // без пометок вида «[стук]» (strip_noise_tags остаётся страховкой).
            let mut form = reqwest::multipart::Form::new()
                .part("file", part)
                .text("model_id", c.model.clone())
                .text("no_verbatim", "true")
                .text("tag_audio_events", "false");
            if !lang.is_empty() {
                form = form.text("language_code", lang.clone());
            }
            http.post(format!("{base}/v1/speech-to-text"))
                .header("xi-api-key", secret(&c.api_key_env)?)
                .multipart(form)
                .send()
                .await
                .context("STT elevenlabs")?
        }
        SttProvider::Openrouter => {
            let mut body = json!({
                "model": c.model,
                "input_audio": {
                    "data": base64::engine::general_purpose::STANDARD.encode(&wav),
                    "format": "wav"
                }
            });
            if !lang.is_empty() {
                body["language"] = json!(lang);
            }
            if let Some(p) = &c.prompt {
                body["prompt"] = json!(p);
            }
            http.post(format!("{base}/audio/transcriptions"))
                .bearer_auth(secret(&c.api_key_env)?)
                .json(&body)
                .send()
                .await
                .context("STT openrouter")?
        }
    };
    let v: Value = check(r, "STT").await?.json().await.context(crate::trs!(
        "STT: ответ не JSON",
        "STT: the response is not JSON"
    ))?;
    Ok(v.get("text")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim()
        .to_string())
}

// ---------------- TTS ----------------

/// Синтезировать фразу и отдавать PCM кусками в `out` уже в 48 kHz.
pub async fn speak(
    http: &reqwest::Client,
    c: &TtsSection,
    language: &str,
    text: &str,
    out: &mpsc::Sender<Vec<i16>>,
) -> Result<()> {
    let prepared = tts_text(c, text);
    let text = prepared.as_str();
    if !text.chars().any(|ch| ch.is_alphanumeric()) {
        return Ok(());
    }
    let base = c.base();
    let (r, wav) = match c.provider {
        TtsProvider::Openai => {
            let fmt = c.format.as_deref().unwrap_or("pcm");
            if fmt != "pcm" && fmt != "wav" {
                bail!(crate::tr!(
                    "[pipeline.tts] format: pcm или wav",
                    "[pipeline.tts] format: pcm or wav"
                ));
            }
            let mut body =
                json!({"model": c.model, "input": text, "voice": c.voice, "response_format": fmt});
            if let Some(s) = c.speed {
                body["speed"] = json!(s);
            }
            if let Some(i) = &c.instructions {
                body["instructions"] = json!(i);
            }
            let mut req = http.post(format!("{base}/audio/speech")).json(&body);
            if let Some(k) = secret_opt(&c.api_key_env) {
                req = req.bearer_auth(k);
            }
            (req.send().await.context("TTS openai")?, fmt == "wav")
        }
        TtsProvider::Elevenlabs => {
            let mut body = json!({"text": text, "model_id": c.model});
            if !language.is_empty() {
                body["language_code"] = json!(lang2(language));
            }
            let mut vs = serde_json::Map::new();
            for (k, v) in [
                ("stability", c.stability_or_preset()),
                ("similarity_boost", c.similarity),
                ("style", c.style),
                ("speed", c.speed),
            ] {
                if let Some(v) = v {
                    vs.insert(k.into(), json!(v));
                }
            }
            if !vs.is_empty() {
                body["voice_settings"] = Value::Object(vs);
            }
            // voice попадает в путь URL: только безопасные символы (никаких «../» и «?»).
            if c.voice.is_empty()
                || !c
                    .voice
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
            {
                anyhow::bail!(crate::tr!(
                    "ElevenLabs: недопустимый голос {:?}",
                    "ElevenLabs: invalid voice {:?}",
                    c.voice
                ));
            }
            let url = format!(
                "{base}/v1/text-to-speech/{}/stream?output_format=pcm_{}",
                c.voice, c.sample_rate
            );
            let r = http
                .post(url)
                .header("xi-api-key", secret(&c.api_key_env)?)
                .json(&body)
                .send()
                .await
                .context("TTS elevenlabs")?;
            (r, false)
        }
        TtsProvider::Openrouter => {
            let fmt = c.format.as_deref().unwrap_or("pcm");
            if fmt != "pcm" && fmt != "wav" {
                bail!(crate::tr!(
                    "[pipeline.tts] format: pcm или wav",
                    "[pipeline.tts] format: pcm or wav"
                ));
            }
            let mut body =
                json!({"model": c.model, "input": text, "voice": c.voice, "response_format": fmt});
            if let Some(s) = c.speed {
                body["speed"] = json!(s);
            }
            if let Some(i) = &c.instructions {
                body["instructions"] = json!(i);
            }
            let r = http
                .post(format!("{base}/audio/speech"))
                .bearer_auth(secret(&c.api_key_env)?)
                .json(&body)
                .send()
                .await
                .context("TTS openrouter")?;
            (r, fmt == "wav")
        }
        TtsProvider::Piper => {
            let mut body = json!({"text": text});
            if !c.voice.is_empty() {
                body["voice"] = json!(c.voice);
            }
            if let Some(s) = c.speed.filter(|s| *s > 0.0) {
                // length_scale: больше = медленнее.
                body["length_scale"] = json!(1.0 / s);
            }
            let r = http
                .post(format!("{}/synthesize", base.trim_end_matches('/')))
                .json(&body)
                .send()
                .await
                .context("TTS piper")?;
            (r, true)
        }
        TtsProvider::Command => return speak_command(c, text, out).await,
    };
    let r = check(r, "TTS").await?;
    let mut stream = r.bytes_stream();
    let mut rate = c.sample_rate;
    let mut channels = 1u16;
    let mut head: Option<Vec<u8>> = if wav { Some(Vec::new()) } else { None };
    let mut carry: Option<u8> = None;
    let mut rs: Option<dsp::Resampler> = None;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context(crate::trs!(
            "TTS: обрыв потока",
            "TTS: the stream broke off"
        ))?;
        let mut bytes: Vec<u8> = chunk.to_vec();
        if let Some(h) = head.as_mut() {
            h.extend_from_slice(&bytes);
            match dsp::wav_header(h) {
                Some((r_, ch, off)) => {
                    rate = r_;
                    channels = ch.max(1);
                    bytes = h[off..].to_vec();
                    head = None;
                }
                None if h.len() > 8192 => bail!(crate::tr!(
                    "TTS: не WAV PCM 16 бит",
                    "TTS: not 16-bit PCM WAV"
                )),
                None => continue,
            }
        }
        let mut data = Vec::with_capacity(bytes.len() + 1);
        if let Some(b) = carry.take() {
            data.push(b);
        }
        data.extend_from_slice(&bytes);
        if data.len() % 2 == 1 {
            carry = data.pop();
        }
        let pcm = dsp::downmix(&crate::proto::pcm_from_le(&data), channels);
        let r = rs.get_or_insert_with(|| dsp::Resampler::new(rate, crate::proto::SPK_RATE));
        let out48 = r.process(&pcm);
        if !out48.is_empty() && out.send(out48).await.is_err() {
            return Ok(());
        }
    }
    if head.is_some() {
        return Err(anyhow!(crate::tr!(
            "TTS: пустой ответ",
            "TTS: empty response"
        )));
    }
    Ok(())
}

/// Имя голоса для локальной программы: буквы, цифры, `._-`, без `..` и `-` в начале.
fn command_voice_ok(v: &str) -> bool {
    v.len() <= 64
        && !v.starts_with('-')
        && !v.contains("..")
        && v.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

/// Локальная программа синтеза: текст в stdin, PCM s16le mono в stdout.
async fn speak_command(c: &TtsSection, text: &str, out: &mpsc::Sender<Vec<i16>>) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // Голос приходит и со страницы (связки, превью): в аргумент программы —
    // только имя, без путей, флагов и пробелов.
    if !command_voice_ok(&c.voice) {
        bail!(crate::tr!(
            "[pipeline.tts] недопустимый голос {:?}",
            "[pipeline.tts] invalid voice {:?}",
            c.voice
        ));
    }
    let args: Vec<String> = c
        .command
        .iter()
        .enumerate()
        .map(|(i, a)| if i == 0 { a.clone() } else { a.replace("{voice}", &c.voice) })
        .collect();
    let (prog, rest) = args.split_first().ok_or_else(|| {
        anyhow!(crate::tr!(
            "[pipeline.tts] command пустой",
            "[pipeline.tts] command is empty"
        ))
    })?;
    let mut child = tokio::process::Command::new(prog)
        .args(rest)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("TTS command {prog}"))?;
    let mut stdin = child.stdin.take().expect("stdin");
    let line = format!("{}\n", text.replace('\n', " "));
    tokio::spawn(async move {
        let _ = stdin.write_all(line.as_bytes()).await;
    });
    let mut stdout = child.stdout.take().expect("stdout");
    let mut rs = dsp::Resampler::new(c.sample_rate, crate::proto::SPK_RATE);
    let mut buf = vec![0u8; 8192];
    let mut carry: Option<u8> = None;
    loop {
        let n = stdout.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let mut data = Vec::with_capacity(n + 1);
        if let Some(b) = carry.take() {
            data.push(b);
        }
        data.extend_from_slice(&buf[..n]);
        if data.len() % 2 == 1 {
            carry = data.pop();
        }
        let pcm = rs.process(&crate::proto::pcm_from_le(&data));
        if !pcm.is_empty() && out.send(pcm).await.is_err() {
            return Ok(());
        }
    }
    let st = child.wait().await?;
    if !st.success() {
        bail!(crate::tr!(
            "TTS command: код {st}",
            "TTS command: exit {st}"
        ));
    }
    Ok(())
}

// ---------------- LLM ----------------

#[derive(Debug, Default, Clone)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

pub enum LlmEvent {
    Text(String),
    /// usage: (prompt_tokens, completion_tokens), если сервер прислал.
    Done {
        tool_calls: Vec<ToolCall>,
        usage: Option<(u64, u64)>,
        /// Сколько поисков сделал сам сервер (Anthropic, OpenRouter).
        searches: u64,
        /// Anthropic: все блоки ответа как есть (thinking, server_tool_use,
        /// web_search_tool_result, text, tool_use) — вернуть в историю.
        content: Vec<Value>,
        /// Anthropic: stop_reason (end_turn, tool_use, pause_turn, refusal...);
        /// chat/completions: finish_reason (stop, length, tool_calls).
        stop: String,
        /// Цена от провайдера (OpenRouter): (модель, всего с поиском), $.
        cost: Option<(f64, f64)>,
    },
}

/// Число серверных поисков: Anthropic `server_tool_use`, OpenRouter
/// `server_tool_use_details`.
fn searches_of(u: &Value) -> u64 {
    [
        "/server_tool_use/web_search_requests",
        "/server_tool_use_details/web_search_requests",
    ]
    .iter()
    .find_map(|p| u.pointer(p).and_then(|x| x.as_u64()))
    .unwrap_or(0)
}

/// OpenRouter: цена хода из `usage.cost`; модель — prompt + completions
/// из `cost_details`, остальное (поиск) — разница.
fn cost_of(u: &Value) -> Option<(f64, f64)> {
    let total = u.get("cost")?.as_f64()?;
    let d = u.get("cost_details");
    let part = |k: &str| d.and_then(|d| d.get(k)).and_then(|x| x.as_f64());
    let llm = match (
        part("upstream_inference_prompt_cost"),
        part("upstream_inference_completions_cost"),
    ) {
        (Some(a), Some(b)) => (a + b).min(total),
        _ => total,
    };
    Some((llm, total))
}

/// Потоковый chat/completions. Текст отдаётся кусками, в конце — Done.
pub async fn chat_stream(
    http: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    body: Value,
    out: mpsc::Sender<LlmEvent>,
) -> Result<()> {
    let mut req = http
        .post(format!(
            "{}/chat/completions",
            base_url.trim_end_matches('/')
        ))
        .json(&body);
    if let Some(k) = api_key {
        req = req.bearer_auth(k);
    }
    let r = check(req.send().await.context("LLM")?, "LLM").await?;
    let mut stream = r.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    let mut calls: Vec<ToolCall> = Vec::new();
    let mut usage: Option<(u64, u64)> = None;
    let mut searches = 0u64;
    let mut cost = None;
    let mut finish = String::new();
    while let Some(chunk) = stream.next().await {
        buf.extend_from_slice(
            &chunk.context(crate::trs!("LLM: обрыв", "LLM: the stream broke off"))?,
        );
        while let Some(line) = sse_line(&mut buf) {
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                let _ = out
                    .send(LlmEvent::Done {
                        tool_calls: calls,
                        usage,
                        searches,
                        content: vec![],
                        stop: finish,
                        cost,
                    })
                    .await;
                return Ok(());
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if let Some(e) = v.get("error") {
                bail!("LLM: {e}");
            }
            if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
                let g = |k: &str| u.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
                usage = Some((g("prompt_tokens"), g("completion_tokens")));
                searches = searches_of(u);
                cost = cost_of(u);
            }
            if let Some(f) = v
                .pointer("/choices/0/finish_reason")
                .and_then(|x| x.as_str())
            {
                finish = f.to_string();
            }
            let Some(delta) = v.pointer("/choices/0/delta") else {
                continue;
            };
            if let Some(t) = delta.get("content").and_then(|c| c.as_str())
                && !t.is_empty()
                && out.send(LlmEvent::Text(t.to_string())).await.is_err()
            {
                return Ok(());
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(|t| t.as_array()) {
                for tc in tcs {
                    let i = tc.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                    // Индекс из потока: огромный растил бы вектор до OOM.
                    if i >= MAX_STREAM_INDEX {
                        bail!(crate::tr!(
                            "LLM: странный index вызова {i}",
                            "LLM: odd call index {i}"
                        ));
                    }
                    while calls.len() <= i {
                        calls.push(ToolCall::default());
                    }
                    let c = &mut calls[i];
                    if let Some(id) = tc.get("id").and_then(|x| x.as_str()) {
                        c.id = id.to_string();
                    }
                    if let Some(n) = tc.pointer("/function/name").and_then(|x| x.as_str()) {
                        c.name.push_str(n);
                    }
                    if let Some(a) = tc.pointer("/function/arguments").and_then(|x| x.as_str()) {
                        c.arguments.push_str(a);
                    }
                }
            }
        }
    }
    let _ = out
        .send(LlmEvent::Done {
            tool_calls: calls,
            usage,
            searches,
            content: vec![],
            stop: finish,
            cost,
        })
        .await;
    Ok(())
}

pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Потоковый Anthropic Messages API. Блоки ответа собираются целиком
/// (для истории), текст отдаётся кусками. Серверные блоки поиска не
/// выполняются у нас: они уже выполнены и возвращаются в историю как есть.
pub async fn messages_stream(
    http: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    body: Value,
    out: mpsc::Sender<LlmEvent>,
) -> Result<()> {
    let mut req = http
        .post(format!("{}/messages", base_url.trim_end_matches('/')))
        .header("anthropic-version", ANTHROPIC_VERSION)
        .json(&body);
    if let Some(k) = api_key {
        req = req.header("x-api-key", k);
    }
    let r = check(req.send().await.context("Claude")?, "Claude").await?;
    let mut stream = r.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    let mut blocks: Vec<Value> = Vec::new();
    let mut partial: Vec<String> = Vec::new();
    let (mut tin, mut tout, mut searches) = (0u64, 0u64, 0u64);
    let mut stop = String::new();
    'read: while let Some(chunk) = stream.next().await {
        buf.extend_from_slice(
            &chunk.context(crate::trs!("Claude: обрыв", "Claude: the stream broke off"))?,
        );
        while let Some(line) = sse_line(&mut buf) {
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<Value>(data.trim()) else {
                continue;
            };
            let idx = v["index"].as_u64().unwrap_or(0) as usize;
            if idx >= MAX_STREAM_INDEX {
                bail!(crate::tr!(
                    "LLM: странный index блока {idx}",
                    "LLM: odd block index {idx}"
                ));
            }
            match v["type"].as_str().unwrap_or("") {
                "message_start" => {
                    let u = &v["message"]["usage"];
                    let g = |k: &str| u[k].as_u64().unwrap_or(0);
                    tin = g("input_tokens")
                        + g("cache_read_input_tokens")
                        + g("cache_creation_input_tokens");
                    tout = g("output_tokens");
                }
                "content_block_start" => {
                    while blocks.len() <= idx {
                        blocks.push(Value::Null);
                        partial.push(String::new());
                    }
                    blocks[idx] = v["content_block"].clone();
                }
                "content_block_delta" => {
                    let Some(b) = blocks.get_mut(idx) else {
                        continue;
                    };
                    let d = &v["delta"];
                    match d["type"].as_str().unwrap_or("") {
                        "text_delta" => {
                            let t = d["text"].as_str().unwrap_or("");
                            let cur = b["text"].as_str().unwrap_or("").to_string();
                            b["text"] = json!(cur + t);
                            if !t.is_empty()
                                && out.send(LlmEvent::Text(t.to_string())).await.is_err()
                            {
                                return Ok(());
                            }
                        }
                        "input_json_delta" => {
                            partial[idx].push_str(d["partial_json"].as_str().unwrap_or(""));
                        }
                        "thinking_delta" => {
                            let cur = b["thinking"].as_str().unwrap_or("").to_string();
                            b["thinking"] = json!(cur + d["thinking"].as_str().unwrap_or(""));
                        }
                        "signature_delta" => {
                            let cur = b["signature"].as_str().unwrap_or("").to_string();
                            b["signature"] = json!(cur + d["signature"].as_str().unwrap_or(""));
                        }
                        "citations_delta" => {
                            if !b["citations"].is_array() {
                                b["citations"] = json!([]);
                            }
                            if let Some(a) = b["citations"].as_array_mut() {
                                a.push(d["citation"].clone());
                            }
                        }
                        _ => {}
                    }
                }
                "content_block_stop" => {
                    if let Some(b) = blocks.get_mut(idx)
                        && matches!(b["type"].as_str(), Some("tool_use" | "server_tool_use"))
                    {
                        let raw = std::mem::take(&mut partial[idx]);
                        if !raw.trim().is_empty() {
                            b["input"] = serde_json::from_str(&raw).with_context(|| {
                                crate::tr!(
                                    "Claude: аргументы инструмента: {raw}",
                                    "Claude: tool arguments: {raw}"
                                )
                            })?;
                        } else if !b["input"].is_object() {
                            b["input"] = json!({});
                        }
                    }
                }
                "message_delta" => {
                    if let Some(s) = v["delta"]["stop_reason"].as_str() {
                        stop = s.to_string();
                    }
                    if let Some(o) = v["usage"]["output_tokens"].as_u64() {
                        tout = o;
                    }
                    searches = searches.max(searches_of(&v["usage"]));
                }
                "message_stop" => break 'read,
                "error" => bail!("Claude: {}", v["error"]),
                _ => {}
            }
        }
    }
    let blocks: Vec<Value> = blocks.into_iter().filter(|b| !b.is_null()).collect();
    let tool_calls = blocks
        .iter()
        .filter(|b| b["type"] == "tool_use")
        .map(|b| ToolCall {
            id: b["id"].as_str().unwrap_or("").into(),
            name: b["name"].as_str().unwrap_or("").into(),
            arguments: b["input"].to_string(),
        })
        .collect();
    let _ = out
        .send(LlmEvent::Done {
            tool_calls,
            usage: Some((tin, tout)),
            searches,
            content: blocks,
            stop,
            cost: None,
        })
        .await;
    Ok(())
}

/// Делит поток текста на фразы для TTS: по . ! ? … ; и переводу строки,
/// длинные куски — по запятой/пробелу. Короткие фразы склеиваются.
#[derive(Default)]
pub struct SentenceSplitter {
    buf: String,
}

impl SentenceSplitter {
    const MIN: usize = 12;
    const MAX: usize = 220;

    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.buf.push_str(text);
        let mut out = vec![];
        loop {
            let chars: Vec<(usize, char)> = self.buf.char_indices().collect();
            let mut cut = None;
            let mut in_tag = false;
            for (k, &(i, ch)) in chars.iter().enumerate() {
                let end = i + ch.len_utf8();
                // Не резать внутри тега интонации [clears throat].
                match ch {
                    '[' => in_tag = true,
                    ']' => in_tag = false,
                    _ => {}
                }
                if in_tag && k < Self::MAX + TAG_MAX {
                    continue;
                }
                let next_ws = chars.get(k + 1).is_none_or(|&(_, n)| n.is_whitespace());
                if matches!(ch, '.' | '!' | '?' | '…' | ';' | '\n')
                    && k + 1 >= Self::MIN
                    && next_ws
                    && chars.get(k + 1).is_some()
                {
                    cut = Some(end);
                    break;
                }
                if k + 1 >= Self::MAX && (ch == ',' || ch.is_whitespace()) {
                    cut = Some(end);
                    break;
                }
            }
            match cut {
                Some(e) => {
                    let s = self.buf[..e].trim().to_string();
                    self.buf.drain(..e);
                    if !s.is_empty() {
                        out.push(s);
                    }
                }
                None => break,
            }
        }
        out
    }

    pub fn finish(&mut self) -> Option<String> {
        let s = std::mem::take(&mut self.buf).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
}

/// Текст для синтеза: теги интонации оставить (только разрешённые), если
/// синтез их понимает, иначе вырезать.
pub fn tts_text(c: &TtsSection, text: &str) -> String {
    if c.tags_on() {
        let allowed = &c.allowed_tags;
        filter_tags(text, |t| {
            allowed.is_empty() || allowed.iter().any(|a| a.eq_ignore_ascii_case(t))
        })
    } else {
        strip_tags(text)
    }
}

/// Оставить не больше `left` тегов (счётчик на весь ответ), лишние вырезать.
pub fn limit_tags(text: &str, left: &mut usize) -> String {
    filter_tags(text, |_| {
        if *left > 0 {
            *left -= 1;
            true
        } else {
            false
        }
    })
}

/// Убрать теги интонации [..] (для логов, истории и TTS без тегов).
pub fn strip_tags(text: &str) -> String {
    filter_tags(text, |_| false)
}

const TAG_MAX: usize = 40;

fn filter_tags(text: &str, mut keep: impl FnMut(&str) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find(']') {
            Some(close) if close <= TAG_MAX && !after[..close].contains('[') => {
                let tag = after[..close].trim();
                if keep(tag) {
                    out.push('[');
                    out.push_str(tag);
                    out.push(']');
                }
                rest = &after[close + 1..];
            }
            // Не тег (или незакрытая скобка) — оставить как есть.
            _ => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    // Двойные пробелы после вырезки.
    let mut clean = String::with_capacity(out.len());
    for w in out.split_whitespace() {
        if !clean.is_empty() && !w.starts_with([',', '.', '!', '?', '…', ';', ':']) {
            clean.push(' ');
        }
        clean.push_str(w);
    }
    clean
}

/// Правило для системного промпта, если синтез понимает теги.
pub fn tags_rule(c: &TtsSection) -> Option<String> {
    if !c.tags_on() {
        return None;
    }
    if c.max_tags_per_reply == Some(0) {
        return None;
    }
    let list = c
        .tag_examples()
        .iter()
        .map(|t| format!("[{t}]"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut r = format!(
        "Говори живо и с эмоциями. Голос понимает теги интонации в квадратных скобках \
         на английском, например {list}. Везде, где это уместно по смыслу (радость, \
         удивление, сочувствие, смех, шёпот, вздох), ставь подходящий тег перед словами, \
         к которым он относится. Сила эмоций естественная, средняя, как у живого человека \
         в разговоре: без перебора и без выкручивания на максимум, без истерик, крика, \
         рыданий и восторга без причины. Сухих ответов без эмоций там, где они к месту, не надо."
    );
    if !c.allowed_tags.is_empty() {
        r.push_str(" Другие теги голос не поймёт.");
    }
    if let Some(n) = c.max_tags_per_reply {
        r.push_str(&format!(" Не больше {n} на ответ."));
    }
    Some(r)
}

/// Убрать разметку, которую TTS прочитает вслух.
pub fn speakable(s: &str) -> String {
    s.replace(['*', '#', '`', '_'], "")
}

/// Следующая полная строка SSE из буфера байт. Декодируем UTF-8 только целую
/// строку: кусок TCP может разрезать русскую букву пополам, и `from_utf8_lossy`
/// по кускам превращал её в «�».
fn sse_line(buf: &mut Vec<u8>) -> Option<String> {
    let nl = buf.iter().position(|&b| b == b'\n')?;
    let line = String::from_utf8_lossy(&buf[..nl]).trim().to_string();
    buf.drain(..=nl);
    Some(line)
}

#[cfg(test)]
mod tests {

    /// Отдать один ответ text/event-stream на любой запрос, вернуть базовый URL.
    async fn sse_once(body: &'static str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut b = [0u8; 4096];
            let _ = s.read(&mut b).await;
            let r = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(r.as_bytes()).await;
        });
        format!("http://{addr}")
    }

    #[test]
    fn command_voice_names() {
        assert!(super::command_voice_ok("ru_RU-irina-medium"));
        assert!(super::command_voice_ok(""));
        assert!(!super::command_voice_ok("../../etc/passwd"));
        assert!(!super::command_voice_ok("--model=/tmp/x"));
        assert!(!super::command_voice_ok("a b"));
        assert!(!super::command_voice_ok("a;reboot"));
    }

    #[tokio::test]
    async fn huge_stream_index_is_an_error_not_oom() {
        let http = reqwest::Client::new();
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let url = sse_once(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":4000000000}]}}]}\n\n",
        )
        .await;
        let e = super::chat_stream(&http, &url, None, serde_json::json!({}), tx)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("index"), "{e:#}");
        let (tx, _rx) = tokio::sync::mpsc::channel(8);
        let url = sse_once(
            "data: {\"type\":\"content_block_start\",\"index\":4000000000,\"content_block\":{}}\n\n",
        )
        .await;
        let e = super::messages_stream(&http, &url, None, serde_json::json!({}), tx)
            .await
            .unwrap_err();
        assert!(e.to_string().contains("index"), "{e:#}");
    }

    #[test]
    fn openrouter_usage_cost_and_searches() {
        // Как пришло от OpenRouter 07.12: Claude Haiku + openrouter:web_search.
        let u = serde_json::json!({
            "prompt_tokens": 19222, "completion_tokens": 531, "cost": 0.0121877,
            "cost_details": {"upstream_inference_cost": 0.0121877,
                "upstream_inference_prompt_cost": 0.0019222,
                "upstream_inference_completions_cost": 0.0002655},
            "server_tool_use_details": {"web_search_requests": 1}
        });
        assert_eq!(searches_of(&u), 1);
        let (m, t) = cost_of(&u).unwrap();
        assert!((m - 0.0021877).abs() < 1e-9, "{m}");
        assert!((t - 0.0121877).abs() < 1e-9);
        // Anthropic напрямую: server_tool_use, без cost.
        let a = serde_json::json!({"server_tool_use": {"web_search_requests": 2}});
        assert_eq!(searches_of(&a), 2);
        assert_eq!(cost_of(&a), None);
        // Только total — всё считается моделью.
        assert_eq!(cost_of(&serde_json::json!({"cost": 0.5})), Some((0.5, 0.5)));
    }
    use super::*;

    #[test]
    fn tags_kept_or_stripped() {
        let mut c = TtsSection {
            provider: crate::config::TtsProvider::Elevenlabs,
            model: "eleven_v4_turbo".into(),
            ..Default::default()
        };
        // По умолчанию любые теги проходят в ElevenLabs v4 как есть.
        assert_eq!(
            tts_text(&c, "[laughs] Ну ты даёшь!"),
            "[laughs] Ну ты даёшь!"
        );
        assert_eq!(tts_text(&c, "[shouting] Привет."), "[shouting] Привет.");
        // По умолчанию medium: выразительность как Natural.
        assert_eq!(c.stability_or_preset(), Some(0.5));
        c.expressiveness = "low".into();
        assert_eq!(c.stability_or_preset(), Some(0.65));
        // allowed_tags задан: остальные вырезаются.
        c.allowed_tags = vec!["chuckles".into()];
        assert_eq!(
            tts_text(&c, "[shouting] Ха [chuckles] ха."),
            "Ха [chuckles] ха."
        );
        // Синтез без тегов: вырезаются все.
        c.model = "eleven_flash_v2_5".into();
        assert_eq!(tts_text(&c, "Ну [chuckles] ты даёшь!"), "Ну ты даёшь!");
        assert_eq!(c.stability_or_preset(), None);
        let o = TtsSection::default();
        assert_eq!(tts_text(&o, "Да [whispers] тихо [sighs]."), "Да тихо.");
        // Незакрытую скобку не трогаем.
        assert_eq!(strip_tags("a [b"), "a [b");
        assert!(tags_rule(&o).is_none());
        let rule = tags_rule(&TtsSection {
            audio_tags: Some(true),
            ..Default::default()
        })
        .unwrap();
        assert!(
            rule.contains("[laughs]") && rule.contains("Везде, где это уместно"),
            "{rule}"
        );
        assert!(
            rule.contains("без перебора")
                && rule.contains("средняя")
                && !rule.contains("Не больше"),
            "{rule}"
        );
        assert!(
            !rule.contains("спокойн") && !rule.contains("редко"),
            "{rule}"
        );
    }

    #[test]
    fn tag_limit_per_reply() {
        let mut left = 1;
        let a = limit_tags("[sighs] Ну [chuckles] ладно [laughs].", &mut left);
        let b = limit_tags("[curious] А дальше?", &mut left);
        assert_eq!(a, "[sighs] Ну ладно.");
        assert_eq!(b, "А дальше?");
        let mut none = usize::MAX;
        assert_eq!(limit_tags("[a] x [b] y", &mut none), "[a] x [b] y");
    }

    #[test]
    fn splitter_keeps_tag_whole() {
        let mut sp = SentenceSplitter::default();
        let mut got = vec![];
        // Порог MAX (220) приходится на пробел внутри тега.
        let long = "а".repeat(215);
        for piece in [
            long.as_str(),
            " [clea",
            "rs throat] да. Дальше идёт текст. ",
        ] {
            got.extend(sp.push(piece));
        }
        got.extend(sp.finish());
        assert!(
            got.iter()
                .all(|s| s.matches('[').count() == s.matches(']').count()),
            "{got:?}"
        );
        assert!(got.concat().contains("[clears throat]"), "{got:?}");
    }

    #[test]
    fn splitter_sentences() {
        let mut sp = SentenceSplitter::default();
        let mut got = sp.push("Привет! Это");
        assert!(got.is_empty(), "{got:?}");
        got.extend(sp.push(" первая фраза. А это вторая"));
        assert_eq!(got, vec!["Привет! Это первая фраза."]);
        assert_eq!(sp.finish().as_deref(), Some("А это вторая"));
    }

    #[test]
    fn splitter_no_cut_in_numbers() {
        let mut sp = SentenceSplitter::default();
        let got = sp.push("Температура 21.5 градуса сейчас. ");
        assert_eq!(got, vec!["Температура 21.5 градуса сейчас."]);
    }

    #[test]
    fn lang_code() {
        assert_eq!(lang2("ru-RU"), "ru");
        assert_eq!(lang2("en"), "en");
    }

    #[test]
    fn sse_line_keeps_split_utf8() {
        let text = "data: привет\n".as_bytes();
        let mut buf = Vec::new();
        let mut got = Vec::new();
        for b in text {
            buf.push(*b);
            while let Some(l) = super::sse_line(&mut buf) {
                got.push(l);
            }
        }
        assert_eq!(got, vec!["data: привет".to_string()]);
    }
}
