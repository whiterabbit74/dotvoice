//! Связки: основная и запасная. Связка — либо «голос целиком» (chatgpt,
//! chatgpt_dot, openai_realtime, gemini_live), либо сборка STT → LLM → TTS.
//!
//! Связки меняются на веб-странице и лежат в `state_dir/bundles.json`. Пока
//! файла нет, связки берутся из `dotvoice.toml`: основная = `engine`,
//! запасная = первый из `fallback`. Связка — надстройка над конфигом: адреса
//! серверов, имена переменных с ключами и команда TTS берутся только из
//! toml (или по умолчанию для провайдера), со страницы их не задать.

use crate::config::{Config, EngineKind, LlmProvider, SttProvider, TtsProvider, secret_opt};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use crate::catalog::{
    ModelEntry, ModelsResponse, PreviewAudio, PreviewError, PreviewRequest, VoiceEntry,
    VoicesResponse, list_models, list_voices, preview_voice,
};

pub const STATE_FILE: &str = "bundles.json";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bundles {
    pub primary: Bundle,
    pub backup: Option<Bundle>,
}

/// Сохранённая связка с именем.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Saved {
    pub id: String,
    pub name: String,
    pub bundle: Bundle,
}

/// Библиотека связок: сколько угодно настроенных, из них одна основная
/// и одна запасная (по id).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Library {
    pub items: Vec<Saved>,
    pub primary: String,
    pub backup: Option<String>,
}

pub const LIBRARY_MAX: usize = 30;

impl Library {
    pub fn get(&self, id: &str) -> Option<&Saved> {
        self.items.iter().find(|x| x.id == id)
    }

    /// Основная и запасная связки.
    pub fn resolve(&self) -> Result<Bundles> {
        let primary = self
            .get(&self.primary)
            .ok_or_else(|| {
                anyhow::anyhow!(crate::tr!(
                    "основная связка не найдена",
                    "the main engine is not found"
                ))
            })?
            .bundle
            .clone();
        let backup = match &self.backup {
            Some(id) => Some(
                self.get(id)
                    .ok_or_else(|| {
                        anyhow::anyhow!(crate::tr!(
                            "запасная связка не найдена",
                            "the fallback engine is not found"
                        ))
                    })?
                    .bundle
                    .clone(),
            ),
            None => None,
        };
        Ok(Bundles { primary, backup })
    }

    /// Проверить библиотеку целиком: имена, id, назначения, применимость.
    pub fn validate(&self, base: &Config) -> Result<()> {
        if self.items.is_empty() {
            bail!(crate::tr!("нет ни одной связки", "there are no engines"));
        }
        if self.items.len() > LIBRARY_MAX {
            bail!(crate::tr!(
                "связок больше {LIBRARY_MAX}",
                "more than {LIBRARY_MAX} engines"
            ));
        }
        let mut ids = std::collections::HashSet::new();
        for it in &self.items {
            let id = it.id.trim();
            if id.is_empty() || id.len() > 40 || !ids.insert(id) {
                bail!(crate::tr!(
                    "у связки пустой или повторный id",
                    "an engine has an empty or repeated id"
                ));
            }
            let n = it.name.trim();
            if n.is_empty() {
                bail!(crate::tr!("у связки нет имени", "an engine has no name"));
            }
            if n.chars().count() > 60 {
                bail!(crate::tr!(
                    "имя связки длиннее 60 символов",
                    "an engine name is longer than 60 characters"
                ));
            }
            it.bundle.apply(base).map_err(|e| anyhow::anyhow!("{n}: {e:#}"))?;
        }
        if self.backup.as_deref() == Some(self.primary.as_str()) {
            bail!(crate::tr!(
                "основная и запасная — одна и та же связка",
                "the main and the fallback are the same engine"
            ));
        }
        self.resolve()?;
        Ok(())
    }

    /// Библиотека из двух связок (миграция старого bundles.json, связки из toml).
    pub fn from_bundles(b: &Bundles, names: (&str, &str)) -> Self {
        let mut items = vec![Saved {
            id: "b1".into(),
            name: names.0.into(),
            bundle: b.primary.clone(),
        }];
        if let Some(x) = &b.backup {
            items.push(Saved {
                id: "b2".into(),
                name: names.1.into(),
                bundle: x.clone(),
            });
        }
        Self {
            backup: b.backup.as_ref().map(|_| "b2".into()),
            primary: "b1".into(),
            items,
        }
    }

    /// Положить связки в слоты, не трогая остальные сохранённые.
    pub fn with_bundles(old: Option<&Library>, b: Bundles) -> Self {
        let Some(old) = old else {
            return Self::from_bundles(
                &b,
                (
                    &crate::tr!("Основная", "Main"),
                    &crate::tr!("Запасная", "Fallback"),
                ),
            );
        };
        let mut l = old.clone();
        let fresh_id = |l: &Library| {
            (1..)
                .map(|i| format!("b{i}"))
                .find(|id| l.get(id).is_none())
                .unwrap()
        };
        match l.items.iter_mut().find(|x| x.id == l.primary) {
            Some(x) => x.bundle = b.primary,
            None => {
                let id = fresh_id(&l);
                l.items.push(Saved {
                    id: id.clone(),
                    name: crate::tr!("Основная", "Main"),
                    bundle: b.primary,
                });
                l.primary = id;
            }
        }
        match b.backup {
            None => l.backup = None,
            Some(nb) => {
                let slot = l.backup.clone();
                match slot.and_then(|id| l.items.iter_mut().find(|x| x.id == id)) {
                    Some(x) => x.bundle = nb,
                    None => {
                        let id = fresh_id(&l);
                        l.items.push(Saved {
                            id: id.clone(),
                            name: crate::tr!("Запасная", "Fallback"),
                            bundle: nb,
                        });
                        l.backup = Some(id);
                    }
                }
            }
        }
        l
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Bundle {
    /// pipeline = сборка из трёх частей, остальное — голос целиком.
    pub engine: EngineKind,
    /// Голос целиком: модель (пусто = из toml).
    pub model: Option<String>,
    /// Голос целиком: голос (пусто = из toml).
    pub voice: Option<String>,
    /// Голос целиком: поиск в интернете (Realtime — свой, Gemini — Google).
    pub search: bool,
    /// Gemini Live: уровень размышлений low | medium | high (пусто = из toml).
    pub thinking: Option<String>,
    pub stt: SttPart,
    pub llm: LlmPart,
    pub tts: TtsPart,
}

impl Default for Bundle {
    fn default() -> Self {
        Self {
            engine: EngineKind::Pipeline,
            model: None,
            voice: None,
            search: true,
            thinking: None,
            stt: SttPart::default(),
            llm: LlmPart::default(),
            tts: TtsPart::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SttPart {
    /// openai | elevenlabs | openrouter
    pub provider: String,
    pub model: Option<String>,
}

impl Default for SttPart {
    fn default() -> Self {
        Self {
            provider: "openai".into(),
            model: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmPart {
    /// openai | anthropic | openrouter | local (local — только из toml)
    pub provider: String,
    pub model: Option<String>,
    pub search: bool,
    /// Claude: low | medium | high.
    pub effort: Option<String>,
}

impl Default for LlmPart {
    fn default() -> Self {
        Self {
            provider: "openai".into(),
            model: None,
            search: true,
            effort: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TtsPart {
    /// openai | elevenlabs | openrouter | piper | command (command — только из toml)
    pub provider: String,
    pub model: Option<String>,
    pub voice: Option<String>,
    pub speed: Option<f32>,
    /// Теги интонации: пусто = по модели.
    pub tags: Option<bool>,
    /// medium | low
    pub expressiveness: String,
    pub stability: Option<f32>,
    pub similarity: Option<f32>,
    pub style: Option<f32>,
}

impl Default for TtsPart {
    fn default() -> Self {
        Self {
            provider: "openai".into(),
            model: None,
            voice: None,
            speed: None,
            tags: None,
            expressiveness: "medium".into(),
            stability: None,
            similarity: None,
            style: None,
        }
    }
}

pub fn stt_id(p: SttProvider) -> &'static str {
    match p {
        SttProvider::Openai => "openai",
        SttProvider::Elevenlabs => "elevenlabs",
        SttProvider::Openrouter => "openrouter",
    }
}

fn stt_parse(s: &str) -> Option<SttProvider> {
    Some(match s {
        "openai" => SttProvider::Openai,
        "elevenlabs" => SttProvider::Elevenlabs,
        "openrouter" => SttProvider::Openrouter,
        _ => return None,
    })
}

pub fn tts_id(p: TtsProvider) -> &'static str {
    match p {
        TtsProvider::Openai => "openai",
        TtsProvider::Elevenlabs => "elevenlabs",
        TtsProvider::Openrouter => "openrouter",
        TtsProvider::Piper => "piper",
        TtsProvider::Command => "command",
    }
}

fn tts_parse(s: &str) -> Option<TtsProvider> {
    Some(match s {
        "openai" => TtsProvider::Openai,
        "elevenlabs" => TtsProvider::Elevenlabs,
        "openrouter" => TtsProvider::Openrouter,
        "piper" => TtsProvider::Piper,
        "command" => TtsProvider::Command,
        _ => return None,
    })
}

const OPENROUTER: &str = "https://openrouter.ai/api/v1";

/// Провайдер LLM из toml: anthropic, openrouter, openai (свой адрес = local).
pub fn llm_id(c: &crate::config::LlmSection) -> &'static str {
    match c.provider {
        LlmProvider::Anthropic => "anthropic",
        LlmProvider::Openai => {
            let b = c.base();
            if b.contains("openrouter.ai") {
                "openrouter"
            } else if b.contains("api.openai.com") {
                "openai"
            } else {
                "local"
            }
        }
    }
}

fn stt_key_env(p: SttProvider) -> &'static str {
    match p {
        SttProvider::Openai => "OPENAI_API_KEY",
        SttProvider::Elevenlabs => "ELEVENLABS_API_KEY",
        SttProvider::Openrouter => "OPENROUTER_API_KEY",
    }
}

fn tts_key_env(p: TtsProvider) -> &'static str {
    match p {
        TtsProvider::Openai => "OPENAI_API_KEY",
        TtsProvider::Elevenlabs => "ELEVENLABS_API_KEY",
        TtsProvider::Openrouter => "OPENROUTER_API_KEY",
        TtsProvider::Piper | TtsProvider::Command => "",
    }
}

fn nonempty(s: &Option<String>) -> Option<String> {
    s.as_ref()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn unit(name: &str, v: Option<f32>) -> Result<()> {
    if let Some(x) = v
        && !(0.0..=1.0).contains(&x)
    {
        bail!(crate::tr!("{name}: от 0 до 1", "{name}: from 0 to 1"));
    }
    Ok(())
}

impl Bundle {
    /// Связка из конфига для движка `kind` (как было в toml).
    pub fn from_config(c: &Config, kind: EngineKind) -> Self {
        let p = &c.pipeline;
        let mut b = Bundle {
            engine: kind,
            ..Default::default()
        };
        match kind {
            EngineKind::OpenaiRealtime => {
                b.model = Some(c.openai_realtime.model.clone());
                b.voice = Some(c.openai_realtime.voice.clone());
                b.search = c.openai_realtime.web_search;
            }
            EngineKind::GeminiLive => {
                b.model = Some(c.gemini_live.model.clone());
                b.voice = c.gemini_live.voice.clone();
                b.search = c.gemini_live.google_search;
                b.thinking = c.gemini_live.thinking_level.clone();
            }
            EngineKind::Chatgpt | EngineKind::ChatgptDot => {
                b.voice = Some(c.chatgpt.voice.clone());
            }
            EngineKind::GrokBot => b.voice = c.grok_bot.voice.clone(),
            _ => {}
        }
        b.stt = SttPart {
            provider: stt_id(p.stt.provider).into(),
            model: Some(p.stt.model.clone()),
        };
        b.llm = LlmPart {
            provider: llm_id(&p.llm).into(),
            model: Some(p.llm.model()),
            search: p.llm.web_search,
            effort: p.llm.effort.clone(),
        };
        b.tts = TtsPart {
            provider: tts_id(p.tts.provider).into(),
            model: Some(p.tts.model.clone()),
            voice: Some(p.tts.voice.clone()),
            speed: p.tts.speed,
            tags: p.tts.audio_tags,
            expressiveness: p.tts.expressiveness.clone(),
            stability: p.tts.stability,
            similarity: p.tts.similarity,
            style: p.tts.style,
        };
        b
    }

    pub fn is_pipeline(&self) -> bool {
        self.engine == EngineKind::Pipeline
    }

    /// Конфиг с этой связкой поверх `base`. Ошибка = связку нельзя применить.
    pub fn apply(&self, base: &Config) -> Result<Config> {
        let mut c = base.clone();
        c.engine = self.engine;
        let model = nonempty(&self.model);
        let voice = nonempty(&self.voice);
        match self.engine {
            EngineKind::OpenaiRealtime => {
                let s = &mut c.openai_realtime;
                if let Some(m) = model {
                    s.model = m;
                }
                if let Some(v) = voice {
                    s.voice = v;
                }
                s.web_search = self.search;
            }
            EngineKind::GeminiLive => {
                let s = &mut c.gemini_live;
                if let Some(m) = model {
                    s.model = m;
                }
                if voice.is_some() {
                    s.voice = voice;
                }
                s.google_search = self.search;
                if let Some(t) = &self.thinking {
                    s.thinking_level =
                        Some(t.trim().to_ascii_lowercase()).filter(|t| !t.is_empty());
                }
                if let Some(l) = &s.thinking_level
                    && !["low", "medium", "high"].contains(&l.as_str())
                {
                    bail!(crate::tr!(
                        "уровень размышлений: low, medium или high",
                        "thinking level: low, medium or high"
                    ));
                }
            }
            EngineKind::Chatgpt | EngineKind::ChatgptDot => {
                if let Some(v) = voice {
                    c.chatgpt.voice = v;
                }
            }
            EngineKind::GrokBot => {
                if voice.is_some() {
                    c.grok_bot.voice = voice;
                }
            }
            EngineKind::Mock => {}
            EngineKind::Pipeline => self.apply_pipeline(base, &mut c)?,
        }
        Ok(c)
    }

    fn apply_pipeline(&self, base: &Config, c: &mut Config) -> Result<()> {
        let bp = &base.pipeline;
        let p = &mut c.pipeline;

        // STT
        let sp = stt_parse(&self.stt.provider).ok_or_else(|| {
            anyhow::anyhow!(crate::tr!(
                "распознавание: нет провайдера {}",
                "recognition: no provider {}",
                self.stt.provider
            ))
        })?;
        if sp != bp.stt.provider {
            p.stt = crate::config::SttSection {
                provider: sp,
                api_key_env: stt_key_env(sp).into(),
                model: match sp {
                    SttProvider::Elevenlabs => "scribe_v3".into(),
                    _ => crate::config::SttSection::default().model,
                },
                ..Default::default()
            };
        }
        if let Some(m) = nonempty(&self.stt.model) {
            p.stt.model = m;
        }

        // LLM
        let want = self.llm.provider.as_str();
        if want != llm_id(&bp.llm) {
            let l = &mut p.llm;
            match want {
                "openai" => {
                    l.provider = LlmProvider::Openai;
                    l.base_url = None;
                    l.api_key_env = None;
                }
                "anthropic" => {
                    l.provider = LlmProvider::Anthropic;
                    l.base_url = None;
                    l.api_key_env = None;
                }
                "openrouter" => {
                    l.provider = LlmProvider::Openai;
                    l.base_url = Some(OPENROUTER.into());
                    l.api_key_env = Some("OPENROUTER_API_KEY".into());
                }
                "local" => bail!(crate::tr!(
                    "модель: локальный сервер задаётся в dotvoice.toml",
                    "model: a local server is set in dotvoice.toml"
                )),
                o => bail!(crate::tr!(
                    "модель: нет провайдера {o}",
                    "model: no provider {o}"
                )),
            }
            l.model = None;
            l.effort = None;
        }
        if let Some(m) = nonempty(&self.llm.model) {
            p.llm.model = Some(m);
        }
        p.llm.web_search = self.llm.search;
        if let Some(e) = nonempty(&self.llm.effort) {
            if !["low", "medium", "high"].contains(&e.as_str()) {
                bail!(crate::tr!(
                    "модель: effort low | medium | high",
                    "model: effort low | medium | high"
                ));
            }
            p.llm.effort = Some(e);
        }

        // TTS
        let t = &self.tts;
        let tp = tts_parse(&t.provider).ok_or_else(|| {
            anyhow::anyhow!(crate::tr!(
                "озвучка: нет провайдера {}",
                "speech: no provider {}",
                t.provider
            ))
        })?;
        if tp != bp.tts.provider {
            if tp == TtsProvider::Command {
                bail!(crate::tr!(
                    "озвучка: команда задаётся в dotvoice.toml",
                    "speech: the command is set in dotvoice.toml"
                ));
            }
            let d = crate::config::TtsSection::default();
            p.tts = crate::config::TtsSection {
                provider: tp,
                api_key_env: tts_key_env(tp).into(),
                model: match tp {
                    TtsProvider::Elevenlabs => "eleven_v4_turbo".into(),
                    TtsProvider::Piper => String::new(),
                    _ => d.model.clone(),
                },
                format: (tp == TtsProvider::Openrouter).then(|| "pcm".into()),
                ..d
            };
        }
        let s = &mut p.tts;
        if let Some(m) = nonempty(&t.model) {
            s.model = m;
        }
        if let Some(v) = nonempty(&t.voice) {
            s.voice = v;
            // Голоса по языкам из toml относятся к старому голосу.
            s.voices.clear();
        }
        if let Some(sp) = t.speed {
            if !(0.5..=2.0).contains(&sp) {
                bail!(crate::tr!(
                    "озвучка: скорость от 0.5 до 2",
                    "speech: speed from 0.5 to 2"
                ));
            }
            s.speed = Some(sp);
        }
        s.audio_tags = t.tags;
        if !t.expressiveness.is_empty() {
            if !["low", "medium"].contains(&t.expressiveness.as_str()) {
                bail!(crate::tr!(
                    "озвучка: выразительность low | medium",
                    "speech: expressiveness low | medium"
                ));
            }
            s.expressiveness = t.expressiveness.clone();
        }
        unit("stability", t.stability)?;
        unit("similarity", t.similarity)?;
        unit("style", t.style)?;
        s.stability = t.stability;
        s.similarity = t.similarity;
        s.style = t.style;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Problem {
    pub part: &'static str,
    pub text: String,
}

impl Bundle {
    /// Чего не хватает, чтобы связка заработала (с указанием части для страницы).
    pub fn problems_structured(&self, base: &Config) -> Vec<Problem> {
        let Ok(c) = self.apply(base) else {
            return vec![Problem {
                part: "bundle",
                text: crate::tr!("связка не применяется", "the engine does not apply"),
            }];
        };
        keys_of(&c, self.engine)
            .into_iter()
            .filter(|k| !k.present)
            .map(|k| Problem {
                part: k.part,
                text: k.missing_text(),
            })
            .collect()
    }

    /// Чего не хватает, чтобы связка заработала (нет ключа, нет файла входа).
    pub fn problems(&self, base: &Config) -> Vec<String> {
        self.problems_structured(base)
            .into_iter()
            .map(|p| p.text)
            .collect()
    }
}

fn host_only(url: &str) -> String {
    let rest = url
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority)
        .to_string()
}

/// Ключ (или файл входа) одной части связки. Сам ключ не показываем.
#[derive(Debug, Clone, Serialize)]
pub struct KeyState {
    /// stt | llm | tts | search | voice
    pub part: &'static str,
    /// Имя переменной окружения; пусто = ключ не нужен.
    pub env: String,
    pub present: bool,
    /// Пояснение, если это не переменная (файл входа ChatGPT, dot_id).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl KeyState {
    fn env(part: &'static str, env: &str, required: bool) -> Self {
        Self {
            part,
            env: env.to_string(),
            present: env.is_empty() || !required || secret_opt(env).is_some(),
            note: None,
        }
    }

    pub fn missing_text(&self) -> String {
        match &self.note {
            Some(n) => n.clone(),
            None => crate::tr!("нет ключа {}", "no key {}", self.env),
        }
    }
}

/// Ключ обязателен только у официального адреса провайдера: локальные
/// серверы со своим base_url работают и без ключа.
fn official(base_url: &Option<String>) -> bool {
    base_url.is_none()
}

/// Ключи, нужные движку `kind` с конфигом `c` (связка уже применена).
pub fn keys_of(c: &Config, kind: EngineKind) -> Vec<KeyState> {
    let mut v = vec![];
    match kind {
        EngineKind::Mock => {}
        EngineKind::Chatgpt | EngineKind::ChatgptDot => {
            let file_ok = c.chatgpt.auth_file.as_ref().is_some_and(|p| p.is_file());
            v.push(KeyState {
                part: "voice",
                env: String::new(),
                present: file_ok,
                note: (!file_ok).then(|| {
                    crate::tr!(
                        "нет файла входа ChatGPT ([chatgpt] auth_file)",
                        "no ChatGPT sign-in file ([chatgpt] auth_file)"
                    )
                }),
            });
            if kind == EngineKind::ChatgptDot && c.chatgpt.dot_id.is_none() {
                v.push(KeyState {
                    part: "voice",
                    env: String::new(),
                    present: false,
                    note: Some(crate::tr!(
                        "не задан [chatgpt] dot_id",
                        "[chatgpt] dot_id is not set"
                    )),
                });
            }
        }
        EngineKind::GrokBot => {
            let file = c.grok_bot.auth_file.as_ref().is_some_and(|p| p.is_file());
            let mut need = |present: bool, note: String| {
                v.push(KeyState {
                    part: "voice",
                    env: String::new(),
                    present,
                    note: (!present).then_some(note),
                });
            };
            need(
                file,
                crate::tr!(
                    "нет файла входа Grok Bot ([grok_bot] auth_file, dotvoice grok-login)",
                    "no Grok Bot sign-in file ([grok_bot] auth_file, dotvoice grok-login)"
                ),
            );
            if c.grok_bot.agent_id.is_none() {
                need(
                    false,
                    crate::tr!(
                        "не задан [grok_bot] agent_id",
                        "[grok_bot] agent_id is not set"
                    ),
                );
            }
        }
        EngineKind::OpenaiRealtime => {
            v.push(KeyState::env("voice", &c.openai_realtime.api_key_env, true));
            if c.openai_realtime.web_search {
                v.push(search_key(c));
            }
        }
        EngineKind::GeminiLive => {
            v.push(KeyState::env("voice", &c.gemini_live.api_key_env, true));
        }
        EngineKind::Pipeline => {
            let p = &c.pipeline;
            let mut k = keys_of_pipeline(p);
            if p.llm.web_search && !p.llm.native_search() {
                k.insert(2, search_key(c));
            }
            v.extend(k);
        }
    }
    v
}

/// Ключи распознавания, модели и озвучки (без поиска).
pub fn keys_of_pipeline(p: &crate::config::PipelineSection) -> Vec<KeyState> {
    let l = &p.llm;
    let llm_required = matches!(llm_id(l), "anthropic" | "openai" | "openrouter");
    vec![
        KeyState::env("stt", &p.stt.api_key_env, official(&p.stt.base_url)),
        KeyState::env("llm", &l.key_env(), llm_required),
        KeyState::env(
            "tts",
            &p.tts.api_key_env,
            official(&p.tts.base_url)
                && !matches!(p.tts.provider, TtsProvider::Piper | TtsProvider::Command),
        ),
    ]
}

fn search_key(c: &Config) -> KeyState {
    let w = &c.web_search;
    KeyState::env("search", &w.key_env(), w.enabled && official(&w.base_url))
}

/// Ключи всех вариантов для формы: что будет, если выбрать провайдера.
pub fn key_catalog(base: &Config) -> Value {
    let p = &base.pipeline;
    let env_state = |env: &str, required: bool| json!({"env": env, "present": env.is_empty() || !required || secret_opt(env).is_some()});
    let stt = ["openai", "elevenlabs", "openrouter"]
        .iter()
        .map(|id| {
            let sp = stt_parse(id).unwrap();
            let (env, req) = if sp == p.stt.provider {
                (p.stt.api_key_env.clone(), official(&p.stt.base_url))
            } else {
                (stt_key_env(sp).to_string(), true)
            };
            (id.to_string(), env_state(&env, req))
        })
        .collect::<serde_json::Map<_, _>>();
    let mut llm = serde_json::Map::new();
    let cur = llm_id(&p.llm);
    for id in ["openai", "anthropic", "openrouter", "local"] {
        let st = if id == cur {
            env_state(&p.llm.key_env(), id != "local")
        } else {
            match id {
                "openai" => env_state("OPENAI_API_KEY", true),
                "anthropic" => env_state("ANTHROPIC_API_KEY", true),
                "openrouter" => env_state("OPENROUTER_API_KEY", true),
                _ => continue,
            }
        };
        llm.insert(id.into(), st);
    }
    let tts = ["openai", "elevenlabs", "openrouter", "piper", "command"]
        .iter()
        .filter_map(|id| {
            let tp = tts_parse(id).unwrap();
            if tp == p.tts.provider {
                let req = official(&p.tts.base_url) && !p.tts.api_key_env.is_empty();
                Some((id.to_string(), env_state(&p.tts.api_key_env, req)))
            } else if tp == TtsProvider::Command {
                None
            } else {
                Some((id.to_string(), env_state(tts_key_env(tp), true)))
            }
        })
        .collect::<serde_json::Map<_, _>>();
    let voice = [
        EngineKind::Chatgpt,
        EngineKind::ChatgptDot,
        EngineKind::OpenaiRealtime,
        EngineKind::GeminiLive,
        EngineKind::GrokBot,
    ]
    .iter()
    .map(|k| {
        let ks = keys_of(base, *k)
            .into_iter()
            .filter(|s| s.part == "voice")
            .collect::<Vec<_>>();
        (k.as_str().to_string(), json!(ks))
    })
    .collect::<serde_json::Map<_, _>>();
    let w = &base.web_search;
    json!({
        "stt": stt,
        "llm": llm,
        "tts": tts,
        "voice": voice,
        "search": env_state(&w.key_env(), w.enabled && official(&w.base_url)),
        "search_enabled": w.enabled,
        // Что задано в toml: эти варианты сохраняют свои адреса и ключи.
        "toml": {
            "stt": stt_id(p.stt.provider),
            "llm": cur,
            "llm_host": host_only(&p.llm.base()),
            "tts": tts_id(p.tts.provider),
        },
    })
}

/// Причина сбоя человеческими словами для страницы.
pub fn reason_text(err: &str) -> String {
    let m = err.to_lowercase();
    for p in ["переменная окружения ", "environment variable "] {
        if let Some(i) = err.find(p) {
            let name: String = err[i + p.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                return crate::tr!("нет ключа {name}", "no key {name}");
            }
        }
    }
    // Уже человеческие слова (на любом из двух языков) — как есть.
    let plain = ["нет ключа", "нет файла", "не задан", "no key", "no chatgpt"];
    if plain.iter().any(|p| m.starts_with(p)) || m.contains("is not set") {
        return err.chars().take(120).collect();
    }
    if m.contains("лимит трат") || m.contains("spending limit") {
        return crate::tr!("лимит трат исчерпан", "the spending limit is used up");
    }
    if crate::engine::is_quota_error(&m) {
        return crate::tr!(
            "исчерпан лимит у провайдера",
            "the provider's limit ran out"
        );
    }
    if crate::engine::is_auth_error(&m) {
        return crate::tr!(
            "ключ не принят или вход истёк",
            "the key is not accepted or the sign-in expired"
        );
    }
    if m.contains("timed out") || m.contains("timeout") || m.contains("таймаут") {
        return crate::tr!("не ответила вовремя", "did not answer in time");
    }
    if m.contains("connect") || m.contains("dns") || m.contains("connection") {
        return crate::tr!("нет связи с сервисом", "cannot reach the service");
    }
    err.chars().take(120).collect()
}

/// Голоса ElevenLabs из библиотеки аккаунта (id, имя) — для выбора на
/// странице. Ключ берётся из окружения и наружу не уходит.
pub async fn elevenlabs_voices(base: &Config) -> Result<Vec<(String, String)>> {
    let mut t = base.pipeline.tts.clone();
    if t.provider != TtsProvider::Elevenlabs {
        t.base_url = None;
        t.api_key_env = tts_key_env(TtsProvider::Elevenlabs).into();
    }
    let key = crate::config::secret(&t.api_key_env)?;
    let base_url = t
        .base_url
        .clone()
        .unwrap_or_else(|| "https://api.elevenlabs.io".into());
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()?;
    let r = http
        .get(format!("{}/v1/voices", base_url.trim_end_matches('/')))
        .header("xi-api-key", key)
        .send()
        .await?;
    if !r.status().is_success() {
        bail!("ElevenLabs: HTTP {}", r.status());
    }
    let v: Value = r.json().await?;
    Ok(v["voices"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    Some((
                        x["voice_id"].as_str()?.to_string(),
                        x["name"].as_str().unwrap_or("").chars().take(60).collect(),
                    ))
                })
                .take(300)
                .collect()
        })
        .unwrap_or_default())
}

// ---------------- проверка связки ----------------

/// Фраза проверки и вопрос модели — на языке колонки.
fn check_phrase() -> String {
    crate::tr!(
        "Привет! Это проверка связи.",
        "Hi! This is a connection check."
    )
}

fn check_ask() -> String {
    crate::tr!(
        "Это проверка связи. Ответь одной короткой живой фразой, что всё работает.",
        "This is a connection check. Answer with one short lively sentence that everything works."
    )
}

fn step(part: &str, ok: bool, ms: u128, detail: impl Into<String>) -> Value {
    json!({"part": part, "ok": ok, "ms": ms as u64, "detail": detail.into()})
}

/// Короткая проверка связки, без сохранения. Сборка: озвучить фразу,
/// распознать её, спросить модель, озвучить ответ (WAV для браузера).
/// Голос целиком: подключиться и дождаться готовности.
pub async fn check(rt: &std::sync::Arc<crate::runtime::Runtime>, b: &Bundle) -> Value {
    let c = match b.apply(&rt.cfg) {
        Ok(c) => c,
        Err(e) => {
            return json!({"ok": false, "steps": [step("bundle", false, 0, format!("{e:#}"))]});
        }
    };
    let missing: Vec<String> = b.problems(&rt.cfg);
    if !missing.is_empty() {
        return json!({"ok": false, "steps": [step("keys", false, 0, missing.join(", "))]});
    }
    if b.is_pipeline() {
        check_pipeline(rt, &c).await
    } else {
        check_voice(rt, &c, b.engine).await
    }
}

async fn check_pipeline(rt: &std::sync::Arc<crate::runtime::Runtime>, c: &Config) -> Value {
    use crate::engine::providers;
    use std::time::Instant;
    let p = &c.pipeline;
    let lang = rt.lang2();
    let tts = providers::tts_for_lang(&p.tts, &lang);
    let http = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(25))
        .connect_timeout(std::time::Duration::from_secs(8))
        .build()
    {
        Ok(h) => h,
        Err(e) => return json!({"ok": false, "steps": [step("http", false, 0, e.to_string())]}),
    };
    let mut steps = vec![];

    // 1. Озвучка фразы (48 kHz).
    let t = Instant::now();
    let pcm = synth(&http, &tts, &lang, &check_phrase()).await;
    let tts_ok = pcm.as_ref().is_ok_and(|v| !v.is_empty());
    steps.push(match &pcm {
        Ok(v) if !v.is_empty() => step(
            "tts",
            true,
            t.elapsed().as_millis(),
            crate::tr!(
                "{:.1} с звука",
                "{:.1} s of sound",
                v.len() as f32 / 48_000.0
            ),
        ),
        Ok(_) => step(
            "tts",
            false,
            t.elapsed().as_millis(),
            crate::tr!("пустой звук", "empty sound"),
        ),
        Err(e) => step(
            "tts",
            false,
            t.elapsed().as_millis(),
            reason_text(&format!("{e:#}")),
        ),
    });

    // 2. Распознавание того, что озвучили (без озвучки — секунда тишины).
    let audio16 = match &pcm {
        Ok(v) if !v.is_empty() => crate::dsp::resample(v, 48_000, 16_000),
        _ => vec![0i16; 16_000],
    };
    let t = Instant::now();
    let heard = crate::engine::providers::transcribe(&http, &p.stt, &lang, &audio16).await;
    steps.push(match &heard {
        Ok(h) => step(
            "stt",
            true,
            t.elapsed().as_millis(),
            if h.is_empty() {
                crate::tr!("(тишина)", "(silence)")
            } else {
                format!("«{h}»")
            },
        ),
        Err(e) => step(
            "stt",
            false,
            t.elapsed().as_millis(),
            reason_text(&format!("{e:#}")),
        ),
    });

    // 3. Модель.
    let t = Instant::now();
    let answer = ask(&http, &p.llm).await;
    steps.push(match &answer {
        Ok(a) => step(
            "llm",
            true,
            t.elapsed().as_millis(),
            format!("«{}»", providers::strip_tags(a).trim()),
        ),
        Err(e) => step(
            "llm",
            false,
            t.elapsed().as_millis(),
            reason_text(&format!("{e:#}")),
        ),
    });

    // 4. Ответ голосом — для браузера, 24 kHz WAV.
    let mut audio = None;
    if let (Ok(a), true) = (&answer, tts_ok) {
        let t = Instant::now();
        match synth(&http, &tts, &lang, a).await {
            Ok(v) if !v.is_empty() => {
                let v24 = crate::dsp::resample(&v, 48_000, 24_000);
                use base64::Engine as _;
                audio = Some(
                    base64::engine::general_purpose::STANDARD
                        .encode(crate::dsp::wav_encode(&v24, 24_000)),
                );
                steps.push(step(
                    "say",
                    true,
                    t.elapsed().as_millis(),
                    crate::tr!("ответ готов к прослушиванию", "the answer is ready to play"),
                ));
            }
            Ok(_) => steps.push(step(
                "say",
                false,
                t.elapsed().as_millis(),
                crate::tr!("пустой звук", "empty sound"),
            )),
            Err(e) => steps.push(step(
                "say",
                false,
                t.elapsed().as_millis(),
                reason_text(&format!("{e:#}")),
            )),
        }
    }
    let ok = steps.iter().all(|s| s["ok"].as_bool() == Some(true));
    let budget = &rt.budget;
    // Проверка: фраза озвучена дважды (вопрос и ответ) и распознана.
    budget.charge_use(crate::budget::Use::Tts {
        service: crate::budget::svc(&c.pipeline.tts.provider),
        model: c.pipeline.tts.model.clone(),
        chars: check_phrase().chars().count() as u64 * 2,
    });
    budget.charge_use(crate::budget::Use::Stt {
        service: crate::budget::svc(&c.pipeline.stt.provider),
        model: c.pipeline.stt.model.clone(),
        secs: audio16.len() as f64 / 16_000.0,
    });
    json!({
        "ok": ok,
        "steps": steps,
        "heard": heard.ok(),
        "answer": answer.ok().map(|a| providers::strip_tags(&a).trim().to_string()),
        "audio": audio,
    })
}

async fn synth(
    http: &reqwest::Client,
    tts: &crate::config::TtsSection,
    lang: &str,
    text: &str,
) -> Result<Vec<i16>> {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<i16>>(64);
    let collect = tokio::spawn(async move {
        let mut all = vec![];
        while let Some(f) = rx.recv().await {
            all.extend_from_slice(&f);
        }
        all
    });
    let r = crate::engine::providers::speak(http, tts, lang, text, &tx).await;
    drop(tx);
    let all = collect.await.unwrap_or_default();
    r.map(|_| all)
}

async fn ask(http: &reqwest::Client, l: &crate::config::LlmSection) -> Result<String> {
    use crate::engine::providers::{self, LlmEvent};
    let anthropic = l.provider == LlmProvider::Anthropic;
    let key = secret_opt(&l.key_env());
    let base = l.base();
    let body = if anthropic {
        json!({
            "model": l.model(),
            "max_tokens": 400,
            "system": l.system_prompt,
            "messages": [{"role": "user", "content": check_ask()}],
            "stream": true,
            "output_config": {"effort": "low"},
        })
    } else {
        json!({
            "model": l.model(),
            "messages": [
                {"role": "system", "content": l.system_prompt},
                {"role": "user", "content": check_ask()},
            ],
            "stream": true,
        })
    };
    let (tx, mut rx) = tokio::sync::mpsc::channel::<LlmEvent>(64);
    let h = http.clone();
    let task = tokio::spawn(async move {
        if anthropic {
            providers::messages_stream(&h, &base, key.as_deref(), body, tx).await
        } else {
            providers::chat_stream(&h, &base, key.as_deref(), body, tx).await
        }
    });
    let mut text = String::new();
    while let Some(ev) = rx.recv().await {
        if let LlmEvent::Text(t) = ev {
            text.push_str(&t);
        }
    }
    task.await.map_err(|e| anyhow::anyhow!("{e}"))??;
    if text.trim().is_empty() {
        bail!(crate::tr!(
            "модель ответила пустым текстом",
            "the model answered with empty text"
        ));
    }
    Ok(text)
}

const CHECK_PHRASE_WAV: &[u8] = include_bytes!("../data/check-phrase.wav");

fn check_phrase_pcm16() -> Vec<i16> {
    let off = crate::dsp::wav_header(CHECK_PHRASE_WAV)
        .map(|(_, _, o)| o)
        .unwrap_or(44);
    if CHECK_PHRASE_WAV.len() <= off {
        return crate::dsp::tone(440.0, 500, 16_000, 0.25);
    }
    crate::proto::pcm_from_le(&CHECK_PHRASE_WAV[off..])
}

async fn check_voice(
    rt: &std::sync::Arc<crate::runtime::Runtime>,
    c: &Config,
    kind: EngineKind,
) -> Value {
    use crate::engine::{CallParams, Engine, channels};
    use crate::proto::ServerMsg;
    use std::time::{Duration, Instant};
    let t = Instant::now();
    let engine = match Engine::build(c, kind, rt.ha.clone()) {
        Ok(e) => e,
        Err(e) => {
            return json!({"ok": false, "steps": [step("voice", false, 0, reason_text(&format!("{e:#}")))]});
        }
    };
    let (mut io, mut ch) = channels();
    let params = CallParams::new(std::sync::Arc::clone(rt), "web-check");
    let run = tokio::spawn(async move { engine.run(params, &mut io).await });
    let mut run = Some(run);
    let deadline = tokio::time::sleep(Duration::from_secs(15));
    tokio::pin!(deadline);
    let res: std::result::Result<(), String> = loop {
        tokio::select! {
            _ = &mut deadline => break Err(crate::tr!("не ответила вовремя", "did not answer in time")),
            m = ch.evt_rx.recv() => match m {
                Some(ServerMsg::Ready { .. }) => break Ok(()),
                Some(ServerMsg::Error { message }) => break Err(reason_text(&message)),
                Some(_) => {}
                None => break Err(crate::tr!("сессия закрылась", "the session closed")),
            },
            r = async { run.as_mut().unwrap().await }, if run.is_some() => {
                run = None;
                break match r {
                    Ok(Ok(())) => Err(crate::tr!("сессия закрылась без готовности", "the session closed before it was ready")),
                    Ok(Err(e)) => Err(reason_text(&format!("{e:#}"))),
                    Err(e) => Err(e.to_string()),
                };
            }
        }
    };
    let connect_ms = t.elapsed().as_millis();
    if let Err(e) = res {
        let _ = ch.stop_tx.send(true);
        drop(ch.mic_tx);
        if let Some(r) = run {
            let _ = tokio::time::timeout(Duration::from_secs(3), r).await;
        }
        return json!({
            "ok": false,
            "steps": [step("voice", false, connect_ms, e)],
        });
    }

    // После Ready подаём тестовую фразу кадрами по 20 мс (320 сэмплов @ 16 kHz) + 1.5 с тишины.
    let pcm_in = check_phrase_pcm16();
    let mic_tx = ch.mic_tx;
    let frame_delay = if kind == EngineKind::Mock {
        Duration::from_millis(2)
    } else {
        Duration::from_millis(20)
    };
    let feed = tokio::spawn(async move {
        for chunk in pcm_in.chunks(320) {
            if mic_tx.send(chunk.to_vec()).await.is_err() {
                return;
            }
            tokio::time::sleep(frame_delay).await;
        }
        let silence = vec![0i16; 320];
        let silence_frames = if kind == EngineKind::Mock { 15 } else { 75 };
        for _ in 0..silence_frames {
            if mic_tx.send(silence.clone()).await.is_err() {
                return;
            }
            tokio::time::sleep(frame_delay).await;
        }
    });

    let ask_started = Instant::now();
    let mut spk48: Vec<i16> = Vec::new();
    let mut first_audio_ms: Option<u128> = None;
    let mut last_audio_at: Option<Instant> = None;
    let max_wait = Duration::from_secs(12);
    let silence_tail = Duration::from_millis(1200);

    loop {
        if ask_started.elapsed() >= max_wait {
            break;
        }
        if let Some(la) = last_audio_at
            && la.elapsed() >= silence_tail
        {
            break;
        }
        let wait_step = if let Some(la) = last_audio_at {
            silence_tail.saturating_sub(la.elapsed())
        } else {
            max_wait.saturating_sub(ask_started.elapsed())
        };
        tokio::select! {
            _ = tokio::time::sleep(wait_step) => break,
            pkt = ch.spk_rx.recv() => match pkt {
                Some(samples) if !samples.is_empty() => {
                    if first_audio_ms.is_none() {
                        first_audio_ms = Some(ask_started.elapsed().as_millis());
                    }
                    last_audio_at = Some(Instant::now());
                    spk48.extend_from_slice(&samples);
                    // Ограничим ответ ~10 с звука, чтобы не раздувать ответ API.
                    if spk48.len() >= 48_000 * 10 {
                        break;
                    }
                }
                Some(_) => {}
                None => break,
            },
            ev = ch.evt_rx.recv() => match ev {
                Some(ServerMsg::Error { message }) => {
                    tracing::warn!("check_voice error: {message}");
                    if spk48.is_empty() {
                        break;
                    }
                }
                // Канал закрыт: recv() отдаёт None сразу, без break цикл крутил бы ядро до max_wait.
                None => break,
                Some(ServerMsg::End { .. }) => {
                    if !spk48.is_empty() {
                        break;
                    }
                }
                _ => {}
            }
        }
    }

    feed.abort();
    let _ = ch.stop_tx.send(true);
    if let Some(r) = run
        && tokio::time::timeout(Duration::from_secs(3), r)
            .await
            .is_err()
    {
        tracing::warn!(
            "{}",
            crate::tr!(
                "проверка связки: движок не закрылся за 3 с",
                "engine check: the engine did not close in 3 s"
            )
        );
    }

    let mut steps = vec![step(
        "voice",
        true,
        connect_ms,
        crate::tr!("подключилась, готова говорить", "connected, ready to talk"),
    )];
    let mut audio = None;
    if let Some(fa) = first_audio_ms {
        steps.push(step(
            "first_audio",
            true,
            fa,
            crate::tr!("Первый звук через {fa} мс", "First sound after {fa} ms"),
        ));
    }
    if !spk48.is_empty() {
        let secs = spk48.len() as f32 / 48_000.0;
        let pcm24 = crate::dsp::resample(&spk48, 48_000, 24_000);
        use base64::Engine as _;
        audio = Some(
            base64::engine::general_purpose::STANDARD
                .encode(crate::dsp::wav_encode(&pcm24, 24_000)),
        );
        steps.push(step(
            "say",
            true,
            ask_started.elapsed().as_millis(),
            crate::tr!("{secs:.1} с звука", "{secs:.1} s of sound"),
        ));
    } else {
        steps.push(step(
            "say",
            false,
            ask_started.elapsed().as_millis(),
            crate::tr!("ответ голосом не пришёл", "no spoken answer came"),
        ));
    }
    let ok = steps.iter().all(|s| s["ok"].as_bool() == Some(true));
    json!({
        "ok": ok,
        "steps": steps,
        "audio": audio,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(extra: &str) -> Config {
        Config::parse(&format!(
            "engine = \"pipeline\"\nfallback = [\"gemini_live\"]\n{extra}"
        ))
        .unwrap()
    }

    #[test]
    fn from_config_roundtrip() {
        let c = cfg(
            "[pipeline.llm]\nprovider = \"anthropic\"\n[pipeline.tts]\nprovider = \"elevenlabs\"\nmodel = \"eleven_v4_turbo\"\nvoice = \"V1\"\napi_key_env = \"EL\"\n",
        );
        let b = Bundle::from_config(&c, EngineKind::Pipeline);
        assert_eq!(b.llm.provider, "anthropic");
        assert_eq!(b.tts.provider, "elevenlabs");
        let c2 = b.apply(&c).unwrap();
        assert_eq!(c2.pipeline.tts.api_key_env, "EL");
        assert_eq!(c2.pipeline.llm.model(), "claude-haiku-5-5");
    }

    #[test]
    fn provider_switch_uses_defaults_not_toml() {
        let c = cfg(
            "[pipeline.tts]\nprovider = \"openai\"\nbase_url = \"http://local:1\"\napi_key_env = \"MY\"\n",
        );
        let mut b = Bundle::from_config(&c, EngineKind::Pipeline);
        b.tts.provider = "elevenlabs".into();
        b.tts.model = None;
        b.tts.voice = Some("abc".into());
        b.llm.provider = "openrouter".into();
        b.llm.model = Some("x/y".into());
        let c2 = b.apply(&c).unwrap();
        let t = &c2.pipeline.tts;
        assert_eq!(t.base_url, None);
        assert_eq!(t.api_key_env, "ELEVENLABS_API_KEY");
        assert_eq!(t.model, "eleven_v4_turbo");
        assert_eq!(t.voice, "abc");
        assert!(c2.pipeline.llm.base().contains("openrouter.ai"));
        assert_eq!(c2.pipeline.llm.key_env(), "OPENROUTER_API_KEY");
        assert!(c2.pipeline.llm.native_search());
    }

    #[test]
    fn page_cannot_set_command_or_local() {
        let c = cfg("");
        let mut b = Bundle::from_config(&c, EngineKind::Pipeline);
        b.tts.provider = "command".into();
        assert!(b.apply(&c).is_err());
        let mut b = Bundle::from_config(&c, EngineKind::Pipeline);
        b.llm.provider = "local".into();
        assert!(b.apply(&c).is_err());
        let mut b = Bundle::from_config(&c, EngineKind::Pipeline);
        b.tts.stability = Some(1.5);
        assert!(b.apply(&c).is_err());
    }

    #[test]
    fn voice_overlay_and_missing_keys() {
        let c = cfg("[gemini_live]\napi_key_env = \"DV_TEST_NO_SUCH_KEY\"\n");
        let b = Bundle {
            engine: EngineKind::GeminiLive,
            model: Some("m2".into()),
            voice: Some("Kore".into()),
            search: false,
            thinking: Some("High".into()),
            ..Default::default()
        };
        let c2 = b.apply(&c).unwrap();
        assert_eq!(c2.engine, EngineKind::GeminiLive);
        assert_eq!(c2.gemini_live.model, "m2");
        assert_eq!(c2.gemini_live.thinking_level.as_deref(), Some("high"));
        let bad = Bundle {
            thinking: Some("max".into()),
            ..b.clone()
        };
        assert!(bad.apply(&c).is_err());
        assert!(!c2.gemini_live.google_search);
        assert_eq!(
            b.problems(&c),
            vec!["нет ключа DV_TEST_NO_SUCH_KEY".to_string()]
        );
    }

    #[test]
    fn library_resolves_and_validates() {
        let c = cfg("");
        let p = Bundle::from_config(&c, EngineKind::Pipeline);
        let mut alt = p.clone();
        alt.tts.voice = Some("ash".into());
        let mut l = Library {
            items: vec![
                Saved { id: "a".into(), name: "Быстрая".into(), bundle: p.clone() },
                Saved { id: "b".into(), name: "Красивый голос".into(), bundle: alt.clone() },
                Saved { id: "c".into(), name: "Про запас".into(), bundle: p.clone() },
            ],
            primary: "b".into(),
            backup: Some("a".into()),
        };
        l.validate(&c).unwrap();
        let r = l.resolve().unwrap();
        assert_eq!(r.primary, alt);
        assert_eq!(r.backup, Some(p.clone()));

        l.backup = Some("b".into());
        assert!(l.validate(&c).is_err(), "одна и та же связка в двух слотах");
        l.backup = Some("nope".into());
        assert!(l.validate(&c).is_err());
        l.backup = None;
        l.items[2].id = "a".into();
        assert!(l.validate(&c).is_err(), "повторный id");
        l.items[2].id = "c".into();
        l.items[2].name = "  ".into();
        assert!(l.validate(&c).is_err(), "пустое имя");
    }

    #[test]
    fn with_bundles_keeps_other_items() {
        let c = cfg("");
        let p = Bundle::from_config(&c, EngineKind::Pipeline);
        let g = Bundle::from_config(&c, EngineKind::GeminiLive);
        let l = Library::with_bundles(None, Bundles { primary: p.clone(), backup: None });
        assert_eq!(l.items.len(), 1);
        let mut l2 = l.clone();
        l2.items.push(Saved { id: "x".into(), name: "Лишняя".into(), bundle: g.clone() });
        let l3 = Library::with_bundles(Some(&l2), Bundles { primary: g.clone(), backup: Some(p.clone()) });
        assert_eq!(l3.items.len(), 3, "лишняя связка осталась, запасная добавлена");
        let r = l3.resolve().unwrap();
        assert_eq!(r.primary, g);
        assert_eq!(r.backup, Some(p));
        assert!(l3.get("x").is_some());
    }

    #[test]
    fn reasons() {
        assert_eq!(
            reason_text("переменная окружения ANTHROPIC_API_KEY не задана"),
            "нет ключа ANTHROPIC_API_KEY"
        );
        assert_eq!(
            reason_text("Claude: HTTP 429: rate_limit"),
            "исчерпан лимит у провайдера"
        );
        assert_eq!(
            reason_text("HTTP 401 Unauthorized"),
            "ключ не принят или вход истёк"
        );
        assert_eq!(reason_text("operation timed out"), "не ответила вовремя");
        // Английский текст ошибки (колонка на английском) разбирается так же.
        assert_eq!(
            reason_text("environment variable ANTHROPIC_API_KEY is not set"),
            "нет ключа ANTHROPIC_API_KEY"
        );
        assert_eq!(
            reason_text("main: spending limit reached"),
            reason_text("основная: лимит трат исчерпан")
        );
    }
}
