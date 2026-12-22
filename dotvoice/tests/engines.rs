//! Движки openai_realtime, pipeline и режим edge на заглушках, без ключей и сети.
//! - pipeline: STT/TTS всех трёх провайдеров (openai, elevenlabs, openrouter),
//!   LLM по SSE с вызовом инструмента home_assistant, поддельный Home Assistant.
//! - openai_realtime: поддельный WebSocket-сервер Realtime с вызовом инструмента.
//! - edge: поддельная Echo говорит с dotvoice edge по протоколу EchoMuse.

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use axum::routing::post;
use base64::Engine as _;
use dotvoice::config::{Config, EdgeSection};
use dotvoice::engine::{self, CallParams, Engine};
use dotvoice::proto::ServerMsg;
use dotvoice::runtime::Runtime;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

type Log = Arc<Mutex<Vec<String>>>;

static ENV: Once = Once::new();
fn env() {
    ENV.call_once(|| unsafe {
        std::env::set_var("DV_TEST_KEY", "test-key");
        std::env::set_var("DV_TEST_HA", "ha-token");
    });
}

fn auth(h: &HeaderMap) -> String {
    h.get("authorization")
        .or_else(|| h.get("xi-api-key"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

fn tts_pcm() -> Vec<i16> {
    dotvoice::dsp::tone(300.0, 400, 24_000, 0.3)
}

// ---------------- поддельные HTTP-провайдеры ----------------

async fn stt_openai(State(log): State<Log>, h: HeaderMap, body: Bytes) -> Json<Value> {
    assert_eq!(auth(&h), "Bearer test-key");
    let b = String::from_utf8_lossy(&body);
    assert!(
        b.contains("RIFF") && b.contains("name=\"model\""),
        "multipart без файла"
    );
    log.lock().unwrap().push("stt:openai".into());
    // Модель "stop-if-short": короткая запись — «Стоп.» (до 1,5 с WAV).
    if b.contains("stop-if-short") && body.len() < 48_000 {
        return Json(json!({"text": "Стоп."}));
    }
    Json(json!({"text": "включи свет"}))
}

async fn stt_eleven(State(log): State<Log>, h: HeaderMap, body: Bytes) -> Json<Value> {
    assert_eq!(auth(&h), "test-key");
    let b = String::from_utf8_lossy(&body);
    assert!(b.contains("name=\"model_id\"") && b.contains("scribe_v2"));
    log.lock().unwrap().push("stt:elevenlabs".into());
    Json(json!({"text": "включи свет", "language_code": "ru"}))
}

async fn stt_openrouter(State(log): State<Log>, h: HeaderMap, Json(v): Json<Value>) -> Json<Value> {
    assert_eq!(auth(&h), "Bearer test-key");
    assert_eq!(v["input_audio"]["format"], "wav");
    let wav = base64::engine::general_purpose::STANDARD
        .decode(v["input_audio"]["data"].as_str().unwrap())
        .unwrap();
    assert!(wav.starts_with(b"RIFF"));
    log.lock().unwrap().push("stt:openrouter".into());
    Json(json!({"text": "включи свет"}))
}

async fn tts_openai(State(log): State<Log>, h: HeaderMap, Json(v): Json<Value>) -> Vec<u8> {
    assert_eq!(auth(&h), "Bearer test-key");
    assert_eq!(v["response_format"], "pcm");
    log.lock()
        .unwrap()
        .push(format!("tts:openai:{}", v["input"].as_str().unwrap()));
    dotvoice::proto::pcm_to_le(&tts_pcm())
}

async fn tts_eleven(
    State(log): State<Log>,
    h: HeaderMap,
    Path(voice): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    Json(v): Json<Value>,
) -> Vec<u8> {
    assert_eq!(auth(&h), "test-key");
    assert_eq!(voice, "voice-1");
    assert_eq!(
        q.get("output_format").map(String::as_str),
        Some("pcm_24000")
    );
    log.lock()
        .unwrap()
        .push(format!("tts:elevenlabs:{}", v["text"].as_str().unwrap()));
    dotvoice::proto::pcm_to_le(&tts_pcm())
}

async fn tts_openrouter(State(log): State<Log>, h: HeaderMap, Json(v): Json<Value>) -> Vec<u8> {
    assert_eq!(auth(&h), "Bearer test-key");
    log.lock()
        .unwrap()
        .push(format!("tts:openrouter:{}", v["input"].as_str().unwrap()));
    match v["response_format"].as_str() {
        Some("wav") => {
            dotvoice::dsp::wav_encode(&dotvoice::dsp::tone(300.0, 400, 22_050, 0.3), 22_050)
        }
        Some("pcm") => dotvoice::proto::pcm_to_le(&tts_pcm()),
        other => panic!("response_format {other:?}"),
    }
}

fn sse(chunks: &[Value]) -> ([(&'static str, &'static str); 1], String) {
    let mut s = String::new();
    for c in chunks {
        s.push_str(&format!("data: {c}\n\n"));
    }
    s.push_str("data: [DONE]\n\n");
    ([("content-type", "text/event-stream")], s)
}

async fn llm(
    State(log): State<Log>,
    h: HeaderMap,
    Json(v): Json<Value>,
) -> impl IntoResponse + use<> {
    assert_eq!(auth(&h), "Bearer test-key");
    assert_eq!(v["stream"], true);
    assert_eq!(v["tools"][0]["function"]["name"], "home_assistant");
    let msgs = v["messages"].as_array().unwrap();
    if let Some(tool) = msgs.iter().find(|m| m["role"] == "tool") {
        assert_eq!(tool["content"], "Включаю свет");
        log.lock().unwrap().push("llm:answer".into());
        sse(&[
            json!({"choices": [{"delta": {"content": "Готово, свет на кухне "}}]}),
            json!({"choices": [{"delta": {"content": "включён. Что-нибудь ещё?"}}]}),
        ])
    } else {
        assert_eq!(msgs.last().unwrap()["content"], "включи свет");
        log.lock().unwrap().push("llm:tool".into());
        sse(&[
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call_1",
                "function": {"name": "home_assistant", "arguments": "{\"comm"}}]}}]}),
            json!({"choices": [{"delta": {"tool_calls": [{"index": 0,
                "function": {"arguments": "and\":\"включи свет\"}"}}]}}]}),
        ])
    }
}

async fn ha(State(log): State<Log>, h: HeaderMap, Json(v): Json<Value>) -> Json<Value> {
    assert_eq!(auth(&h), "Bearer ha-token");
    assert_eq!(v["language"], "ru");
    log.lock()
        .unwrap()
        .push(format!("ha:{}", v["text"].as_str().unwrap()));
    Json(json!({"response": {"speech": {"plain": {"speech": "Включаю свет"}}}}))
}

async fn responses(State(log): State<Log>, h: HeaderMap, Json(v): Json<Value>) -> Json<Value> {
    assert_eq!(auth(&h), "Bearer test-key");
    assert_eq!(v["tools"][0]["type"], "web_search");
    log.lock()
        .unwrap()
        .push(format!("search:{}", v["input"].as_str().unwrap()));
    Json(json!({"output": [
        {"type": "web_search_call", "status": "completed"},
        {"type": "message", "content": [{"type": "output_text", "text": "Евро стоит 95 рублей."}]}
    ]}))
}

/// OpenRouter: серверный поиск openrouter:web_search рядом с нашими инструментами.
async fn llm_openrouter(
    State(log): State<Log>,
    h: HeaderMap,
    Json(v): Json<Value>,
) -> impl IntoResponse + use<> {
    let t = v["tools"].as_array().unwrap();
    let ws = t
        .iter()
        .find(|t| t["type"] == "openrouter:web_search")
        .expect("нет openrouter:web_search");
    assert_eq!(
        ws["parameters"],
        json!({"engine": "auto", "max_results": 3})
    );
    assert!(
        !t.iter().any(|t| t["function"]["name"] == "web_search"),
        "свой поиск при серверном"
    );
    llm(State(log), h, Json(v)).await
}

fn anthropic_sse(events: &[Value]) -> ([(&'static str, &'static str); 1], String) {
    let mut s = String::new();
    for e in events {
        s.push_str(&format!(
            "event: {}\ndata: {e}\n\n",
            e["type"].as_str().unwrap()
        ));
    }
    ([("content-type", "text/event-stream")], s)
}

fn start(usage_in: u64) -> Value {
    json!({"type": "message_start", "message": {"id": "m", "role": "assistant", "content": [],
        "usage": {"input_tokens": usage_in, "output_tokens": 1}}})
}

fn stop_with(reason: &str, searches: u64) -> [Value; 2] {
    [
        json!({"type": "message_delta", "delta": {"stop_reason": reason},
            "usage": {"output_tokens": 30, "server_tool_use": {"web_search_requests": searches}}}),
        json!({"type": "message_stop"}),
    ]
}

/// Claude Messages API: поиск (pause_turn) -> инструмент home_assistant -> ответ.
async fn anthropic(
    State(log): State<Log>,
    h: HeaderMap,
    Json(v): Json<Value>,
) -> impl IntoResponse + use<> {
    assert_eq!(h["x-api-key"], "test-key");
    assert_eq!(h["anthropic-version"], "2023-06-01");
    assert_eq!(v["model"], "claude-haiku-5-5");
    assert_eq!(v["stream"], true);
    assert_eq!(v["output_config"]["effort"], "low");
    for k in ["temperature", "top_p", "top_k", "thinking"] {
        assert!(v.get(k).is_none(), "{k} не должен уходить");
    }
    let sys = v["system"].as_str().unwrap();
    assert!(
        sys.contains("intonation tags") && sys.contains("Wherever the meaning calls for it"),
        "нет правила про теги: {sys}"
    );
    let tools = v["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|t| t["name"] == "home_assistant" && t["input_schema"]["type"] == "object")
    );
    assert!(
        tools
            .iter()
            .any(|t| t
                == &json!({"type": "web_search_20250305", "name": "web_search", "max_uses": 3}))
    );
    let msgs = v["messages"].as_array().unwrap();
    assert!(msgs.iter().all(|m| m["role"] != "system"));
    let last = msgs.last().unwrap();
    if last["role"] == "user" && last["content"] == "включи свет" {
        log.lock().unwrap().push("llm:search".into());
        let mut ev = vec![
            start(100),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "Надо"}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig1"}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "server_tool_use", "id": "srv1", "name": "web_search", "input": {}}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"query\": \"свет"}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "\"}"}}),
            json!({"type": "content_block_stop", "index": 1}),
            json!({"type": "content_block_start", "index": 2, "content_block": {"type": "web_search_tool_result", "tool_use_id": "srv1",
                "content": [{"type": "web_search_result", "url": "https://example.com", "title": "t", "encrypted_content": "enc"}]}}),
            json!({"type": "content_block_stop", "index": 2}),
        ];
        ev.extend(stop_with("pause_turn", 1));
        return anthropic_sse(&ev);
    }
    if last["role"] == "assistant" {
        // Продолжение после pause_turn: блоки вернулись как есть.
        let c = &last["content"];
        assert_eq!(
            c[0],
            json!({"type": "thinking", "thinking": "Надо", "signature": "sig1"})
        );
        assert_eq!(
            c[1],
            json!({"type": "server_tool_use", "id": "srv1", "name": "web_search", "input": {"query": "свет"}})
        );
        assert_eq!(c[2]["type"], "web_search_tool_result");
        assert_eq!(c[2]["content"][0]["encrypted_content"], "enc");
        log.lock().unwrap().push("llm:tool".into());
        let mut ev = vec![
            start(200),
            json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "[chuckles] Сейчас вклю"}}),
            json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "чу, минутку."}}),
            json!({"type": "content_block_stop", "index": 0}),
            json!({"type": "content_block_start", "index": 1, "content_block": {"type": "tool_use", "id": "tu1", "name": "home_assistant", "input": {}}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "{\"comm"}}),
            json!({"type": "content_block_delta", "index": 1, "delta": {"type": "input_json_delta", "partial_json": "and\":\"включи свет\"}"}}),
            json!({"type": "content_block_stop", "index": 1}),
        ];
        ev.extend(stop_with("tool_use", 0));
        return anthropic_sse(&ev);
    }
    // Результат инструмента одним user-сообщением.
    let r = &last["content"][0];
    assert_eq!(r["type"], "tool_result");
    assert_eq!(r["tool_use_id"], "tu1");
    // Модель уже прочла поиск: дом только по новой просьбе владельца (CBH-06).
    assert!(
        r["content"].as_str().unwrap().starts_with("Not done"),
        "{}",
        r["content"]
    );
    let prev = &msgs[msgs.len() - 2];
    assert_eq!(
        prev["content"][1]["input"],
        json!({"command": "включи свет"})
    );
    log.lock().unwrap().push("llm:answer".into());
    let mut ev = vec![
        start(300),
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Готово, свет на кухне включён. Что-нибудь ещё?"}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    ev.extend(stop_with("end_turn", 0));
    anthropic_sse(&ev)
}

/// ElevenLabs v4: теги доходят до синтеза, настройки голоса по пресету.
async fn tts_eleven_v4(
    State(log): State<Log>,
    h: HeaderMap,
    Path(voice): Path<String>,
    Json(v): Json<Value>,
) -> Vec<u8> {
    assert_eq!(auth(&h), "test-key");
    assert_eq!(voice, "voice-1");
    assert_eq!(v["model_id"], "eleven_v4_turbo");
    assert_eq!(
        v["voice_settings"]["stability"]
            .as_f64()
            .map(|x| (x * 100.0).round()),
        Some(50.0)
    );
    assert_eq!(
        v["voice_settings"]["similarity_boost"]
            .as_f64()
            .map(|x| (x * 100.0).round()),
        Some(75.0)
    );
    log.lock()
        .unwrap()
        .push(format!("tts:v4:{}", v["text"].as_str().unwrap()));
    dotvoice::proto::pcm_to_le(&tts_pcm())
}

async fn fake_http() -> (String, Log) {
    let log: Log = Arc::default();
    let app = Router::new()
        .route("/oa/audio/transcriptions", post(stt_openai))
        .route("/oa/audio/speech", post(tts_openai))
        .route("/oa/chat/completions", post(llm))
        .route("/oa/responses", post(responses))
        .route("/openrouter.ai/chat/completions", post(llm_openrouter))
        .route("/an/messages", post(anthropic))
        .route("/v4/v1/text-to-speech/{voice}/stream", post(tts_eleven_v4))
        .route("/v1/speech-to-text", post(stt_eleven))
        .route("/v1/text-to-speech/{voice}/stream", post(tts_eleven))
        .route("/or/audio/transcriptions", post(stt_openrouter))
        .route("/or/audio/speech", post(tts_openrouter))
        .route("/api/conversation/process", post(ha))
        .with_state(Arc::clone(&log));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (format!("http://{addr}"), log)
}

// ---------------- pipeline ----------------

fn pipeline_toml(base: &str, provider: &str) -> String {
    let (stt_base, stt_model, tts_base, tts_extra) = match provider {
        "openai" => (
            format!("{base}/oa"),
            "gpt-4o-mini-transcribe",
            format!("{base}/oa"),
            "",
        ),
        "elevenlabs" => (
            base.to_string(),
            "scribe_v2",
            base.to_string(),
            "voice = \"voice-1\"\nmodel = \"eleven_flash_v2_5\"",
        ),
        "openrouter" => (
            format!("{base}/or"),
            "openai/gpt-4o-transcribe",
            format!("{base}/or"),
            "",
        ),
        "openrouter-wav" => (
            format!("{base}/or"),
            "openai/gpt-4o-transcribe",
            format!("{base}/or"),
            "format = \"wav\"",
        ),
        _ => unreachable!(),
    };
    let p = provider.trim_end_matches("-wav");
    let llm_base = if provider == "openrouter" {
        format!("{base}/openrouter.ai")
    } else {
        format!("{base}/oa")
    };
    format!(
        r#"
engine = "pipeline"
[pipeline]
silence_ms = 500
[pipeline.stt]
provider = "{p}"
base_url = "{stt_base}"
model = "{stt_model}"
api_key_env = "DV_TEST_KEY"
[pipeline.llm]
base_url = "{llm_base}"
model = "test-model"
api_key_env = "DV_TEST_KEY"
[pipeline.tts]
provider = "{p}"
base_url = "{tts_base}"
api_key_env = "DV_TEST_KEY"
{tts_extra}
[home_assistant]
enabled = true
url = "{base}"
token_env = "DV_TEST_HA"
"#
    )
}

/// Звонок конвейера: фраза в микрофон, ждём звук ответа.
async fn drive(cfg: Config, log: &Log, what: &str) -> Vec<String> {
    Engine::from_config(&cfg).unwrap();
    let (io, mut ch) = engine::channels();
    let task = engine::spawn(CallParams::new(Runtime::in_memory(cfg.clone()), "t"), io);
    let mic = ch.mic_tx.clone();
    tokio::spawn(async move {
        let mut audio = dotvoice::dsp::tone(440.0, 800, 16_000, 0.3);
        audio.extend(vec![0i16; 16_000]);
        for c in audio.chunks(1280) {
            if mic.send(c.to_vec()).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // Дальше тишина, пока звонок идёт.
        while mic.send(vec![0i16; 1280]).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    });
    let mut loud = 0usize;
    let mut speaking = false;
    let mut errors = vec![];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline && loud < 2 * 19_000 {
        tokio::select! {
            Some(pcm) = ch.spk_rx.recv() => {
                if dotvoice::dsp::rms(&pcm) > 0.05 { loud += pcm.len(); }
            }
            Some(ev) = ch.evt_rx.recv() => match ev {
                ServerMsg::State { state } if state == "speaking" => speaking = true,
                ServerMsg::Error { message } => errors.push(message),
                _ => {}
            },
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
    // Звук мог прийти раньше, чем цикл дошёл до события.
    while let Ok(ev) = ch.evt_rx.try_recv() {
        speaking |= matches!(ev, ServerMsg::State { state } if state == "speaking");
    }
    let _ = ch.stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let log = log.lock().unwrap().clone();
    assert!(errors.is_empty(), "{what}: ошибки {errors:?}, лог {log:?}");
    assert!(speaking, "{what}: нет state speaking, лог {log:?}");
    assert!(
        loud >= 2 * 19_000,
        "{what}: звука мало ({loud}), лог {log:?}"
    );
    log
}

async fn run_pipeline(provider: &str) {
    env();
    let (base, log) = fake_http().await;
    let cfg = Config::parse(&pipeline_toml(&base, provider)).unwrap();
    let log = drive(cfg, &log, provider).await;
    let provider = provider.trim_end_matches("-wav");
    assert_eq!(log[0], format!("stt:{provider}"), "{log:?}");
    assert_eq!(log[1], "llm:tool", "{log:?}");
    assert_eq!(log[2], "ha:включи свет", "{log:?}");
    assert_eq!(log[3], "llm:answer", "{log:?}");
    let tts: Vec<_> = log
        .iter()
        .filter(|l| l.starts_with(&format!("tts:{provider}:")))
        .collect();
    assert_eq!(tts.len(), 2, "две фразы: {log:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn pipeline_openai() {
    run_pipeline("openai").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pipeline_elevenlabs() {
    run_pipeline("elevenlabs").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pipeline_openrouter() {
    run_pipeline("openrouter").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pipeline_openrouter_wav() {
    run_pipeline("openrouter-wav").await;
}

/// Claude (Messages API): серверный поиск с pause_turn, инструмент, ответ;
/// голос ElevenLabs v4 Turbo получает теги, история — без тегов.
#[tokio::test(flavor = "multi_thread")]
async fn pipeline_claude_search_and_tags() {
    env();
    let (base, log) = fake_http().await;
    let cfg = Config::parse(&format!(
        r#"
engine = "pipeline"
[pipeline]
silence_ms = 500
[pipeline.stt]
provider = "openai"
base_url = "{base}/oa"
api_key_env = "DV_TEST_KEY"
[pipeline.llm]
provider = "anthropic"
base_url = "{base}/an"
api_key_env = "DV_TEST_KEY"
[pipeline.tts]
provider = "elevenlabs"
base_url = "{base}/v4"
model = "eleven_v4_turbo"
voice = "voice-1"
similarity = 0.75
api_key_env = "DV_TEST_KEY"
[home_assistant]
enabled = true
url = "{base}"
token_env = "DV_TEST_HA"
"#
    ))
    .unwrap();
    let log = drive(cfg, &log, "claude").await;
    let flow: Vec<_> = log.iter().filter(|l| !l.starts_with("tts:")).collect();
    assert_eq!(
        flow,
        [
            "stt:openai",
            "llm:search",
            "llm:tool",
            // После поиска в том же ходе дом не трогаем (CBH-06).
            "llm:answer"
        ],
        "{log:?}"
    );
    let tts: Vec<_> = log.iter().filter(|l| l.starts_with("tts:v4:")).collect();
    assert_eq!(
        tts[0], "tts:v4:[chuckles] Сейчас включу, минутку.",
        "{log:?}"
    );
    assert!(tts.iter().any(|t| t.contains("Готово")), "{log:?}");
}

// ---------------- openai_realtime ----------------

async fn fake_realtime(log: Log) -> String {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let (s, _) = l.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_hdr_async(
            s,
            |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
             resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                assert_eq!(req.uri().path(), "/v1/realtime");
                assert_eq!(req.uri().query(), Some("model=gpt-realtime-2.1"));
                assert_eq!(req.headers()["authorization"], "Bearer test-key");
                Ok(resp)
            },
        )
        .await
        .unwrap();
        let mut appended = 0;
        let mut sent_audio = false;
        while let Some(Ok(m)) = ws.next().await {
            let Message::Text(t) = m else { continue };
            let v: Value = serde_json::from_str(t.as_str()).unwrap();
            let kind = v["type"].as_str().unwrap().to_string();
            log.lock().unwrap().push(kind.clone());
            match kind.as_str() {
                "session.update" => {
                    let s = &v["session"];
                    assert_eq!(s["type"], "realtime");
                    assert_eq!(s["audio"]["input"]["format"]["rate"], 24_000);
                    assert_eq!(s["audio"]["output"]["voice"], "marin");
                    let names: Vec<_> = s["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|t| t["name"].as_str().unwrap().to_string())
                        .collect();
                    assert!(names.contains(&"home_assistant".to_string()), "{names:?}");
                    // Встроенного поиска у Realtime нет: свой инструмент.
                    assert!(names.contains(&"web_search".to_string()), "{names:?}");
                }
                "input_audio_buffer.append" => {
                    appended += 1;
                    if appended == 3 && !sent_audio {
                        sent_audio = true;
                        let mut out = vec![json!({"type": "response.created"}).to_string()];
                        let pcm = dotvoice::proto::pcm_to_le(&tts_pcm());
                        for c in pcm.chunks(4800) {
                            out.push(
                                json!({"type": "response.output_audio.delta",
                                "delta": base64::engine::general_purpose::STANDARD.encode(c)})
                                .to_string(),
                            );
                        }
                        out.push(
                            json!({"type": "response.function_call_arguments.done",
                            "call_id": "c1", "name": "home_assistant",
                            "arguments": "{\"command\":\"включи свет\"}"})
                            .to_string(),
                        );
                        out.push(
                            json!({"type": "response.function_call_arguments.done",
                            "call_id": "c2", "name": "web_search",
                            "arguments": "{\"query\":\"курс евро\"}"})
                            .to_string(),
                        );
                        for o in out {
                            ws.send(Message::text(o)).await.unwrap();
                        }
                    }
                }
                "conversation.item.create" => {
                    assert_eq!(v["item"]["type"], "function_call_output");
                    match v["item"]["call_id"].as_str().unwrap() {
                        "c1" => assert_eq!(v["item"]["output"], "Включаю свет"),
                        "c2" => assert_eq!(
                            v["item"]["output"],
                            dotvoice::tools::wrap_external("Евро стоит 95 рублей.")
                        ),
                        other => panic!("call_id {other}"),
                    }
                }
                "response.create" => {
                    ws.send(Message::text(json!({"type": "response.done"}).to_string()))
                        .await
                        .unwrap();
                }
                _ => {}
            }
        }
    });
    format!("ws://{addr}/v1/realtime")
}

#[tokio::test(flavor = "multi_thread")]
async fn openai_realtime_fake() {
    env();
    let (base, http_log) = fake_http().await;
    let ws_log: Log = Arc::default();
    let url = fake_realtime(Arc::clone(&ws_log)).await;
    let cfg = Config::parse(&format!(
        r#"
engine = "openai_realtime"
[openai_realtime]
url = "{url}"
api_key_env = "DV_TEST_KEY"
[web_search]
base_url = "{base}/oa"
api_key_env = "DV_TEST_KEY"
[home_assistant]
enabled = true
url = "{base}"
token_env = "DV_TEST_HA"
"#
    ))
    .unwrap();
    Engine::from_config(&cfg).unwrap();
    let (io, mut ch) = engine::channels();
    let task = engine::spawn(CallParams::new(Runtime::in_memory(cfg.clone()), "t"), io);
    let mic = ch.mic_tx.clone();
    tokio::spawn(async move {
        while mic
            .send(dotvoice::dsp::tone(440.0, 80, 16_000, 0.3))
            .await
            .is_ok()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let mut loud = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline {
        let done = ws_log
            .lock()
            .unwrap()
            .iter()
            .filter(|k| *k == "response.create")
            .count()
            >= 2;
        if done && loud >= 19_000 {
            break;
        }
        tokio::select! {
            Some(pcm) = ch.spk_rx.recv() => {
                if dotvoice::dsp::rms(&pcm) > 0.05 { loud += pcm.len(); }
            }
            Some(ev) = ch.evt_rx.recv() => {
                if let ServerMsg::Error { message } = ev { panic!("ошибка: {message}"); }
            }
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
    let _ = ch.stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    let ws_log = ws_log.lock().unwrap().clone();
    assert_eq!(ws_log[0], "session.update", "{ws_log:?}");
    assert!(
        ws_log.iter().any(|k| k == "conversation.item.create"),
        "{ws_log:?}"
    );
    assert!(ws_log.iter().any(|k| k == "response.create"), "{ws_log:?}");
    let mut hl = http_log.lock().unwrap().clone();
    hl.sort();
    assert_eq!(
        hl,
        vec!["ha:включи свет".to_string(), "search:курс евро".to_string()]
    );
    // 400 мс при 24 kHz -> 48 kHz = 19200 сэмплов.
    assert!(loud >= 19_000, "звук ответа не дошёл: {loud}");
}

// ---------------- edge ----------------

async fn recv_json(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    kind: &str,
) -> Value {
    let fut = async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    if v["type"] == kind {
                        return v;
                    }
                }
                Some(Ok(_)) => {}
                other => panic!("control закрыт: {other:?}"),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), fut)
        .await
        .unwrap_or_else(|_| panic!("не дождался {kind}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn edge_with_fake_echo() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let section = EdgeSection {
        listen: format!("127.0.0.1:{port}"),
        idle_s: 3,
        ..Default::default()
    };
    let rt = Runtime::in_memory(Config::parse("engine = \"mock\"").unwrap());
    tokio::spawn(dotvoice::edge::serve(Arc::new(section), rt));
    tokio::time::sleep(Duration::from_millis(200)).await;

    let (mut ctl, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/control"))
        .await
        .unwrap();
    let (data, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/data"))
        .await
        .unwrap();
    let (mut data_tx, mut data_rx) = data.split();
    ctl.send(Message::text(
        json!({"type": "register", "device_id": "echo-test", "capabilities": ["oww_local_only"]})
            .to_string(),
    ))
    .await
    .unwrap();
    // EchoMuse требует, чтобы самым первым сообщением после register был ack, не ping.
    let first_msg = tokio::time::timeout(Duration::from_secs(5), ctl.next())
        .await
        .expect("не дождался первого сообщения")
        .unwrap()
        .unwrap();
    let ack: Value = serde_json::from_str(first_msg.into_text().unwrap().as_str()).unwrap();
    assert_eq!(ack["type"], "ack", "первым пришёл не ack: {ack}");
    assert_eq!(ack["features"][0], "listen_session");
    let config = recv_json(&mut ctl, "config").await;
    assert_eq!(config["owwOnDevice"], "on");
    assert_eq!(config["owwModel"], "hey_jarvis_v0.1");

    // В приватном режиме EchoMuse присылает identify на /data и listen_state="local":
    // dotvoice должен послать mic_start (без lock_mic), чтобы запустился локальный openWakeWord.
    data_tx
        .send(Message::text(
            json!({"type": "identify", "device_id": "echo-test"}).to_string(),
        ))
        .await
        .unwrap();
    ctl.send(Message::text(
        json!({"type": "listen_state", "state": "local", "reason": ""}).to_string(),
    ))
    .await
    .unwrap();
    let arm = recv_json(&mut ctl, "mic_start").await;
    assert!(
        arm.get("lock_mic").is_none(),
        "idle mic_start не должен ставить lock_mic: {arm}"
    );

    ctl.send(Message::text(
        json!({"type": "oww_wake", "session": 7, "score": 0.9}).to_string(),
    ))
    .await
    .unwrap();
    assert_eq!(recv_json(&mut ctl, "listen_ack").await["session"], 7);

    // Говорим в сессию 7 (кадры 0x07), потом молчим.
    tokio::spawn(async move {
        let mut audio = dotvoice::dsp::tone(440.0, 600, 16_000, 0.3);
        audio.extend(vec![0i16; 16_000]);
        for (seq, c) in audio.chunks(320).enumerate() {
            let mut f = vec![0x07];
            f.extend_from_slice(&7u32.to_be_bytes());
            f.extend_from_slice(&(seq as u16).to_be_bytes());
            f.extend_from_slice(&dotvoice::proto::pcm_to_le(c));
            if data_tx.send(Message::binary(f)).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });

    // Эхо mock-движка должно вернуться кадрами 0x02 по 4096 байт.
    let mut frames = 0usize;
    let mut loud_frames = 0usize;
    let mut eos = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while tokio::time::Instant::now() < deadline && !eos {
        match tokio::time::timeout(Duration::from_secs(1), data_rx.next()).await {
            Ok(Some(Ok(Message::Binary(b)))) => match b[0] {
                0x02 => {
                    assert_eq!(b.len(), 1 + 4096);
                    frames += 1;
                    let pcm = dotvoice::proto::pcm_from_le(&b[1..]);
                    if dotvoice::dsp::rms(&pcm) > 0.05 {
                        loud_frames += 1;
                    }
                }
                0x03 => eos = true,
                _ => {}
            },
            Ok(None) => break,
            _ => {}
        }
    }
    assert!(frames >= 24, "мало кадров динамика: {frames}");
    // 600 мс эха ≈ 14 кадров по 42.7 мс.
    assert!(
        loud_frames >= 10,
        "эхо не вернулось: {loud_frames} громких кадров"
    );
    assert!(eos, "нет EOS 0x03 после тишины (idle_s)");
    assert_eq!(recv_json(&mut ctl, "listen_close").await["session"], 7);
    // После звонка в приватном режиме локальный wake-поток микрофона подтверждается mic_start.
    let rearm = recv_json(&mut ctl, "mic_start").await;
    assert!(rearm.get("lock_mic").is_none());
}

/// Ход уже закончился (TTS отдал весь звук), а динамик ещё доигрывает ответ:
/// эхо в микрофоне не уходит в распознавание, а человек, заговоривший поверх
/// ответа, не теряется (docs/plan-echo-noise.md, случай 08.12.2026).
#[tokio::test(flavor = "multi_thread")]
async fn pipeline_ignores_own_speech_while_speaker_plays() {
    env();
    let (base, log) = fake_http().await;
    let cfg = Config::parse(&pipeline_toml(&base, "openai")).unwrap();
    let (io, mut ch) = engine::channels();
    let task = engine::spawn(CallParams::new(Runtime::in_memory(cfg), "t"), io);
    let stts = |log: &Log| {
        log.lock()
            .unwrap()
            .iter()
            .filter(|l| l.as_str() == "stt:openai")
            .count()
    };
    async fn phrase(mic: &tokio::sync::mpsc::Sender<Vec<i16>>) {
        let mut a = dotvoice::dsp::tone(440.0, 800, 16_000, 0.3);
        a.extend(vec![0i16; 16_000]);
        for c in a.chunks(1280) {
            mic.send(c.to_vec()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    // Ждём, пока ход закончится: движок снова слушает.
    async fn until_listening(ch: &mut engine::CallChannels) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut thought = false;
        while tokio::time::Instant::now() < deadline {
            tokio::select! {
                Some(_) = ch.spk_rx.recv() => {}
                Some(ev) = ch.evt_rx.recv() => match ev {
                    ServerMsg::State { state } if state == "thinking" => thought = true,
                    ServerMsg::State { state } if state == "listening" && thought => return,
                    _ => {}
                },
            }
        }
        panic!("ход не закончился");
    }
    let mic = ch.mic_tx.clone();
    phrase(&mic).await;
    until_listening(&mut ch).await;
    assert_eq!(stts(&log), 1);

    let llms = |log: &Log| {
        log.lock()
            .unwrap()
            .iter()
            .filter(|l| l.as_str() == "llm:tool")
            .count()
    };
    // Динамик играет, эхо в микрофоне (тон 0,3 ≈ rms 0,21) тише порога:
    // ожидаемое эхо 0,1 × 3. В распознавание не идёт.
    ch.cmd_tx
        .send(engine::Command::Speaker {
            playing: true,
            echo_rms: 0.1,
        })
        .await
        .unwrap();
    phrase(&mic).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        stts(&log),
        1,
        "эхо ушло в распознавание: {:?}",
        log.lock().unwrap()
    );

    // Эха мало (0,01), человек говорит поверх ответа: фраза распознаётся,
    // перебивания нет (barge_in выключен) — ответ на неё после конца звука.
    ch.cmd_tx
        .send(engine::Command::Speaker {
            playing: true,
            echo_rms: 0.01,
        })
        .await
        .unwrap();
    phrase(&mic).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while stts(&log) < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(stts(&log), 2, "фраза поверх ответа не распознана");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(llms(&log), 1, "ответ не дождался конца звука");
    ch.cmd_tx
        .send(engine::Command::Speaker {
            playing: false,
            echo_rms: 0.0,
        })
        .await
        .unwrap();
    until_listening(&mut ch).await;
    assert_eq!(llms(&log), 2, "фраза поверх ответа потерялась");
    assert_eq!(stts(&log), 2, "фраза распознана дважды");

    // Тишина после ответа: человек слышен как обычно.
    phrase(&mic).await;
    until_listening(&mut ch).await;
    assert_eq!(stts(&log), 3);
    let _ = ch.stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
}

/// Перебивание включено: человек поверх ответа — колонка приглушает себя,
/// проверяет фразу распознаванием, обрывает ответ и отвечает на неё.
#[tokio::test(flavor = "multi_thread")]
async fn pipeline_soft_barge_in() {
    env();
    let (base, log) = fake_http().await;
    let toml = pipeline_toml(&base, "openai").replace(
        "[pipeline]\nsilence_ms = 500\n",
        "[pipeline]\nsilence_ms = 500\nbarge_in = true\n",
    );
    assert!(toml.contains("barge_in = true"));
    let cfg = Config::parse(&toml).unwrap();
    let (io, mut ch) = engine::channels();
    let task = engine::spawn(CallParams::new(Runtime::in_memory(cfg), "t"), io);
    let count = |log: &Log, what: &str| {
        log.lock()
            .unwrap()
            .iter()
            .filter(|l| l.as_str() == what)
            .count()
    };
    let mic = ch.mic_tx.clone();
    let say = |mic: tokio::sync::mpsc::Sender<Vec<i16>>| async move {
        let mut a = dotvoice::dsp::tone(440.0, 800, 16_000, 0.3);
        a.extend(vec![0i16; 16_000]);
        for c in a.chunks(1280) {
            mic.send(c.to_vec()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    say(mic.clone()).await;
    // Первый ход до конца.
    let mut events = vec![];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while count(&log, "llm:answer") < 1 && tokio::time::Instant::now() < deadline {
        tokio::select! {
            Some(_) = ch.spk_rx.recv() => {}
            Some(ev) = ch.evt_rx.recv() => events.push(ev),
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    while let Ok(ev) = ch.evt_rx.try_recv() {
        events.push(ev);
    }
    events.clear();
    ch.cmd_tx
        .send(engine::Command::Speaker {
            playing: true,
            echo_rms: 0.01,
        })
        .await
        .unwrap();
    say(mic.clone()).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while count(&log, "llm:answer") < 2 && tokio::time::Instant::now() < deadline {
        tokio::select! {
            Some(_) = ch.spk_rx.recv() => {}
            Some(ev) = ch.evt_rx.recv() => events.push(ev),
            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(ev) = ch.evt_rx.try_recv() {
        events.push(ev);
    }
    let pos = |m: &ServerMsg| events.iter().position(|e| e == m);
    let duck = pos(&ServerMsg::SpeakerDuck { on: true })
        .unwrap_or_else(|| panic!("не приглушил ответ: {events:?} {:?}", log.lock().unwrap()));
    let unduck = pos(&ServerMsg::SpeakerDuck { on: false }).expect("не вернул громкость");
    let int = pos(&ServerMsg::Interrupt).expect("не оборвал ответ");
    assert!(duck < unduck && unduck <= int, "{events:?}");
    assert_eq!(count(&log, "stt:openai"), 2, "фраза распознана не один раз");
    assert_eq!(count(&log, "llm:answer"), 2, "на фразу не ответил");
    let _ = ch.stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
}

/// Рваные щелчки (эхо 08.12.2026: 100–140 мс громкого за 2 с) внутри длинных
/// кадров Echo — не фраза: речь считается по блокам 20 мс, а не кадрами целиком.
#[tokio::test(flavor = "multi_thread")]
async fn pipeline_ignores_short_clicks() {
    env();
    let (base, log) = fake_http().await;
    let cfg = Config::parse(&pipeline_toml(&base, "openai")).unwrap();
    let (io, ch) = engine::channels();
    let task = engine::spawn(CallParams::new(Runtime::in_memory(cfg), "t"), io);
    // Кадры по 80 мс; в семи первые 20 мс громкие — 140 мс, но не подряд.
    for i in 0..42 {
        let mut f = vec![0i16; 1280];
        if i % 6 == 1 {
            f[..320].copy_from_slice(&dotvoice::dsp::tone(440.0, 20, 16_000, 0.3)[..320]);
        }
        ch.mic_tx.send(f).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for _ in 0..20 {
        ch.mic_tx.send(vec![0i16; 1280]).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !log.lock().unwrap().iter().any(|l| l.starts_with("stt:")),
        "щелчки ушли в распознавание: {:?}",
        log.lock().unwrap()
    );
    let _ = ch.stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
}

/// «Стоп» хозяина — 120 мс громкого. После ответа он кладёт трубку, а другой
/// такой же короткий кусок остаётся без ответа.
#[tokio::test(flavor = "multi_thread")]
async fn pipeline_hears_a_short_stop_after_an_answer() {
    env();
    let count = |log: &Log, what: &str| {
        log.lock().unwrap().iter().filter(|l| l.starts_with(what)).count()
    };
    for (model, stops) in [("stop-if-short", true), ("gpt-4o-mini-transcribe", false)] {
        let (base, log) = fake_http().await;
        let toml = pipeline_toml(&base, "openai").replace("gpt-4o-mini-transcribe", model);
        assert!(toml.contains(model));
        let (io, mut ch) = engine::channels();
        let rt = Runtime::in_memory(Config::parse(&toml).unwrap());
        let task = engine::spawn(CallParams::new(rt, "t"), io);
        let mic = ch.mic_tx.clone();
        let say = async |ms: u32| {
            let n = ms as usize * 16;
            let mut pcm = dotvoice::dsp::tone(440.0, ms, 16_000, 0.3)[..n].to_vec();
            pcm.resize(n + 16_000, 0);
            for f in pcm.chunks(320) {
                // После «стоп» звонок кончается раньше, чем тишина за словом.
                let _ = mic.send(f.to_vec()).await;
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        say(1500).await;
        // Ждём конца первого хода.
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(ServerMsg::Turn { .. }) = ch.evt_rx.recv().await {
                    break;
                }
            }
        })
        .await
        .expect("нет первого ответа");
        while ch.spk_rx.try_recv().is_ok() {}
        let llm = count(&log, "llm:answer");
        say(120).await;
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(count(&log, "stt:openai"), 2, "{model}: короткое не распознано");
        assert_eq!(count(&log, "llm:answer"), llm, "{model}: ответ на короткое");
        assert_eq!(task.is_finished(), stops, "{model}");
        let _ = ch.stop_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
    }
}
