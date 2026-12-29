//! Каталог моделей и голосов для веб-страницы (W3, W4, W5).
//! Единый источник: запросы к API провайдеров + кэш 10 минут + встроенные таблицы.

use crate::config::{Config, LlmProvider, SttProvider, TtsProvider, secret_opt};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CACHE_TTL: Duration = Duration::from_secs(600);
const NEW_DAYS_S: i64 = 30 * 86_400;
const OPENROUTER_BASE: &str = "https://openrouter.ai/api/v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelEntry {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<i64>,
    #[serde(default)]
    pub recommended: bool,
    #[serde(default)]
    pub new: bool,
    #[serde(default)]
    pub deprecated: bool,
    #[serde(default = "default_true")]
    pub access: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_thinking: Option<bool>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelsResponse {
    pub models: Vec<ModelEntry>,
    #[serde(default)]
    pub default: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn is_new(created: Option<i64>) -> bool {
    created.is_some_and(|ts| {
        let now = now_unix();
        ts > 0 && now.saturating_sub(ts) <= NEW_DAYS_S
    })
}

fn parse_rfc3339_unix(s: &str) -> Option<i64> {
    s.parse::<jiff::Timestamp>().ok().map(|t| t.as_second())
}

struct BuiltinMeta {
    id: &'static str,
    name: &'static str,
    note: &'static str,
    recommended: bool,
    deprecated: bool,
    supports_thinking: Option<bool>,
}

fn builtin_meta(part: &str, provider: &str) -> &'static [BuiltinMeta] {
    match (part, provider) {
        ("voice", "gemini_live") => &[
            BuiltinMeta {
                id: "auto",
                name: "Авто (новейшая Live)",
                note: "самая новая Live-модель вашего ключа",
                recommended: true,
                deprecated: false,
                supports_thinking: Some(true),
            },
            BuiltinMeta {
                id: "gemini-2.5-flash-native-audio-latest",
                name: "Gemini 2.5 Flash Live",
                note: "быстрая, живой голос, работает на бесплатном ключе",
                recommended: true,
                deprecated: false,
                supports_thinking: Some(false),
            },
            BuiltinMeta {
                id: "gemini-3.1-flash-live-preview",
                name: "Gemini 3.1 Flash Live",
                note: "превью-модель нового поколения",
                recommended: false,
                deprecated: false,
                supports_thinking: Some(true),
            },
            BuiltinMeta {
                id: "gemini-4-live",
                name: "Gemini 4 Live",
                note: "новейшая Live-модель",
                recommended: false,
                deprecated: false,
                supports_thinking: Some(true),
            },
            BuiltinMeta {
                id: "gemini-3.8-live",
                name: "Gemini 3.8 Live",
                note: "без уровня размышлений",
                recommended: false,
                deprecated: false,
                supports_thinking: Some(false),
            },
        ],
        ("voice", "openai_realtime") => &[
            BuiltinMeta {
                id: "gpt-realtime-2.1",
                name: "GPT Realtime 2.1",
                note: "быстрый диалог голосом",
                recommended: true,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "gpt-realtime",
                name: "GPT Realtime",
                note: "базовая голосовая модель",
                recommended: false,
                deprecated: false,
                supports_thinking: None,
            },
        ],
        ("stt", "openai") => &[
            BuiltinMeta {
                id: "gpt-4o-mini-transcribe",
                name: "GPT-4o mini Transcribe",
                note: "быстрое и дешёвое распознавание",
                recommended: true,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "gpt-4o-transcribe",
                name: "GPT-4o Transcribe",
                note: "максимальная точность",
                recommended: false,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "whisper-1",
                name: "Whisper v1",
                note: "классическая модель",
                recommended: false,
                deprecated: true,
                supports_thinking: None,
            },
        ],
        ("stt", "elevenlabs") => &[
            BuiltinMeta {
                id: "scribe_v3",
                name: "Scribe v3",
                note: "новейшее распознавание ElevenLabs",
                recommended: true,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "scribe_v2",
                name: "Scribe v2",
                note: "прошлое поколение",
                recommended: false,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "scribe_v1",
                name: "Scribe v1",
                note: "стабильное распознавание",
                recommended: false,
                deprecated: false,
                supports_thinking: None,
            },
        ],
        ("stt", "openrouter") => &[BuiltinMeta {
            id: "google/gemini-2.5-flash",
            name: "Gemini 2.5 Flash",
            note: "быстрое распознавание аудио",
            recommended: true,
            deprecated: false,
            supports_thinking: None,
        }],
        ("llm", "anthropic") => &[
            BuiltinMeta {
                id: "claude-haiku-5-5",
                name: "Claude Haiku 5.5",
                note: "быстрая, для голоса",
                recommended: true,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "claude-sonnet-5-5",
                name: "Claude Sonnet 5.5",
                note: "баланс ума и скорости",
                recommended: false,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "claude-opus-5-5",
                name: "Claude Opus 5.5",
                note: "максимальное качество, медленнее",
                recommended: false,
                deprecated: false,
                supports_thinking: None,
            },
        ],
        ("llm", "openai") => &[
            BuiltinMeta {
                id: "gpt-5-mini",
                name: "GPT-5 mini",
                note: "быстрая, для голоса",
                recommended: true,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "gpt-5",
                name: "GPT-5",
                note: "умнее, но медленнее",
                recommended: false,
                deprecated: false,
                supports_thinking: None,
            },
        ],
        ("llm", "openrouter") => &[
            BuiltinMeta {
                id: "anthropic/claude-haiku-4.5",
                name: "Claude Haiku 4.5",
                note: "быстрая, для голоса",
                recommended: true,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "google/gemini-2.5-flash",
                name: "Gemini 2.5 Flash",
                note: "очень быстрая и недорогая",
                recommended: true,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "openai/gpt-5-mini",
                name: "GPT-5 mini",
                note: "быстрая модель OpenAI",
                recommended: false,
                deprecated: false,
                supports_thinking: None,
            },
        ],
        ("tts", "elevenlabs") => &[
            BuiltinMeta {
                id: "eleven_flash_v2_5",
                name: "Flash v2.5",
                note: "самая быстрая, хорошо говорит по-русски",
                recommended: true,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "eleven_v4_turbo",
                name: "v4 Turbo",
                note: "быстрая, понимает теги интонации",
                recommended: true,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "eleven_v4",
                name: "v4",
                note: "высокое качество, с тегами интонации",
                recommended: false,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "eleven_v3",
                name: "v3",
                note: "выразительная, с тегами интонации",
                recommended: false,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "eleven_multilingual_v2",
                name: "Multilingual v2",
                note: "классическая мультиязычная",
                recommended: false,
                deprecated: true,
                supports_thinking: None,
            },
        ],
        ("tts", "openai") => &[
            BuiltinMeta {
                id: "gpt-4o-mini-tts",
                name: "GPT-4o mini TTS",
                note: "естественная интонация, 13 голосов",
                recommended: true,
                deprecated: false,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "tts-1",
                name: "TTS-1",
                note: "быстрая, 9 голосов",
                recommended: false,
                deprecated: true,
                supports_thinking: None,
            },
            BuiltinMeta {
                id: "tts-1-hd",
                name: "TTS-1 HD",
                note: "выше качество, 9 голосов",
                recommended: false,
                deprecated: true,
                supports_thinking: None,
            },
        ],
        ("tts", "openrouter") => &[BuiltinMeta {
            id: "google/gemini-3.8-flash-lite-tts",
            name: "Gemini 3.8 Flash Lite TTS",
            note: "озвучка через OpenRouter",
            recommended: true,
            deprecated: false,
            supports_thinking: None,
        }],
        _ => &[],
    }
}

fn builtin_entries(part: &str, provider: &str) -> Vec<ModelEntry> {
    builtin_meta(part, provider)
        .iter()
        .map(|m| ModelEntry {
            id: m.id.into(),
            name: m.name.into(),
            note: m.note.into(),
            created: None,
            recommended: m.recommended,
            new: false,
            deprecated: m.deprecated,
            access: true,
            supports_thinking: m.supports_thinking,
        })
        .collect()
}

fn enrich_from_builtin(part: &str, provider: &str, entry: &mut ModelEntry) {
    if let Some(m) = builtin_meta(part, provider)
        .iter()
        .find(|x| x.id == entry.id)
    {
        if entry.name.is_empty() || entry.name == entry.id {
            entry.name = m.name.into();
        }
        if entry.note.is_empty() {
            entry.note = m.note.into();
        }
        entry.recommended = entry.recommended || m.recommended;
        entry.deprecated = entry.deprecated || m.deprecated;
        if entry.supports_thinking.is_none() {
            entry.supports_thinking = m.supports_thinking;
        }
    }
}

/// Модель по умолчанию, которую dotvoice реально возьмёт при пустом поле.
pub fn default_model_for(cfg: &Config, part: &str, provider: &str) -> String {
    match (part, provider) {
        ("voice", "gemini_live") => cfg.gemini_live.model.clone(),
        ("voice", "openai_realtime") => cfg.openai_realtime.model.clone(),
        ("stt", "openai") => {
            if cfg.pipeline.stt.provider == SttProvider::Openai {
                cfg.pipeline.stt.model.clone()
            } else {
                crate::config::SttSection::default().model
            }
        }
        ("stt", "elevenlabs") => {
            if cfg.pipeline.stt.provider == SttProvider::Elevenlabs {
                cfg.pipeline.stt.model.clone()
            } else {
                "scribe_v3".into()
            }
        }
        ("stt", "openrouter") => {
            if cfg.pipeline.stt.provider == SttProvider::Openrouter {
                cfg.pipeline.stt.model.clone()
            } else {
                "google/gemini-2.5-flash".into()
            }
        }
        ("llm", "anthropic") => {
            if cfg.pipeline.llm.provider == LlmProvider::Anthropic {
                cfg.pipeline.llm.model().to_string()
            } else {
                "claude-haiku-5-5".into()
            }
        }
        ("llm", "openai") => {
            if cfg.pipeline.llm.provider == LlmProvider::Openai
                && cfg.pipeline.llm.base().contains("api.openai.com")
            {
                cfg.pipeline.llm.model().to_string()
            } else {
                "gpt-5-mini".into()
            }
        }
        ("llm", "openrouter") => {
            if cfg.pipeline.llm.provider == LlmProvider::Openai
                && cfg.pipeline.llm.base().contains("openrouter.ai")
            {
                cfg.pipeline.llm.model().to_string()
            } else {
                "openai/gpt-5-mini".into()
            }
        }
        ("llm", "local") => cfg.pipeline.llm.model().to_string(),
        ("tts", "elevenlabs") => {
            if cfg.pipeline.tts.provider == TtsProvider::Elevenlabs {
                cfg.pipeline.tts.model.clone()
            } else {
                "eleven_v4_turbo".into()
            }
        }
        ("tts", "openai") => {
            if cfg.pipeline.tts.provider == TtsProvider::Openai {
                cfg.pipeline.tts.model.clone()
            } else {
                "gpt-4o-mini-tts".into()
            }
        }
        ("tts", "openrouter") => {
            if cfg.pipeline.tts.provider == TtsProvider::Openrouter {
                cfg.pipeline.tts.model.clone()
            } else {
                "google/gemini-3.8-flash-lite-tts".into()
            }
        }
        ("tts", "piper") | ("tts", "command") => cfg.pipeline.tts.model.clone(),
        _ => String::new(),
    }
}

fn cache_store() -> &'static Mutex<HashMap<String, (Instant, ModelsResponse)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, ModelsResponse)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn openai_base_and_key(cfg: &Config, part: &str) -> (String, String) {
    match part {
        "voice" => (
            "https://api.openai.com/v1".into(),
            cfg.openai_realtime.api_key_env.clone(),
        ),
        "stt" if cfg.pipeline.stt.provider == SttProvider::Openai => (
            cfg.pipeline.stt.base().trim_end_matches('/').to_string(),
            cfg.pipeline.stt.api_key_env.clone(),
        ),
        "tts" if cfg.pipeline.tts.provider == TtsProvider::Openai => (
            cfg.pipeline.tts.base().trim_end_matches('/').to_string(),
            cfg.pipeline.tts.api_key_env.clone(),
        ),
        "llm"
            if cfg.pipeline.llm.provider == LlmProvider::Openai
                && !cfg.pipeline.llm.base().contains("openrouter.ai") =>
        {
            (
                cfg.pipeline.llm.base().trim_end_matches('/').to_string(),
                cfg.pipeline.llm.key_env().to_string(),
            )
        }
        _ => ("https://api.openai.com/v1".into(), "OPENAI_API_KEY".into()),
    }
}

fn anthropic_base_and_key(cfg: &Config) -> (String, String) {
    if cfg.pipeline.llm.provider == LlmProvider::Anthropic {
        (
            cfg.pipeline.llm.base().trim_end_matches('/').to_string(),
            cfg.pipeline.llm.key_env().to_string(),
        )
    } else {
        (
            "https://api.anthropic.com/v1".into(),
            "ANTHROPIC_API_KEY".into(),
        )
    }
}

fn elevenlabs_base_and_key(cfg: &Config) -> (String, String) {
    if cfg.pipeline.tts.provider == TtsProvider::Elevenlabs {
        (
            cfg.pipeline.tts.base().trim_end_matches('/').to_string(),
            cfg.pipeline.tts.api_key_env.clone(),
        )
    } else if cfg.pipeline.stt.provider == SttProvider::Elevenlabs {
        (
            cfg.pipeline.stt.base().trim_end_matches('/').to_string(),
            cfg.pipeline.stt.api_key_env.clone(),
        )
    } else {
        (
            "https://api.elevenlabs.io".into(),
            "ELEVENLABS_API_KEY".into(),
        )
    }
}

fn openrouter_base_and_key(cfg: &Config, part: &str) -> (String, String) {
    match part {
        "stt" if cfg.pipeline.stt.provider == SttProvider::Openrouter => (
            cfg.pipeline.stt.base().trim_end_matches('/').to_string(),
            cfg.pipeline.stt.api_key_env.clone(),
        ),
        "tts" if cfg.pipeline.tts.provider == TtsProvider::Openrouter => (
            cfg.pipeline.tts.base().trim_end_matches('/').to_string(),
            cfg.pipeline.tts.api_key_env.clone(),
        ),
        "llm"
            if cfg.pipeline.llm.provider == LlmProvider::Openai
                && cfg.pipeline.llm.base().contains("openrouter.ai") =>
        {
            (
                cfg.pipeline.llm.base().trim_end_matches('/').to_string(),
                cfg.pipeline.llm.key_env().to_string(),
            )
        }
        _ => (OPENROUTER_BASE.into(), "OPENROUTER_API_KEY".into()),
    }
}

/// Получить список моделей для пары `(part, provider)` с кэшем 10 минут и откатом на встроенную таблицу.
pub async fn list_models(cfg: &Config, part: &str, provider: &str) -> Result<ModelsResponse> {
    if !matches!(part, "voice" | "stt" | "llm" | "tts") {
        bail!(crate::tr!(
            "неизвестная часть {part}",
            "unknown part {part}"
        ));
    }
    let def = default_model_for(cfg, part, provider);

    // Провайдеры без API-списка моделей.
    if matches!(
        (part, provider),
        ("stt", "elevenlabs")
            | ("llm", "local")
            | ("tts", "piper")
            | ("tts", "command")
            | ("voice", "chatgpt")
            | ("voice", "chatgpt_dot")
            | ("voice", "grok_bot")
    ) {
        return Ok(ModelsResponse {
            models: builtin_entries(part, provider),
            default: def,
            source: "builtin".into(),
            error: None,
        });
    }

    let base_tag = match (part, provider) {
        ("llm", "anthropic") => anthropic_base_and_key(cfg).0,
        ("voice", "gemini_live") => cfg.gemini_live.api_base.clone(),
        ("tts", "elevenlabs") => elevenlabs_base_and_key(cfg).0,
        (_, "openrouter") => openrouter_base_and_key(cfg, part).0,
        (_, "openai") | ("voice", "openai_realtime") => openai_base_and_key(cfg, part).0,
        _ => bail!(crate::tr!(
            "неизвестный сервис {provider} для {part}",
            "unknown service {provider} for {part}"
        )),
    };
    let cache_key = format!("{part}:{provider}:{base_tag}");
    if let Some((at, resp)) = cache_store().lock().unwrap().get(&cache_key)
        && at.elapsed() < CACHE_TTL
    {
        return Ok(resp.clone());
    }

    let fetched = fetch_models_api(cfg, part, provider).await;
    let resp = match fetched {
        Ok(models) => {
            let r = ModelsResponse {
                models,
                default: def,
                source: "api".into(),
                error: None,
            };
            cache_store()
                .lock()
                .unwrap()
                .insert(cache_key, (Instant::now(), r.clone()));
            r
        }
        Err(e) => ModelsResponse {
            models: builtin_entries(part, provider),
            default: def,
            source: "builtin".into(),
            error: Some(format!("{e:#}")),
        },
    };
    Ok(resp)
}

async fn fetch_models_api(cfg: &Config, part: &str, provider: &str) -> Result<Vec<ModelEntry>> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .connect_timeout(Duration::from_secs(6))
        .build()?;
    match (part, provider) {
        ("llm", "anthropic") => {
            let (base, key_env) = anthropic_base_and_key(cfg);
            let key = secret_opt(&key_env).ok_or_else(|| {
                anyhow::anyhow!(crate::tr!("нет ключа {key_env}", "no key {key_env}"))
            })?;
            let r = http
                .get(format!("{base}/models?limit=1000"))
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
                .send()
                .await?;
            if !r.status().is_success() {
                bail!("Anthropic: HTTP {}", r.status());
            }
            let v: Value = r.json().await?;
            Ok(parse_anthropic_models(&v))
        }
        ("voice", "openai_realtime") | ("llm" | "stt" | "tts", "openai") => {
            let (base, key_env) = openai_base_and_key(cfg, part);
            let key = secret_opt(&key_env).ok_or_else(|| {
                anyhow::anyhow!(crate::tr!("нет ключа {key_env}", "no key {key_env}"))
            })?;
            let r = http
                .get(format!("{base}/models"))
                .bearer_auth(key)
                .send()
                .await?;
            if !r.status().is_success() {
                bail!("OpenAI: HTTP {}", r.status());
            }
            let v: Value = r.json().await?;
            let filter_openai = base.contains("api.openai.com") || base.contains("127.0.0.1");
            Ok(parse_openai_models(&v, part, provider, filter_openai))
        }
        ("voice", "gemini_live") => {
            let key_env = &cfg.gemini_live.api_key_env;
            let key = secret_opt(key_env).ok_or_else(|| {
                anyhow::anyhow!(crate::tr!("нет ключа {key_env}", "no key {key_env}"))
            })?;
            let base = cfg.gemini_live.api_base.trim_end_matches('/');
            let mut all = Vec::new();
            let mut page_token: Option<String> = None;
            for _ in 0..10 {
                let mut url = format!("{base}/models?pageSize=1000");
                if let Some(tok) = &page_token {
                    url.push_str("&pageToken=");
                    url.push_str(tok);
                }
                let r = http.get(&url).header("x-goog-api-key", &key).send().await?;
                if !r.status().is_success() {
                    bail!("Gemini: HTTP {}", r.status());
                }
                let v: Value = r.json().await?;
                all.extend(parse_gemini_live_models(&v));
                page_token = v["nextPageToken"]
                    .as_str()
                    .map(str::to_string)
                    .filter(|s| !s.is_empty());
                if page_token.is_none() {
                    break;
                }
            }
            // Добавить виртуальный пункт "auto" первым
            let mut out = vec![ModelEntry {
                id: "auto".into(),
                name: "Авто (новейшая Live)".into(),
                note: "самая новая Live-модель вашего ключа".into(),
                created: None,
                recommended: true,
                new: false,
                deprecated: false,
                access: true,
                supports_thinking: Some(true),
            }];
            out.extend(all);
            Ok(out)
        }
        ("tts", "elevenlabs") => {
            let (base, key_env) = elevenlabs_base_and_key(cfg);
            let key = secret_opt(&key_env).ok_or_else(|| {
                anyhow::anyhow!(crate::tr!("нет ключа {key_env}", "no key {key_env}"))
            })?;
            let r = http
                .get(format!("{base}/v1/models"))
                .header("xi-api-key", key)
                .send()
                .await?;
            if !r.status().is_success() {
                bail!("ElevenLabs: HTTP {}", r.status());
            }
            let v: Value = r.json().await?;
            Ok(parse_elevenlabs_models(&v))
        }
        ("llm", "openrouter") => {
            let (base, key_env) = openrouter_base_and_key(cfg, part);
            let mut req = http.get(format!("{base}/models"));
            if let Some(k) = secret_opt(&key_env) {
                req = req.bearer_auth(k);
            }
            let r = req.send().await?;
            if !r.status().is_success() {
                bail!("OpenRouter: HTTP {}", r.status());
            }
            let v: Value = r.json().await?;
            Ok(parse_openrouter_llm_models(&v))
        }
        ("stt", "openrouter") => {
            let (base, key_env) = openrouter_base_and_key(cfg, part);
            let mut req = http.get(format!("{base}/models?input_modalities=audio"));
            if let Some(k) = secret_opt(&key_env) {
                req = req.bearer_auth(k);
            }
            let r = req.send().await?;
            if !r.status().is_success() {
                bail!("OpenRouter: HTTP {}", r.status());
            }
            let v: Value = r.json().await?;
            Ok(parse_openrouter_stt_models(&v))
        }
        ("tts", "openrouter") => {
            let (base, key_env) = openrouter_base_and_key(cfg, part);
            let mut req = http.get(format!("{base}/audio/speech/models"));
            if let Some(k) = secret_opt(&key_env) {
                req = req.bearer_auth(k);
            }
            let r = req.send().await?;
            if !r.status().is_success() {
                bail!("OpenRouter: HTTP {}", r.status());
            }
            let v: Value = r.json().await?;
            Ok(parse_openrouter_tts_models(&v))
        }
        _ => bail!(crate::tr!(
            "неизвестный сервис {provider} для {part}",
            "unknown service {provider} for {part}"
        )),
    }
}

pub fn parse_anthropic_models(v: &Value) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    let Some(arr) = v["data"].as_array() else {
        return out;
    };
    for m in arr {
        let Some(id) = m["id"].as_str() else { continue };
        let name = m["display_name"].as_str().unwrap_or(id).to_string();
        let created = m["created_at"].as_str().and_then(parse_rfc3339_unix);
        let deprecated = m["lifecycle"]
            .as_str()
            .is_some_and(|s| matches!(s, "deprecated" | "retired"))
            || m["lifecycle"]["status"]
                .as_str()
                .is_some_and(|s| matches!(s, "deprecated" | "retired"));
        let mut entry = ModelEntry {
            id: id.into(),
            name,
            note: String::new(),
            created,
            recommended: false,
            new: is_new(created),
            deprecated,
            access: true,
            supports_thinking: None,
        };
        enrich_from_builtin("llm", "anthropic", &mut entry);
        out.push(entry);
    }
    out
}

fn is_openai_chat_llm(id: &str) -> bool {
    let low = id.to_ascii_lowercase();
    let starts_ok = low.starts_with("gpt-")
        || (low.starts_with('o') && low.as_bytes().get(1).is_some_and(u8::is_ascii_digit));
    if !starts_ok {
        return false;
    }
    for bad in [
        "audio",
        "realtime",
        "tts",
        "transcribe",
        "image",
        "embedding",
        "search",
    ] {
        if low.contains(bad) {
            return false;
        }
    }
    true
}

pub fn parse_openai_models(
    v: &Value,
    part: &str,
    provider: &str,
    filter_prefixes: bool,
) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    let Some(arr) = v["data"].as_array() else {
        return out;
    };
    for m in arr {
        let Some(id) = m["id"].as_str() else { continue };
        let low = id.to_ascii_lowercase();
        if filter_prefixes {
            let keep = match part {
                "llm" => is_openai_chat_llm(id),
                "stt" => low.contains("transcribe") || low.contains("whisper"),
                "tts" => low.contains("tts"),
                "voice" => low.contains("realtime"),
                _ => true,
            };
            if !keep {
                continue;
            }
        }
        let created = m["created"].as_i64();
        let mut entry = ModelEntry {
            id: id.into(),
            name: id.into(),
            note: String::new(),
            created,
            recommended: false,
            new: is_new(created),
            deprecated: false,
            access: true,
            supports_thinking: None,
        };
        enrich_from_builtin(part, provider, &mut entry);
        out.push(entry);
    }
    out.sort_by(|a, b| {
        b.recommended
            .cmp(&a.recommended)
            .then_with(|| b.created.cmp(&a.created))
            .then_with(|| a.id.cmp(&b.id))
    });
    out
}

pub fn parse_gemini_live_models(v: &Value) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    let Some(arr) = v["models"].as_array() else {
        return out;
    };
    for m in arr {
        let supports_live = m["supportedGenerationMethods"]
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("bidiGenerateContent")));
        if !supports_live {
            continue;
        }
        let Some(raw_name) = m["name"].as_str() else {
            continue;
        };
        let id = raw_name.strip_prefix("models/").unwrap_or(raw_name);
        let name = m["displayName"].as_str().unwrap_or(id).to_string();
        let desc: String = m["description"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(120)
            .collect();
        let supports_thinking = if id.contains("3.8-live") && !id.contains("extended-thinking") {
            Some(false)
        } else if id.contains("2.5-flash") {
            Some(false)
        } else {
            Some(true)
        };
        let mut entry = ModelEntry {
            id: id.into(),
            name,
            note: desc,
            created: None,
            recommended: false,
            new: false,
            deprecated: false,
            access: true,
            supports_thinking,
        };
        enrich_from_builtin("voice", "gemini_live", &mut entry);
        out.push(entry);
    }
    out
}

pub fn parse_elevenlabs_models(v: &Value) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    let Some(arr) = v.as_array() else { return out };
    for m in arr {
        if !m["can_do_text_to_speech"].as_bool().unwrap_or(false) {
            continue;
        }
        if let Some(langs) = m["languages"].as_array()
            && !langs.is_empty()
            && !langs
                .iter()
                .any(|l| l["language_id"].as_str() == Some("ru"))
        {
            continue;
        }
        let Some(id) = m["model_id"].as_str() else {
            continue;
        };
        let name = m["name"].as_str().unwrap_or(id).to_string();
        let note: String = m["description"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(120)
            .collect();
        let alpha = m["requires_alpha_access"].as_bool().unwrap_or(false);
        let mut entry = ModelEntry {
            id: id.into(),
            name,
            note,
            created: None,
            recommended: false,
            new: false,
            deprecated: false,
            access: !alpha,
            supports_thinking: None,
        };
        enrich_from_builtin("tts", "elevenlabs", &mut entry);
        out.push(entry);
    }
    out
}

pub fn parse_openrouter_llm_models(v: &Value) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    let Some(arr) = v["data"].as_array() else {
        return out;
    };
    for m in arr {
        let Some(id) = m["id"].as_str() else { continue };
        let text_out = m["architecture"]["output_modalities"]
            .as_array()
            .is_none_or(|a| a.iter().any(|x| x.as_str() == Some("text")));
        if !text_out {
            continue;
        }
        let name = m["name"].as_str().unwrap_or(id).to_string();
        let note: String = m["description"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(100)
            .collect();
        let created = m["created"].as_i64();
        let mut entry = ModelEntry {
            id: id.into(),
            name,
            note,
            created,
            recommended: false,
            new: is_new(created),
            deprecated: false,
            access: true,
            supports_thinking: None,
        };
        enrich_from_builtin("llm", "openrouter", &mut entry);
        out.push(entry);
    }
    out
}

pub fn parse_openrouter_stt_models(v: &Value) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    let Some(arr) = v["data"].as_array() else {
        return out;
    };
    for m in arr {
        let Some(id) = m["id"].as_str() else { continue };
        let text_out = m["architecture"]["output_modalities"]
            .as_array()
            .is_none_or(|a| a.iter().any(|x| x.as_str() == Some("text")));
        if !text_out {
            continue;
        }
        let name = m["name"].as_str().unwrap_or(id).to_string();
        let created = m["created"].as_i64();
        let mut entry = ModelEntry {
            id: id.into(),
            name,
            note: String::new(),
            created,
            recommended: false,
            new: is_new(created),
            deprecated: false,
            access: true,
            supports_thinking: None,
        };
        enrich_from_builtin("stt", "openrouter", &mut entry);
        out.push(entry);
    }
    out
}

pub fn parse_openrouter_tts_models(v: &Value) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    let Some(arr) = v["data"].as_array() else {
        return out;
    };
    for m in arr {
        let Some(id) = m["id"].as_str() else { continue };
        let name = m["name"].as_str().unwrap_or(id).to_string();
        let mut entry = ModelEntry {
            id: id.into(),
            name,
            note: String::new(),
            created: m["created"].as_i64(),
            recommended: false,
            new: is_new(m["created"].as_i64()),
            deprecated: false,
            access: true,
            supports_thinking: None,
        };
        enrich_from_builtin("tts", "openrouter", &mut entry);
        out.push(entry);
    }
    out
}


// ---------------- голоса (W4) ----------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoiceEntry {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lang: String,
    /// "url" | "synth" | "none"
    pub preview: String,
    #[serde(default)]
    pub recommended: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoicesResponse {
    pub voices: Vec<VoiceEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn preview_url_store() -> &'static Mutex<HashMap<String, String>> {
    static MAP: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Запомнить доверенный `preview_url` голоса ElevenLabs (получен от самого API).
pub fn remember_preview_url(voice_id: &str, url: &str) {
    if !voice_id.is_empty() && (url.starts_with("https://") || url.starts_with("http://")) {
        preview_url_store()
            .lock()
            .unwrap()
            .insert(voice_id.to_string(), url.to_string());
    }
}

/// Вернуть ранее полученный от API ElevenLabs `preview_url` для голоса.
pub fn known_preview_url(voice_id: &str) -> Option<String> {
    preview_url_store().lock().unwrap().get(voice_id).cloned()
}

fn translate_label(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "female" => "женский".into(),
        "male" => "мужской".into(),
        "neutral" | "non-binary" => "нейтральный".into(),
        "american" => "американский акцент".into(),
        "british" => "британский акцент".into(),
        "australian" => "австралийский акцент".into(),
        "russian" => "русский".into(),
        "young" => "молодой".into(),
        "middle aged" | "middle_aged" => "средний возраст".into(),
        "old" => "зрелый".into(),
        "conversational" => "разговорный".into(),
        "narrative" | "narration" => "повествование".into(),
        "news" => "новости".into(),
        "characters" => "персонажи".into(),
        other => other.chars().take(32).collect(),
    }
}

pub fn parse_elevenlabs_voices_v2(v: &Value) -> (Vec<VoiceEntry>, Option<String>, bool) {
    let mut out = Vec::new();
    if let Some(arr) = v["voices"].as_array() {
        for x in arr {
            let Some(id) = x["voice_id"].as_str() else {
                continue;
            };
            let name: String = x["name"].as_str().unwrap_or(id).chars().take(60).collect();
            let mut labels = Vec::new();
            if let Some(obj) = x["labels"].as_object() {
                for key in ["gender", "accent", "age", "use_case", "description"] {
                    if let Some(val) = obj.get(key).and_then(|v| v.as_str())
                        && !val.trim().is_empty()
                    {
                        let tr = translate_label(val);
                        if !labels.contains(&tr) {
                            labels.push(tr);
                        }
                    }
                }
            }
            if let Some(cat) = x["category"].as_str()
                && matches!(cat, "cloned" | "generated" | "professional")
            {
                let tag = match cat {
                    "cloned" => "свой клон",
                    "generated" => "сгенерирован",
                    _ => "профессиональный",
                };
                labels.push(tag.into());
            }
            let preview_url = x["preview_url"].as_str().unwrap_or("");
            if !preview_url.is_empty() {
                remember_preview_url(id, preview_url);
            }
            out.push(VoiceEntry {
                id: id.to_string(),
                name,
                labels,
                lang: x["labels"]["language"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
                preview: if preview_url.is_empty() {
                    "synth".into()
                } else {
                    "url".into()
                },
                recommended: false,
            });
        }
    }
    let next = v["next_page_token"]
        .as_str()
        .map(str::to_string)
        .filter(|s| !s.is_empty());
    let has_more = v["has_more"].as_bool().unwrap_or(false) && next.is_some();
    (out, next, has_more)
}

const GEMINI_PREBUILT: &[(&str, &str)] = &[
    ("Kore", "твёрдый"),
    ("Puck", "бодрый"),
    ("Charon", "информативный"),
    ("Fenrir", "энергичный"),
    ("Aoede", "лёгкий"),
    ("Leda", "юный"),
    ("Orus", "уверенный"),
    ("Zephyr", "яркий"),
    ("Autonoe", "светлый"),
    ("Callirrhoe", "спокойный"),
    ("Enceladus", "мягкий"),
    ("Iapetus", "чистый"),
    ("Umbriel", "ровный"),
    ("Algieba", "плавный"),
    ("Despina", "тёплый"),
    ("Erinome", "чёткий"),
    ("Algenib", "низкий"),
    ("Rasalgethi", "размеренный"),
    ("Laomedeia", "живой"),
    ("Achernar", "мягкий"),
    ("Alnilam", "уверенный"),
    ("Schedar", "ровный"),
    ("Gacrux", "зрелый"),
    ("Pulcherrima", "открытый"),
    ("Achird", "дружелюбный"),
    ("Zubenelgenubi", "непринуждённый"),
    ("Vindemiatrix", "деликатный"),
    ("Sadaltager", "вдумчивый"),
    ("Sadachbia", "живой"),
    ("Sulafat", "тёплый"),
];

pub fn parse_gemini_voices_entries(v: &Value) -> Vec<VoiceEntry> {
    let (raw, _) = crate::engine::gemini::parse_voices_page(v);
    raw.into_iter()
        .map(|g| {
            let mut labels = Vec::new();
            if let Some((_, note)) = GEMINI_PREBUILT
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(&g.name) || n.eq_ignore_ascii_case(&g.id))
            {
                labels.push((*note).to_string());
            }
            if !g.gender.is_empty() {
                labels.push(translate_label(&g.gender));
            }
            if !g.lang.is_empty() {
                labels.push(g.lang.clone());
            }
            let rec = matches!(g.id.as_str(), "Kore" | "Puck" | "Aoede");
            VoiceEntry {
                id: g.id,
                name: g.name,
                labels,
                lang: g.lang,
                preview: "synth".into(),
                recommended: rec,
            }
        })
        .collect()
}

pub fn openai_voices_for_model(model: Option<&str>) -> Vec<VoiceEntry> {
    let m = model.unwrap_or("").trim().to_ascii_lowercase();
    let legacy = m == "tts-1" || m == "tts-1-hd";
    let list: &[(&str, bool)] = if legacy {
        &[
            ("alloy", false),
            ("ash", false),
            ("coral", false),
            ("echo", false),
            ("fable", false),
            ("onyx", false),
            ("nova", false),
            ("sage", false),
            ("shimmer", false),
        ]
    } else {
        &[
            ("marin", true),
            ("cedar", true),
            ("alloy", false),
            ("ash", false),
            ("ballad", false),
            ("coral", false),
            ("echo", false),
            ("fable", false),
            ("nova", false),
            ("onyx", false),
            ("sage", false),
            ("shimmer", false),
            ("verse", false),
        ]
    };
    list.iter()
        .map(|(id, rec)| VoiceEntry {
            id: (*id).into(),
            name: (*id).into(),
            labels: Vec::new(),
            lang: String::new(),
            preview: "synth".into(),
            recommended: *rec,
        })
        .collect()
}

fn chatgpt_voices() -> VoicesResponse {
    let names = [
        "cove", "juniper", "maple", "breeze", "ember", "sol", "spruce", "vale", "arbor", "marin",
        "cedar",
    ];
    VoicesResponse {
        voices: names
            .iter()
            .map(|n| VoiceEntry {
                id: (*n).into(),
                name: (*n).into(),
                labels: Vec::new(),
                lang: String::new(),
                preview: "none".into(),
                recommended: *n == "cove",
            })
            .collect(),
        note: Some("Прослушать можно только в приложении ChatGPT".into()),
        error: None,
    }
}

fn gemini_builtin_voices() -> Vec<VoiceEntry> {
    GEMINI_PREBUILT
        .iter()
        .take(8)
        .map(|(id, note)| VoiceEntry {
            id: (*id).into(),
            name: (*id).into(),
            labels: vec![(*note).into()],
            lang: String::new(),
            preview: "synth".into(),
            recommended: matches!(*id, "Kore" | "Puck" | "Aoede"),
        })
        .collect()
}

/// Единый список голосов `GET /api/voices/{part}/{provider}?model=<id>&search=<q>`.
pub async fn list_voices(
    cfg: &Config,
    part: &str,
    provider: &str,
    model: Option<&str>,
    search: Option<&str>,
) -> Result<VoicesResponse> {
    if !matches!(part, "voice" | "tts") {
        bail!(crate::tr!(
            "голоса бывают только у voice или tts",
            "only voice and tts have voices"
        ));
    }
    match (part, provider) {
        ("voice", "chatgpt") | ("voice", "chatgpt_dot") => Ok(chatgpt_voices()),
        // The Bot speaks with the voice chosen in its own app.
        ("voice", "grok_bot") => Ok(VoicesResponse {
            voices: vec![],
            note: None,
            error: None,
        }),
        ("voice", "openai_realtime") => Ok(VoicesResponse {
            voices: openai_voices_for_model(None),
            note: None,
            error: None,
        }),
        ("tts", "openai") => Ok(VoicesResponse {
            voices: openai_voices_for_model(model),
            note: None,
            error: None,
        }),
        ("tts", "openrouter") => Ok(VoicesResponse {
            voices: vec![],
            note: None,
            error: None,
        }),
        ("tts", "piper") | ("tts", "command") => Ok(VoicesResponse {
            voices: vec![],
            note: Some("Введите имя голоса Piper (например ru_RU-irina-medium).".into()),
            error: None,
        }),
        ("voice", "gemini_live") => {
            let key_env = &cfg.gemini_live.api_key_env;
            let Some(key) = secret_opt(key_env) else {
                return Ok(VoicesResponse {
                    voices: gemini_builtin_voices(),
                    note: None,
                    error: Some(crate::tr!("нет ключа {key_env}", "no key {key_env}")),
                });
            };
            match crate::engine::gemini::list_voices(&cfg.gemini_live, &key).await {
            Ok(list) => {
                let voices = list
                    .into_iter()
                    .map(|g| {
                        let mut labels = Vec::new();
                        if let Some((_, note)) = GEMINI_PREBUILT.iter().find(|(n, _)| {
                            n.eq_ignore_ascii_case(&g.name) || n.eq_ignore_ascii_case(&g.id)
                        }) {
                            labels.push((*note).to_string());
                        }
                        if !g.gender.is_empty() {
                            labels.push(translate_label(&g.gender));
                        }
                        if !g.lang.is_empty() {
                            labels.push(g.lang.clone());
                        }
                        let rec = matches!(g.id.as_str(), "Kore" | "Puck" | "Aoede");
                        VoiceEntry {
                            id: g.id,
                            name: g.name,
                            labels,
                            lang: g.lang,
                            preview: "synth".into(),
                            recommended: rec,
                        }
                    })
                    .collect();
                Ok(VoicesResponse {
                    voices,
                    note: None,
                    error: None,
                })
            }
            Err(e) => Ok(VoicesResponse {
                voices: gemini_builtin_voices(),
                note: None,
                error: Some(format!("{e:#}")),
            }),
            }
        }
        ("tts", "elevenlabs") => {
            let (base, key_env) = elevenlabs_base_and_key(cfg);
            let Some(key) = secret_opt(&key_env) else {
                return Ok(VoicesResponse {
                    voices: vec![],
                    note: None,
                    error: Some(crate::tr!("нет ключа {key_env}", "no key {key_env}")),
                });
            };
            let http = reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .connect_timeout(Duration::from_secs(6))
                .build()?;
            let mut all = Vec::new();
            let mut page_token: Option<String> = None;
            let q = search.unwrap_or("").trim();
            for _ in 0..5 {
                let mut req = http
                    .get(format!("{base}/v2/voices"))
                    .header("xi-api-key", &key)
                    .query(&[("page_size", "100"), ("sort", "name")]);
                if !q.is_empty() {
                    req = req.query(&[("search", q)]);
                }
                if let Some(tok) = &page_token {
                    req = req.query(&[("next_page_token", tok.as_str())]);
                }
                let r = match req.send().await {
                    Ok(r) => r,
                    Err(e) => {
                        return Ok(VoicesResponse {
                            voices: all,
                            note: None,
                            error: Some(format!("{e:#}")),
                        });
                    }
                };
                if !r.status().is_success() {
                    return Ok(VoicesResponse {
                        voices: all,
                        note: None,
                        error: Some(format!("ElevenLabs: HTTP {}", r.status())),
                    });
                }
                let v: Value = r.json().await?;
                let (page, next, has_more) = parse_elevenlabs_voices_v2(&v);
                all.extend(page);
                if !has_more {
                    break;
                }
                page_token = next;
            }
            Ok(VoicesResponse {
                voices: all,
                note: None,
                error: None,
            })
        }
        _ => bail!(crate::tr!(
            "неизвестный сервис {provider} для {part}",
            "unknown service {provider} for {part}"
        )),
    }
}


// ---------------- прослушивание голоса (W5) ----------------

/// Фраза образца голоса, если страница не прислала свою.
fn default_preview_text() -> String {
    crate::tr!(
        "Привет! Я твой голосовой ассистент. Так я буду звучать.",
        "Hi! I'm your voice assistant. This is how I'll sound."
    )
}
const MAX_PREVIEW_FILES: usize = 200;
const PREVIEW_COOLDOWN: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct PreviewSettings {
    pub stability: Option<f32>,
    pub similarity: Option<f32>,
    pub style: Option<f32>,
    pub speed: Option<f32>,
}

impl PreviewSettings {
    fn is_custom(&self) -> bool {
        self.stability.is_some()
            || self.similarity.is_some()
            || self.style.is_some()
            || self.speed.is_some()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct PreviewRequest {
    pub part: String,
    pub provider: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub settings: Option<PreviewSettings>,
    #[serde(default)]
    pub text: Option<String>,
    /// Необязательный URL образца (проверяется по доверенному списку ElevenLabs).
    #[serde(default)]
    pub preview_url: Option<String>,
}

pub struct PreviewAudio {
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum PreviewError {
    BadRequest(String),
    TooManyRequests(String),
    Upstream(String),
}

fn preview_rate_gate() -> &'static Mutex<Option<Instant>> {
    static LAST: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(None))
}

fn check_rate_limit() -> Result<(), PreviewError> {
    let mut g = preview_rate_gate().lock().unwrap();
    if let Some(last) = *g
        && last.elapsed() < PREVIEW_COOLDOWN
    {
        return Err(PreviewError::TooManyRequests(crate::tr!(
            "слишком часто: подождите пару секунд",
            "too often: wait a couple of seconds"
        )));
    }
    *g = Some(Instant::now());
    Ok(())
}

/// Чистый SHA-256 (FIPS 180-4) для имён файлов кэша `previews/<sha256>.wav`.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, val) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(val);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{word:08x}");
    }
    out
}

fn preview_cache_dir(cfg: &Config) -> Option<std::path::PathBuf> {
    if cfg.assistant.state_dir.as_os_str().is_empty() {
        return None;
    }
    Some(cfg.assistant.state_dir.join("previews"))
}

fn prune_preview_cache(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let mtime = meta.modified().unwrap_or(UNIX_EPOCH);
            Some((mtime, e.path()))
        })
        .collect();
    if files.len() <= MAX_PREVIEW_FILES {
        return;
    }
    files.sort_by_key(|(t, _)| *t);
    for (_, path) in files.iter().take(files.len() - MAX_PREVIEW_FILES) {
        let _ = std::fs::remove_file(path);
    }
}

/// Проверить, что URL образца разрешён (совпадает с URL, полученным от API ElevenLabs).
fn validate_elevenlabs_preview_url(voice_id: &str, requested: Option<&str>) -> Result<Option<String>, PreviewError> {
    let known = known_preview_url(voice_id);
    if let Some(req) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        if known.as_deref() == Some(req) {
            return Ok(Some(req.to_string()));
        }
        return Err(PreviewError::BadRequest(crate::tr!(
            "URL образца не из списка голосов ElevenLabs",
            "the sample URL is not from the ElevenLabs voice list"
        )));
    }
    Ok(known)
}

pub async fn preview_voice(
    rt: &std::sync::Arc<crate::runtime::Runtime>,
    req: PreviewRequest,
) -> Result<PreviewAudio, PreviewError> {
    if !matches!(req.part.as_str(), "tts" | "voice") {
        return Err(PreviewError::BadRequest(crate::tr!(
            "part: tts или voice",
            "part: tts or voice"
        )));
    }
    let custom_text = req
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(200).collect::<String>());
    let text = custom_text.clone().unwrap_or_else(default_preview_text);
    let settings = req.settings.clone().unwrap_or_default();
    let voice = req.voice.as_deref().unwrap_or("").trim().to_string();
    let model = req.model.as_deref().unwrap_or("").trim().to_string();

    if req.provider == "chatgpt" || req.provider == "chatgpt_dot" {
        return Err(PreviewError::BadRequest(crate::tr!(
            "Прослушать голоса ChatGPT можно только в приложении ChatGPT",
            "ChatGPT voices can only be heard in the ChatGPT app"
        )));
    }

    // Проверка чужого preview_url до кэша и лимита.
    let el_url = if req.part == "tts" && req.provider == "elevenlabs" {
        validate_elevenlabs_preview_url(&voice, req.preview_url.as_deref())?
    } else if req
        .preview_url
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        return Err(PreviewError::BadRequest(crate::tr!(
            "preview_url поддерживается только для ElevenLabs",
            "preview_url works only for ElevenLabs"
        )));
    } else {
        None
    };

    let use_el_url = el_url.is_some() && custom_text.is_none() && !settings.is_custom();

    // Ключ кэша по всем полям запроса.
    let cache_input = format!(
        "{}|{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{}|{}",
        req.part,
        req.provider,
        model,
        voice,
        settings.stability,
        settings.similarity,
        settings.style,
        settings.speed,
        text,
        if use_el_url { "url" } else { "synth" }
    );
    let hash = sha256_hex(cache_input.as_bytes());
    let ext = if use_el_url { "mp3" } else { "wav" };
    let content_type = if use_el_url { "audio/mpeg" } else { "audio/wav" };
    let cache_path = preview_cache_dir(&rt.cfg).map(|d| d.join(format!("{hash}.{ext}")));

    if let Some(p) = &cache_path
        && let Ok(bytes) = std::fs::read(p)
        && !bytes.is_empty()
    {
        return Ok(PreviewAudio {
            content_type,
            bytes,
        });
    }

    // Лимит: не чаще 1 синтеза в 2 секунды (кэш не ограничен).
    check_rate_limit()?;

    let bytes = if req.provider == "mock" {
        let pcm = crate::dsp::tone(440.0, 300, 24_000, 0.25);
        crate::dsp::wav_encode(&pcm, 24_000)
    } else if use_el_url {
        let url = el_url.unwrap();
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| PreviewError::Upstream(e.to_string()))?;
        let r = http
            .get(&url)
            .send()
            .await
            .map_err(|e| PreviewError::Upstream(format!("ElevenLabs sample: {e}")))?;
        if !r.status().is_success() {
            return Err(PreviewError::Upstream(format!(
                "ElevenLabs sample: HTTP {}",
                r.status()
            )));
        }
        r.bytes()
            .await
            .map_err(|e| PreviewError::Upstream(e.to_string()))?
            .to_vec()
    } else if req.part == "tts" {
        preview_tts_synth(rt, &req.provider, &model, &voice, &settings, &text).await?
    } else {
        match req.provider.as_str() {
            "gemini_live" => preview_gemini_live(rt, &model, &voice, &text).await?,
            "openai_realtime" => preview_openai_realtime(rt, &model, &voice, &text).await?,
            other => {
                return Err(PreviewError::BadRequest(crate::tr!(
                    "прослушивание не поддерживается для {other}",
                    "listening is not supported for {other}"
                )));
            }
        }
    };

    if let Some(p) = &cache_path
        && let Some(dir) = p.parent()
    {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(p, &bytes);
        prune_preview_cache(dir);
    }

    Ok(PreviewAudio {
        content_type,
        bytes,
    })
}

async fn preview_tts_synth(
    rt: &std::sync::Arc<crate::runtime::Runtime>,
    provider: &str,
    model: &str,
    voice: &str,
    settings: &PreviewSettings,
    text: &str,
) -> Result<Vec<u8>, PreviewError> {
    let mut b = crate::bundles::Bundle::from_config(&rt.cfg, crate::config::EngineKind::Pipeline);
    b.tts.provider = provider.into();
    b.tts.model = if model.is_empty() {
        None
    } else {
        Some(model.into())
    };
    b.tts.voice = if voice.is_empty() {
        None
    } else {
        Some(voice.into())
    };
    b.tts.stability = settings.stability;
    b.tts.similarity = settings.similarity;
    b.tts.style = settings.style;
    b.tts.speed = settings.speed;
    let c = b
        .apply(&rt.cfg)
        .map_err(|e| PreviewError::BadRequest(format!("{e:#}")))?;
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| PreviewError::Upstream(e.to_string()))?;
    let lang = rt.lang2();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<i16>>(64);
    let collect = tokio::spawn(async move {
        let mut all = Vec::new();
        while let Some(f) = rx.recv().await {
            all.extend_from_slice(&f);
        }
        all
    });
    let res = crate::engine::providers::speak(&http, &c.pipeline.tts, &lang, text, &tx).await;
    drop(tx);
    let pcm48 = collect.await.unwrap_or_default();
    res.map_err(|e| PreviewError::Upstream(format!("{e:#}")))?;
    if pcm48.is_empty() {
        return Err(PreviewError::Upstream(crate::tr!(
            "провайдер вернул пустой звук",
            "the provider returned empty sound"
        )));
    }
    rt.budget.charge_use(crate::budget::Use::Tts {
        service: crate::budget::svc(&c.pipeline.tts.provider),
        model: c.pipeline.tts.model.clone(),
        chars: text.chars().count() as u64,
    });
    let pcm24 = crate::dsp::resample(&pcm48, 48_000, 24_000);
    Ok(crate::dsp::wav_encode(&pcm24, 24_000))
}

async fn preview_gemini_live(
    rt: &std::sync::Arc<crate::runtime::Runtime>,
    model: &str,
    voice: &str,
    text: &str,
) -> Result<Vec<u8>, PreviewError> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let mut s = rt.cfg.gemini_live.clone();
    if !model.is_empty() && model != "auto" {
        s.model = model.into();
    }
    if !voice.is_empty() {
        s.voice = Some(voice.into());
    }
    let key = crate::config::secret(&s.api_key_env)
        .map_err(|e| PreviewError::BadRequest(format!("{e:#}")))?;
    let chosen_model = if s.model == "auto" {
        "gemini-2.5-flash-native-audio-latest".to_string()
    } else {
        s.model.clone()
    };
    let ws_url = format!("{}?key={key}", s.url);
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async(&ws_url),
    )
    .await
    .map_err(|_| {
        PreviewError::Upstream(crate::tr!(
            "Gemini Live: таймаут подключения",
            "Gemini Live: connection timeout"
        ))
    })?
    .map_err(|e| {
        PreviewError::Upstream(format!(
            "Gemini Live: {}",
            e.to_string().replace(&key, "***")
        ))
    })?;

    let setup = crate::engine::gemini::setup_message(
        &s,
        &chosen_model,
        &crate::tr!(
            "Повтори фразу пользователя слово в слово, без добавлений.",
            "Repeat the user's phrase word for word, adding nothing."
        ),
        s.voice.as_deref(),
        Vec::new(),
    );
    ws.send(Message::text(setup.to_string()))
        .await
        .map_err(|e| PreviewError::Upstream(e.to_string()))?;

    // Ждём setupComplete.
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(PreviewError::Upstream(crate::tr!(
                "Gemini Live: нет setupComplete",
                "Gemini Live: no setupComplete"
            )));
        }
        let msg = tokio::time::timeout(rem, ws.next()).await.map_err(|_| {
            PreviewError::Upstream(crate::tr!(
                "Gemini Live: таймаут setup",
                "Gemini Live: setup timeout"
            ))
        })?;
        let Some(Ok(m)) = msg else {
            return Err(PreviewError::Upstream(crate::tr!(
                "Gemini Live закрыл соединение",
                "Gemini Live closed the connection"
            )));
        };
        let txt = match m {
            Message::Text(t) => t.to_string(),
            Message::Binary(b) => String::from_utf8_lossy(&b).to_string(),
            Message::Close(c) => {
                let why = c.map(|f| format!("{} {}", f.code, f.reason)).unwrap_or_default();
                return Err(PreviewError::Upstream(format!("Gemini Live: {why}")));
            }
            _ => continue,
        };
        if let Ok(v) = serde_json::from_str::<Value>(&txt)
            && v.get("setupComplete").is_some()
        {
            break;
        }
    }

    let prompt = crate::tr!(
        "Повтори слово в слово: {text}",
        "Repeat word for word: {text}"
    );
    let client_content = serde_json::json!({
        "clientContent": {
            "turns": [{"role": "user", "parts": [{"text": prompt}]}],
            "turnComplete": true
        }
    });
    ws.send(Message::text(client_content.to_string()))
        .await
        .map_err(|e| PreviewError::Upstream(e.to_string()))?;

    let mut pcm24: Vec<i16> = Vec::new();
    let collect_end = Instant::now() + Duration::from_secs(8);
    while Instant::now() < collect_end {
        let rem = collect_end.saturating_duration_since(Instant::now());
        let Ok(Some(Ok(m))) = tokio::time::timeout(rem, ws.next()).await else {
            break;
        };
        let txt = match m {
            Message::Text(t) => t.to_string(),
            Message::Binary(b) => String::from_utf8_lossy(&b).to_string(),
            Message::Close(_) => break,
            _ => continue,
        };
        let Ok(v) = serde_json::from_str::<Value>(&txt) else {
            continue;
        };
        for chunk in crate::engine::gemini::audio_parts(&v) {
            pcm24.extend(crate::proto::pcm_from_le(&chunk));
        }
        if v.pointer("/serverContent/turnComplete").and_then(|x| x.as_bool()) == Some(true) {
            break;
        }
    }
    let _ = ws.close(None).await;
    if pcm24.is_empty() {
        return Err(PreviewError::Upstream(crate::tr!(
            "Gemini Live не прислал звук",
            "Gemini Live sent no sound"
        )));
    }
    rt.budget.charge_use(crate::budget::Use::Tts {
        service: "google".into(),
        model: chosen_model.clone(),
        chars: text.chars().count() as u64,
    });
    Ok(crate::dsp::wav_encode(&pcm24, 24_000))
}

async fn preview_openai_realtime(
    rt: &std::sync::Arc<crate::runtime::Runtime>,
    model: &str,
    voice: &str,
    text: &str,
) -> Result<Vec<u8>, PreviewError> {
    use base64::Engine as _;
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

    let s = &rt.cfg.openai_realtime;
    let key = crate::config::secret(&s.api_key_env)
        .map_err(|e| PreviewError::BadRequest(format!("{e:#}")))?;
    let m = if model.is_empty() { &s.model } else { model };
    let v = if voice.is_empty() { &s.voice } else { voice };
    let ws_url = crate::engine::openai_rt::ws_url(&s.url, &m)
        .map_err(|e| PreviewError::BadRequest(e.to_string()))?;
    let mut req = ws_url
        .into_client_request()
        .map_err(|e| PreviewError::Upstream(e.to_string()))?;
    req.headers_mut().insert(
        "Authorization",
        tokio_tungstenite::tungstenite::http::HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|e| PreviewError::Upstream(e.to_string()))?,
    );
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async(req),
    )
    .await
    .map_err(|_| {
        PreviewError::Upstream(crate::tr!(
            "OpenAI Realtime: таймаут подключения",
            "OpenAI Realtime: connection timeout"
        ))
    })?
    .map_err(|e| PreviewError::Upstream(format!("OpenAI Realtime: {e}")))?;

    let upd = serde_json::json!({
        "type": "session.update",
        "session": {
            "type": "realtime",
            "audio": { "output": { "voice": v, "format": { "type": "audio/pcm", "rate": 24000 } } }
        }
    });
    ws.send(Message::text(upd.to_string()))
        .await
        .map_err(|e| PreviewError::Upstream(e.to_string()))?;

    let item = serde_json::json!({
        "type": "conversation.item.create",
        "item": {
            "type": "message",
            "role": "user",
            "content": [{"type": "input_text", "text": crate::tr!("Повтори слово в слово: {text}", "Repeat word for word: {text}")}]
        }
    });
    ws.send(Message::text(item.to_string()))
        .await
        .map_err(|e| PreviewError::Upstream(e.to_string()))?;
    ws.send(Message::text(
        serde_json::json!({"type": "response.create"}).to_string(),
    ))
    .await
    .map_err(|e| PreviewError::Upstream(e.to_string()))?;

    let mut pcm24: Vec<i16> = Vec::new();
    let collect_end = Instant::now() + Duration::from_secs(8);
    while Instant::now() < collect_end {
        let rem = collect_end.saturating_duration_since(Instant::now());
        let Ok(Some(Ok(msg))) = tokio::time::timeout(rem, ws.next()).await else {
            break;
        };
        let Message::Text(t) = msg else { continue };
        let Ok(ev) = serde_json::from_str::<Value>(&t) else {
            continue;
        };
        match ev["type"].as_str().unwrap_or("") {
            "response.output_audio.delta" | "response.audio.delta" => {
                if let Some(d) = ev["delta"].as_str()
                    && let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(d)
                {
                    pcm24.extend(crate::proto::pcm_from_le(&raw));
                }
            }
            "response.done" => break,
            "error" => {
                let em = ev["error"]["message"].as_str().unwrap_or("error");
                return Err(PreviewError::Upstream(format!("OpenAI Realtime: {em}")));
            }
            _ => {}
        }
    }
    let _ = ws.close(None).await;
    if pcm24.is_empty() {
        return Err(PreviewError::Upstream(crate::tr!(
            "OpenAI Realtime не прислал звук",
            "OpenAI Realtime sent no sound"
        )));
    }
    rt.budget.charge_use(crate::budget::Use::Tts {
        service: "openai".into(),
        model: m.to_string(),
        chars: text.chars().count() as u64,
    });
    Ok(crate::dsp::wav_encode(&pcm24, 24_000))
}
