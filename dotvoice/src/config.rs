//! Конфиг dotvoice (TOML). Шаблон с комментариями: `deploy/dotvoice.example.toml`.
//!
//! Ключи API в конфиг не пишутся: в конфиге только ИМЯ переменной окружения
//! (`api_key_env`), сам ключ — в окружении процесса (.env, systemd, docker).

use crate::auth::AuthKind;
use crate::signaling::{SessionOptions, VoiceMode};
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, serde::Serialize, clap::ValueEnum,
)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    /// «Попугай» без сети, для проверки звука.
    Mock,
    /// ChatGPT Voice по подписке (веб-сессия), основной ассистент.
    Chatgpt,
    /// ChatGPT Dot по подписке (веб-сессия), как в agent-bridge.
    ChatgptDot,
    /// OpenAI Realtime API по ключу (платно за минуты).
    OpenaiRealtime,
    /// Конвейер STT -> LLM -> TTS, провайдеры на выбор.
    Pipeline,
    /// Gemini Live API по ключу Google AI Studio.
    GeminiLive,
    /// Свой Grok Bot по входу в аккаунт (docs/PROTOCOLS.md, раздел 10).
    GrokBot,
}

impl EngineKind {
    pub const ALL: [EngineKind; 7] = [
        EngineKind::Mock,
        EngineKind::Chatgpt,
        EngineKind::ChatgptDot,
        EngineKind::OpenaiRealtime,
        EngineKind::Pipeline,
        EngineKind::GeminiLive,
        EngineKind::GrokBot,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            EngineKind::Mock => "mock",
            EngineKind::Chatgpt => "chatgpt",
            EngineKind::ChatgptDot => "chatgpt_dot",
            EngineKind::OpenaiRealtime => "openai_realtime",
            EngineKind::Pipeline => "pipeline",
            EngineKind::GeminiLive => "gemini_live",
            EngineKind::GrokBot => "grok_bot",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s.trim())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Не используется: адрес бывшего режима `serve` (хук на домашнем
    /// сервере, убран 09.12.2026). Читается, чтобы старые конфиги не падали.
    #[serde(default = "d_listen")]
    pub listen: String,
    pub engine: EngineKind,
    /// Язык по умолчанию, BCP-47 (ru-RU). Провайдерам уходит в нужном им виде.
    #[serde(default = "d_language")]
    pub language: String,
    #[serde(default)]
    pub chatgpt: ChatGptSection,
    #[serde(default)]
    pub openai_realtime: RealtimeSection,
    #[serde(default)]
    pub pipeline: PipelineSection,
    #[serde(default)]
    pub home_assistant: HaSection,
    #[serde(default)]
    pub edge: EdgeSection,
    /// Запасные движки по порядку: если основной не поднялся (сессия истекла,
    /// 403, таймаут), звонок уходит в следующий.
    #[serde(default)]
    pub fallback: Vec<EngineKind>,
    /// Сколько секунд не пробовать упавший движок.
    #[serde(default = "d_cooldown")]
    pub fallback_cooldown_s: u64,
    #[serde(default)]
    pub routes: RoutesSection,
    #[serde(default)]
    pub gemini_live: GeminiSection,
    #[serde(default)]
    pub grok_bot: GrokBotSection,
    #[serde(default)]
    pub assistant: AssistantSection,
    #[serde(default)]
    pub budget: BudgetSection,
    #[serde(default)]
    pub notify: NotifySection,
    #[serde(default)]
    pub notices: NoticesSection,
    #[serde(default)]
    pub control: ControlSection,
    #[serde(default)]
    pub music: MusicSection,
    #[serde(default)]
    pub media: MediaSection,
    #[serde(default)]
    pub night: NightSection,
    #[serde(default)]
    pub airplay: AirplaySection,
    #[serde(default)]
    pub spotify: SpotifySection,
    #[serde(default)]
    pub led: LedSection,
    #[serde(default)]
    pub journal: JournalSection,
    #[serde(default)]
    pub weather: WeatherSection,
    #[serde(default)]
    pub web_search: WebSearchSection,
    #[serde(default)]
    pub mcp: McpSection,
    /// Сценарии: фраза -> цепочка действий.
    #[serde(default)]
    pub scenes: Vec<Scene>,
}

fn d_cooldown() -> u64 {
    300
}

/// Какой движок берёт ход в зависимости от того, как он начался.
/// Порядок: ручной выбор (голос/HTTP) > device > wake > button > engine.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RoutesSection {
    /// Ход по кнопке Action.
    pub button: Option<EngineKind>,
    /// Имя модели слова пробуждения (owwModel без _v0.1 и .onnx) -> движок.
    pub wake: std::collections::BTreeMap<String, EngineKind>,
    /// device_id Echo -> движок (несколько колонок с разными ролями).
    pub device: std::collections::BTreeMap<String, EngineKind>,
}

/// The owner's own Grok Bot (docs/PROTOCOLS.md, section 10).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GrokBotSection {
    /// Written by `dotvoice grok-login`.
    pub auth_file: Option<PathBuf>,
    /// Which Bot answers: an id from `dotvoice grok-bots`.
    pub agent_id: Option<String>,
    /// Empty = the built-in version. Change it if the service calls it too old.
    pub client_version: Option<String>,
    /// Voice, language ("en") and speed; empty = as set for the Bot in its app.
    pub voice: Option<String>,
    pub language: Option<String>,
    pub speed: Option<f64>,
    /// Only for tests with a fake service on this machine.
    pub upstream: Option<String>,
}

/// Gemini Live API (WebSocket BidiGenerateContent).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GeminiSection {
    pub url: String,
    /// "auto" = самая новая Live-модель из списка моделей ключа
    /// (GET {api_base}/models, метод bidiGenerateContent). Иначе id модели.
    pub model: String,
    /// Модель, если "auto" не смог получить список.
    pub fallback_model: String,
    /// REST API Gemini: список моделей и голосов.
    pub api_base: String,
    /// Уровень размышлений: low | medium | high. Пусто = как у модели.
    /// gemini-3.8-live его не принимает (не отправляется).
    pub thinking_level: Option<String>,
    /// Инструменты не останавливают разговор (behavior NON_BLOCKING).
    /// Пусто = только для моделей *-extended-thinking (там обязательно).
    pub async_tools: Option<bool>,
    /// Голос: имя готового голоса (Kore, Puck…) или id из /v1beta/voices.
    /// Пусто = голос модели по умолчанию.
    pub voice: Option<String>,
    /// Запасной промпт: используется, только если общий
    /// [pipeline.llm] system_prompt пуст.
    pub instructions: String,
    pub api_key_env: String,
    pub home_assistant_tool: bool,
    /// Встроенный поиск Google (tools: [{googleSearch: {}}]).
    pub google_search: bool,
    /// Дополнительные поля в setup как есть (если API поменяет формат).
    pub setup_extra: toml::Table,
}

impl Default for GeminiSection {
    fn default() -> Self {
        Self {
            url: "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent".into(),
            model: "auto".into(),
            fallback_model: "gemini-3.8-live".into(),
            api_base: "https://generativelanguage.googleapis.com/v1beta".into(),
            thinking_level: None,
            async_tools: None,
            voice: None,
            instructions: "You are a voice assistant in a smart speaker. Answer briefly and \
                           conversationally."
                .into(),
            api_key_env: "GEMINI_API_KEY".into(),
            home_assistant_tool: true,
            google_search: true,
            setup_extra: toml::Table::new(),
        }
    }
}

/// Локальные функции ассистента: таймеры, будильники, громкость, память.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AssistantSection {
    /// Папка состояния (таймеры, память, траты, выбранный движок).
    pub state_dir: PathBuf,
    /// IANA, например America/Los_Angeles. Пусто = часовой пояс системы.
    pub timezone: Option<String>,
    /// Команды без LLM (таймер, громкость, «запомни») в конвейере.
    pub local_commands: bool,
    /// Инструменты таймеров/громкости/памяти для моделей с function calling.
    pub tools: bool,
    /// Языки для language = "auto": первый — запасной.
    pub languages: Vec<String>,
    pub memory_max_facts: usize,
    pub memory_max_chars: usize,
    /// Сколько секунд после срока будильник ещё звонит после перезапуска.
    pub missed_grace_s: i64,
    /// Продолжение разговора: после ответа слушать столько секунд без слова
    /// пробуждения. 0 = одна реплика и звонок закрыт.
    pub follow_up_s: u32,
    /// То же по движкам: { pipeline = 6, chatgpt = 10 }.
    pub follow_up: BTreeMap<String, u32>,
    /// Ответ кончился вопросом — слушать дольше: человек думает над ответом.
    /// Не короче обычного окна; при обычном окне 0 тоже 0.
    pub follow_up_question_s: u32,
    /// Модель в этом ходе прочла чужой текст (поиск, MCP): запомнить, забыть,
    /// дом, сценарий и поиск телефона только по новой просьбе владельца.
    pub confirm_after_external: bool,
}

impl Default for AssistantSection {
    fn default() -> Self {
        Self {
            state_dir: PathBuf::from("./data"),
            timezone: None,
            local_commands: true,
            tools: true,
            languages: vec!["ru".into(), "en".into()],
            memory_max_facts: 50,
            memory_max_chars: 2000,
            missed_grace_s: 600,
            follow_up_s: 8,
            follow_up: BTreeMap::new(),
            follow_up_question_s: 12,
            confirm_after_external: true,
        }
    }
}

/// Потолок трат на платные API. Цены — грубая оценка, сверить на сайтах.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BudgetSection {
    pub enabled: bool,
    pub daily_usd: f64,
    pub monthly_usd: f64,
    pub prices: Prices,
}

impl Default for BudgetSection {
    fn default() -> Self {
        Self {
            enabled: false,
            daily_usd: 1.0,
            monthly_usd: 15.0,
            prices: Prices::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, default)]
pub struct Prices {
    pub stt_per_min: f64,
    pub llm_per_1k_input: f64,
    pub llm_per_1k_output: f64,
    pub tts_per_1k_chars: f64,
    pub realtime_per_min: f64,
    pub gemini_live_per_min: f64,
    /// Поиск в интернете, $ за 1000 запросов (Claude и OpenAI: 10).
    pub web_search_per_1k: f64,
}

impl Default for Prices {
    fn default() -> Self {
        Self {
            stt_per_min: 0.003,
            llm_per_1k_input: 0.00025,
            llm_per_1k_output: 0.002,
            tts_per_1k_chars: 0.015,
            realtime_per_min: 0.10,
            // Платный уровень Gemini Live (ai.google.dev/pricing, 12.2026):
            // звук на вход 0.005 $/мин + речь модели 0.018 $/мин, с запасом.
            gemini_live_per_min: 0.023,
            web_search_per_1k: 10.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NotifyProvider {
    #[default]
    None,
    Ntfy,
    Pushover,
}

/// Оповещения на телефон о поломках.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NotifySection {
    pub provider: NotifyProvider,
    /// ntfy: сервер; https://ntfy.sh или свой.
    pub ntfy_server: String,
    /// ntfy: имя переменной с темой (тема = пароль, не публиковать).
    pub ntfy_topic_env: String,
    /// ntfy: переменная с токеном доступа (необязательно).
    pub ntfy_token_env: String,
    pub pushover_token_env: String,
    pub pushover_user_env: String,
    /// Одно и то же оповещение не чаще раза в столько секунд.
    pub min_interval_s: u64,
    /// Только для тестов: адрес Pushover.
    pub pushover_url: String,
}

impl Default for NotifySection {
    fn default() -> Self {
        Self {
            provider: NotifyProvider::None,
            ntfy_server: "https://ntfy.sh".into(),
            ntfy_topic_env: "NTFY_TOPIC".into(),
            ntfy_token_env: "NTFY_TOKEN".into(),
            pushover_token_env: "PUSHOVER_TOKEN".into(),
            pushover_user_env: "PUSHOVER_USER".into(),
            min_interval_s: 600,
            pushover_url: "https://api.pushover.net/1/messages.json".into(),
        }
    }
}

/// Короткие голосовые сообщения («основной недоступен», «лимит»).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NoticesSection {
    /// "pipeline" = озвучить через [pipeline.tts]; "tones" = только сигнал.
    pub voice: String,
}

impl Default for NoticesSection {
    fn default() -> Self {
        Self {
            voice: "pipeline".into(),
        }
    }
}

/// HTTP-управление для Home Assistant и Быстрых команд iPhone.
/// Музыка через Home Assistant + Music Assistant (Apple Music, радио и т.д.).
/// Сам звук до Echo доводит EchoMuse (Sendspin-плеер в Music Assistant).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MusicSection {
    pub enabled: bool,
    /// media_player Music Assistant для колонки, если её нет в players.
    pub default_player: Option<String>,
    /// device_id колонки -> media_player.
    pub players: BTreeMap<String, String>,
    /// Сервис запуска: "music_assistant.play_media" (по умолчанию) или
    /// "media_player.play_media".
    pub service: String,
    /// Провайдер по умолчанию в запросе, например "apple_music" (пусто = любой).
    pub provider_hint: Option<String>,
}

impl Default for MusicSection {
    fn default() -> Self {
        Self {
            enabled: false,
            default_player: None,
            players: BTreeMap::new(),
            service: "music_assistant.play_media".into(),
            provider_hint: None,
        }
    }
}

impl MusicSection {
    pub fn player_for(&self, device_id: &str) -> Option<&str> {
        self.players
            .get(device_id)
            .or(self.default_player.as_ref())
            .map(String::as_str)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ControlSection {
    pub enabled: bool,
    pub listen: String,
    /// Переменная с токеном (если не задана — генерируется и сохраняется в env_file с правами 600).
    pub token_env: String,
    /// Файл .env для сохранения сгенерированного токена (пусто = DOTVOICE_ENV_FILE или ./.env).
    pub env_file: Option<PathBuf>,
    /// Файл режима on/off: off — ассистент не отвечает.
    pub mode_file: PathBuf,
}

impl Default for ControlSection {
    fn default() -> Self {
        Self {
            enabled: false,
            listen: "0.0.0.0:7701".into(),
            token_env: "DOTVOICE_CONTROL_TOKEN".into(),
            env_file: None,
            mode_file: PathBuf::from("./data/dotvoice.mode"),
        }
    }
}

fn d_listen() -> String {
    "127.0.0.1:7700".into()
}
fn d_language() -> String {
    "ru-RU".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ChatGptSection {
    pub auth_kind: AuthKind,
    pub auth_file: Option<PathBuf>,
    pub mode: VoiceMode,
    pub voice: String,
    pub timezone: String,
    pub timezone_offset_min: i32,
    pub precheck: bool,
    pub resolve_model: bool,
    pub stun: String,
    /// Для engine = "chatgpt_dot": "<account_id>~<dot_id>" из адреса страницы
    /// Dot (часть после /dots/). Не публиковать.
    pub dot_id: Option<String>,
    /// Только для тестов с поддельным сервером.
    pub upstream: Option<String>,
}

impl ChatGptSection {
    /// Файл входа на месте и читается (сам токен не проверяется).
    pub fn check_auth_file(&self) -> Result<()> {
        let p = self.auth_file.as_ref().ok_or_else(|| {
            anyhow::anyhow!(crate::tr!(
                "не задан [chatgpt] auth_file",
                "[chatgpt] auth_file is not set"
            ))
        })?;
        crate::auth::Auth::load(self.auth_kind, p).map(|_| ())
    }
}

impl Default for ChatGptSection {
    fn default() -> Self {
        let s = SessionOptions::default();
        Self {
            auth_kind: AuthKind::Web,
            auth_file: None,
            mode: s.mode,
            voice: s.voice,
            timezone: s.timezone,
            timezone_offset_min: s.timezone_offset_min,
            precheck: false,
            resolve_model: false,
            stun: "stun:stun.l.google.com:19302".into(),
            dot_id: None,
            upstream: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RealtimeSection {
    pub url: String,
    pub model: String,
    pub voice: String,
    /// Запасной промпт: используется, только если общий
    /// [pipeline.llm] system_prompt пуст.
    pub instructions: String,
    pub api_key_env: String,
    /// "semantic_vad" | "server_vad".
    pub vad: String,
    /// Дать модели инструмент home_assistant (нужна секция [home_assistant]).
    pub home_assistant_tool: bool,
    /// Свой инструмент web_search из [web_search]: встроенного поиска у
    /// Realtime API нет.
    pub web_search: bool,
}

impl Default for RealtimeSection {
    fn default() -> Self {
        Self {
            url: "wss://api.openai.com/v1/realtime".into(),
            model: "gpt-realtime-2.1".into(),
            voice: "marin".into(),
            instructions: "You are a voice assistant in a smart speaker. Answer briefly and \
                           conversationally."
                .into(),
            api_key_env: "OPENAI_API_KEY".into(),
            vad: "semantic_vad".into(),
            home_assistant_tool: true,
            web_search: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SttProvider {
    /// POST {base}/audio/transcriptions, multipart. Подходит и для любых
    /// OpenAI-совместимых серверов (локальный whisper, Groq и т.п.).
    Openai,
    /// POST {base}/v1/speech-to-text, multipart, заголовок xi-api-key.
    Elevenlabs,
    /// POST {base}/audio/transcriptions, JSON с base64.
    Openrouter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TtsProvider {
    /// POST {base}/audio/speech, response_format=pcm (24 kHz s16le).
    Openai,
    /// POST {base}/v1/text-to-speech/{voice}/stream?output_format=pcm_{rate}.
    Elevenlabs,
    /// POST {base}/audio/speech, response_format=pcm (или wav, см. `format`).
    Openrouter,
    /// Piper HTTP (piper1-gpl): POST {base}/synthesize {text, voice} -> WAV.
    Piper,
    /// Локальная программа: текст в stdin, сырой PCM s16le в stdout
    /// (например `piper --model ru.onnx --output-raw`).
    Command,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SttSection {
    pub provider: SttProvider,
    pub base_url: Option<String>,
    pub model: String,
    pub api_key_env: String,
    /// Подсказка распознавателю (термины, имена). Не задана или пустая —
    /// без подсказки (по умолчанию: она оплачивается при каждой фразе).
    /// Только OpenAI и OpenRouter.
    pub prompt: Option<String>,
}

impl Default for SttSection {
    fn default() -> Self {
        Self {
            provider: SttProvider::Openai,
            base_url: None,
            model: "gpt-4o-mini-transcribe".into(),
            api_key_env: "OPENAI_API_KEY".into(),
            prompt: None,
        }
    }
}

impl SttSection {
    pub fn base(&self) -> String {
        self.base_url.clone().unwrap_or_else(|| {
            match self.provider {
                SttProvider::Openai => "https://api.openai.com/v1",
                SttProvider::Elevenlabs => "https://api.elevenlabs.io",
                SttProvider::Openrouter => "https://openrouter.ai/api/v1",
            }
            .into()
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LlmProvider {
    /// Любой OpenAI-совместимый /chat/completions: OpenAI, OpenRouter,
    /// Ollama, LM Studio, vLLM.
    #[default]
    Openai,
    /// Anthropic Messages API (Claude), POST {base}/messages.
    Anthropic,
}

/// Промпт по умолчанию: общий для pipeline и realtime-движков. Язык ответа
/// он не называет: его добавляет правило из `language` (lang::answer_in).
pub const DEFAULT_SYSTEM_PROMPT: &str = "You are a voice assistant in a smart speaker. People hear you, they don't read you.

How to answer:
- Briefly: usually one or two sentences. More only when asked.
- Conversationally, with no lists, markup, links or emoji.
- Write numbers, times, dates, units and abbreviations the way they are spoken: \"twenty-three degrees\", \"at seven thirty\", \"a hundred kilometers an hour\".
- After a command (music, timer, volume, lights), confirm it briefly; don't retell what you did.
- For a fresh fact (weather, news, rates, schedules, a match score), search; don't make it up. If you don't know and didn't find it, say so.
- If the question is unclear, briefly ask again.

Character: friendly and calm, with light humor, no fawning and no needless apologies.";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LlmSection {
    pub provider: LlmProvider,
    /// Пусто = по провайдеру: https://api.openai.com/v1 или
    /// https://api.anthropic.com/v1. Для OpenRouter https://openrouter.ai/api/v1.
    pub base_url: Option<String>,
    /// Пусто = по провайдеру: gpt-5-mini или claude-haiku-5-5.
    pub model: Option<String>,
    /// Пусто = по провайдеру: OPENAI_API_KEY или ANTHROPIC_API_KEY.
    pub api_key_env: Option<String>,
    /// Anthropic не принимает temperature у новых моделей: не задавать.
    pub temperature: Option<f32>,
    /// Anthropic: сюда входит и размышление модели, ставьте с запасом (2000).
    pub max_tokens: Option<u32>,
    /// Anthropic: output_config.effort (low | medium | high). Пусто = low.
    pub effort: Option<String>,
    pub system_prompt: String,
    /// Сколько последних реплик держать в контексте звонка.
    pub history_messages: usize,
    pub home_assistant_tool: bool,
    /// Поиск в интернете. Anthropic — серверный инструмент web_search;
    /// OpenRouter — openrouter:web_search; остальные — свой инструмент
    /// из [web_search].
    pub web_search: bool,
    /// Anthropic: не больше стольких поисков за один ответ.
    pub search_max_uses: u32,
    /// OpenRouter: движок поиска auto | native | exa | parallel | perplexity.
    pub search_engine: String,
    /// OpenRouter: результатов на поиск.
    pub search_max_results: u32,
    /// Сказать модели, что текст пользователя — из распознавания речи и в нём
    /// бывают ошибки (похожие по звучанию слова, имена).
    pub asr_note: bool,
}

impl Default for LlmSection {
    fn default() -> Self {
        Self {
            provider: LlmProvider::Openai,
            base_url: None,
            model: None,
            api_key_env: None,
            temperature: None,
            max_tokens: Some(400),
            effort: None,
            system_prompt: DEFAULT_SYSTEM_PROMPT.into(),
            history_messages: 20,
            home_assistant_tool: true,
            web_search: true,
            search_max_uses: 3,
            search_engine: "auto".into(),
            search_max_results: 3,
            asr_note: true,
        }
    }
}

impl LlmSection {
    pub fn base(&self) -> String {
        self.base_url.clone().unwrap_or_else(|| {
            match self.provider {
                LlmProvider::Openai => "https://api.openai.com/v1",
                LlmProvider::Anthropic => "https://api.anthropic.com/v1",
            }
            .into()
        })
    }
    pub fn model(&self) -> String {
        self.model.clone().unwrap_or_else(|| {
            match self.provider {
                LlmProvider::Openai => "gpt-5-mini",
                LlmProvider::Anthropic => "claude-haiku-5-5",
            }
            .into()
        })
    }
    pub fn key_env(&self) -> String {
        self.api_key_env.clone().unwrap_or_else(|| {
            match self.provider {
                LlmProvider::Openai => "OPENAI_API_KEY",
                LlmProvider::Anthropic => "ANTHROPIC_API_KEY",
            }
            .into()
        })
    }
    /// Поиск делает сам сервер модели (свой инструмент не нужен).
    pub fn native_search(&self) -> bool {
        self.provider == LlmProvider::Anthropic || self.base().contains("openrouter.ai")
    }
}

/// Свой инструмент web_search для моделей без встроенного поиска
/// (OpenAI Realtime, конвейер на OpenAI/локальной модели).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SearchProvider {
    /// OpenAI Responses API с инструментом web_search: тот же OPENAI_API_KEY.
    #[default]
    Openai,
    /// Exa /answer: готовый короткий ответ.
    Exa,
    /// Brave Search API: заголовки и фрагменты страниц.
    Brave,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WebSearchSection {
    pub enabled: bool,
    pub provider: SearchProvider,
    /// Пусто = по провайдеру.
    pub base_url: Option<String>,
    /// Пусто = OPENAI_API_KEY / EXA_API_KEY / BRAVE_API_KEY.
    pub api_key_env: Option<String>,
    /// openai: модель Responses API.
    pub model: String,
    /// brave: сколько результатов отдать модели.
    pub max_results: u32,
}

impl Default for WebSearchSection {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: SearchProvider::Openai,
            base_url: None,
            api_key_env: None,
            model: "gpt-5-mini".into(),
            max_results: 3,
        }
    }
}

impl WebSearchSection {
    pub fn base(&self) -> String {
        self.base_url.clone().unwrap_or_else(|| {
            match self.provider {
                SearchProvider::Openai => "https://api.openai.com/v1",
                SearchProvider::Exa => "https://api.exa.ai",
                SearchProvider::Brave => "https://api.search.brave.com/res/v1",
            }
            .into()
        })
    }
    pub fn key_env(&self) -> String {
        self.api_key_env.clone().unwrap_or_else(|| {
            match self.provider {
                SearchProvider::Openai => "OPENAI_API_KEY",
                SearchProvider::Exa => "EXA_API_KEY",
                SearchProvider::Brave => "BRAVE_API_KEY",
            }
            .into()
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TtsSection {
    pub provider: TtsProvider,
    pub base_url: Option<String>,
    pub model: String,
    pub voice: String,
    pub api_key_env: String,
    /// Частота PCM от провайдера, если формат её не сообщает.
    /// OpenAI pcm = 24000; ElevenLabs — что запросили.
    pub sample_rate: u32,
    pub speed: Option<f32>,
    /// OpenAI gpt-4o-mini-tts, OpenRouter: как говорить («спокойно, дружелюбно»).
    pub instructions: Option<String>,
    /// openai и openrouter: "pcm" (по умолчанию, частота = sample_rate) или
    /// "wav" (частота из заголовка). OpenRouter: wav только у Gemini TTS;
    /// Kokoro-FastAPI: wav.
    pub format: Option<String>,
    /// Голос по языку для language = "auto": { ru = "...", en = "..." }.
    /// Для piper — имя модели, для command — подставляется вместо {voice}.
    pub voices: std::collections::BTreeMap<String, String>,
    /// provider = "command": программа и аргументы; {voice} заменяется.
    pub command: Vec<String>,
    /// Теги интонации [laughs], [whispers]... в тексте для TTS. Пусто = сами:
    /// да для ElevenLabs eleven_v3 / eleven_v4*, нет для остальных (у них
    /// теги вырезаются до синтеза, иначе их прочтут вслух).
    pub audio_tags: Option<bool>,
    /// Пресет эмоций: "medium" (по умолчанию: эмоции везде, где уместно,
    /// естественной силы; stability 0.5) или "low" (ровнее, stability 0.65).
    /// Это подсказка модели и настройка голоса, не запрет.
    pub expressiveness: String,
    /// Разрешённые теги (без скобок). Пусто = любые. Если задано, остальные
    /// вырезаются до синтеза.
    pub allowed_tags: Vec<String>,
    /// Не больше стольких тегов на ответ, лишние вырезаются. Пусто = без лимита.
    pub max_tags_per_reply: Option<usize>,
    /// ElevenLabs voice_settings: 0..1. Пусто = по пресету (medium: 0.5,
    /// как Natural у v3; low: 0.65); выше = ровнее, ниже = выразительнее.
    pub stability: Option<f32>,
    pub similarity: Option<f32>,
    /// ElevenLabs style (у v4 по документации нет, только старые модели).
    pub style: Option<f32>,
}

impl Default for TtsSection {
    fn default() -> Self {
        Self {
            provider: TtsProvider::Openai,
            base_url: None,
            model: "gpt-4o-mini-tts".into(),
            voice: "marin".into(),
            api_key_env: "OPENAI_API_KEY".into(),
            sample_rate: 24_000,
            speed: None,
            instructions: None,
            format: None,
            voices: Default::default(),
            command: vec![],
            audio_tags: None,
            expressiveness: "medium".into(),
            allowed_tags: vec![],
            max_tags_per_reply: None,
            stability: None,
            similarity: None,
            style: None,
        }
    }
}

impl TtsSection {
    /// Понимает ли синтез теги интонации в квадратных скобках.
    pub fn tags_on(&self) -> bool {
        self.audio_tags.unwrap_or(
            self.provider == TtsProvider::Elevenlabs
                && (self.model.starts_with("eleven_v3") || self.model.starts_with("eleven_v4")),
        )
    }

    /// Примеры тегов для подсказки модели: allowed_tags или по пресету.
    pub fn tag_examples(&self) -> Vec<String> {
        if !self.allowed_tags.is_empty() {
            return self.allowed_tags.clone();
        }
        let mut t = vec![
            "warmly",
            "curious",
            "chuckles",
            "sighs",
            "thoughtful",
            "softly",
        ];
        if self.expressiveness != "low" {
            t.extend([
                "happy",
                "excited",
                "surprised",
                "laughs",
                "whispers",
                "sad",
                "sympathetic",
            ]);
        }
        t.into_iter().map(String::from).collect()
    }

    /// stability по пресету, если не задана явно (только с тегами).
    pub fn stability_or_preset(&self) -> Option<f32> {
        self.stability.or_else(|| {
            self.tags_on().then_some(if self.expressiveness == "low" {
                0.65
            } else {
                0.5
            })
        })
    }

    pub fn base(&self) -> String {
        self.base_url.clone().unwrap_or_else(|| {
            match self.provider {
                TtsProvider::Openai => "https://api.openai.com/v1",
                TtsProvider::Elevenlabs => "https://api.elevenlabs.io",
                TtsProvider::Openrouter => "https://openrouter.ai/api/v1",
                TtsProvider::Piper => "http://127.0.0.1:5000",
                TtsProvider::Command => "",
            }
            .into()
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PipelineSection {
    /// Порог RMS (0..1) начала речи. Echo после AEC: 0.02 — разумный старт.
    pub vad_rms: f32,
    /// Сколько тишины после речи считать концом фразы.
    pub silence_ms: u32,
    /// Минимальная длина речи, короче — шум.
    pub min_speech_ms: u32,
    pub max_utterance_s: u32,
    /// Перебивать ответ голосом (нужен AEC на Echo, иначе ассистент
    /// перебьёт сам себя).
    pub barge_in: bool,
    pub stt: SttSection,
    pub llm: LlmSection,
    pub tts: TtsSection,
}

impl Default for PipelineSection {
    fn default() -> Self {
        Self {
            vad_rms: 0.02,
            silence_ms: 700,
            min_speech_ms: 250,
            max_utterance_s: 20,
            barge_in: false,
            stt: SttSection::default(),
            llm: LlmSection::default(),
            tts: TtsSection::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct HaSection {
    pub enabled: bool,
    /// http://homeassistant.local:8123
    pub url: String,
    pub token_env: String,
    /// Агент разговора HA (conversation.home_assistant и т.п.). Пусто = по умолчанию.
    pub agent_id: Option<String>,
    /// Язык фраз для HA. Пусто = общий language (для auto — первый из languages).
    pub language: Option<String>,
}

impl Default for HaSection {
    fn default() -> Self {
        Self {
            enabled: false,
            url: "http://homeassistant.local:8123".into(),
            token_env: "HA_TOKEN".into(),
            agent_id: None,
            language: None,
        }
    }
}

/// Режим «только колонка»: dotvoice сам изображает контроллер EchoMuse на
/// 127.0.0.1 и прошивка Echo подключается к нему. См. docs/ON-DEVICE.md.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct EdgeSection {
    pub listen: String,
    /// owwModel для Echo: модель уже должна лежать на Echo (её ставит
    /// полный контроллер при подготовке).
    pub wake_model: String,
    pub wake_threshold: Option<f64>,
    /// Сколько клипов звука вокруг срабатываний и почти-срабатываний хранить в
    /// wake-audio/ (нужна прошивка dot2 с wake_clip). 0 — не записывать.
    pub wake_clips: usize,
    /// Ключи config, которые пушатся Echo как есть (AEC, громкость и т.п.).
    /// Скопируй из полного контроллера, чтобы Echo звучала так же.
    pub device_config: toml::Table,
    /// Повесить трубку после стольких секунд без речи.
    pub idle_s: u32,
    pub max_call_s: u32,
    /// То же для звонка в ChatGPT Dot, от соединения: это долгий разговор по
    /// подписке, а не платный API. Тишину по-прежнему закрывает follow_up.
    pub max_dot_call_s: u32,
    pub lead_periods: usize,
    pub jitter_ms: u32,
    /// Ставить часы Echo по NTP (emOS грузится с 2010-м годом, а часы ставил
    /// полный контроллер). Пусто = не трогать.
    pub ntp_servers: Vec<String>,
}

impl Default for EdgeSection {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:8767".into(),
            wake_model: "hey_jarvis_v0.1".into(),
            wake_threshold: None,
            wake_clips: 0,
            device_config: toml::Table::new(),
            idle_s: 25,
            max_call_s: 900,
            max_dot_call_s: 7200,
            lead_periods: 4,
            jitter_ms: 80,
            ntp_servers: vec![
                "time.cloudflare.com:123".into(),
                "pool.ntp.org:123".into(),
                "time.google.com:123".into(),
            ],
        }
    }
}

/// Станция радио или подкаст (url — поток или RSS).
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Station {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// Радио, подкасты и звуки для сна. Играет сама колонка. См. docs/MEDIA.md.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MediaSection {
    pub enabled: bool,
    pub radio: Vec<Station>,
    pub podcasts: Vec<Station>,
    /// Таймер выключения звуков для сна по умолчанию, минуты.
    pub sleep_minutes: u32,
    /// Громкость звуков для сна относительно полной шкалы, 0..1.
    pub sound_gain: f32,
    /// Плавное затухание в конце таймера сна, секунды.
    pub fade_s: u32,
    /// Предел размера ответа RSS, байты.
    pub max_feed_bytes: usize,
    /// Встроенный список станций (Радио Рекорд и другие, docs/MEDIA.md),
    /// пока список не изменён на странице.
    pub builtin_radio: bool,
    /// Станции нет в списке — искать в открытом каталоге radio-browser.info.
    pub radio_catalog: bool,
    /// Серверы каталога, по очереди.
    pub radio_catalog_servers: Vec<String>,
}

impl Default for MediaSection {
    fn default() -> Self {
        Self {
            enabled: true,
            radio: vec![],
            podcasts: vec![],
            sleep_minutes: 60,
            sound_gain: 0.25,
            fade_s: 30,
            max_feed_bytes: 4 << 20,
            builtin_radio: true,
            radio_catalog: true,
            radio_catalog_servers: [
                "https://de1.api.radio-browser.info",
                "https://de2.api.radio-browser.info",
                "https://nl1.api.radio-browser.info",
                "https://at1.api.radio-browser.info",
            ]
            .map(String::from)
            .to_vec(),
        }
    }
}

/// AirPlay 1 (classic): shairport-sync пишет PCM в fifo, dotvoice играет
/// его на колонке. См. docs/MEDIA.md.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AirplaySection {
    pub enabled: bool,
    /// fifo, куда shairport-sync пишет s16le 44.1 кГц стерео (`-o pipe -- путь`).
    pub pipe: String,
    /// Запускать shairport-sync самому: путь к бинарнику. Пусто = он
    /// запущен отдельно и пишет в `pipe`.
    pub command: Option<String>,
    /// Имя в списке AirPlay на телефоне.
    pub name: String,
    /// TCP-порт RTSP (UDP берёт 6001..6011).
    pub port: u16,
    /// Тишина дольше стольких секунд = AirPlay закончился.
    pub idle_s: u32,
}

impl Default for AirplaySection {
    fn default() -> Self {
        Self {
            enabled: false,
            pipe: "/data/local/tmp/dotvoice-airplay".into(),
            command: None,
            name: "Echo".into(),
            port: 5000,
            idle_s: 3,
        }
    }
}

/// Приёмник Spotify Connect (Soloist или librespot), пишущий PCM в fifo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpotifyBackend {
    /// Официальный Spotify Soloist (arm32) + libpulse FIFO shim.
    #[default]
    Soloist,
    /// librespot с backend `pipe` (для старых аккаунтов без DRM-ограничения #1649).
    Librespot,
}

impl SpotifyBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            SpotifyBackend::Soloist => "soloist",
            SpotifyBackend::Librespot => "librespot",
        }
    }
}

/// Spotify на колонке: приёмник пишет s16le 44.1 кГц стерео в fifo, dotvoice
/// играет его на колонке и управляет воспроизведением через Spotify Web API.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SpotifySection {
    pub enabled: bool,
    /// Какой приёмник запускает `command`: soloist (по умолчанию) или librespot.
    pub backend: SpotifyBackend,
    /// fifo, куда приёмник пишет s16le 44.1 кГц стерео.
    pub pipe: String,
    /// Путь к бинарнику/обёртке приёмника (например `/data/local/bin/soloist-run`).
    /// Пусто = приёмник запущен отдельно и пишет в `pipe`.
    pub command: Option<String>,
    /// Необязательный явный список аргументов для `command` (перекрывает шаблон backend).
    pub args: Option<Vec<String>>,
    /// Имя колонки в Spotify Connect (используется и для поиска в Web API devices).
    pub name: String,
    /// Папка учётных данных / API-ключа приёмника.
    pub data_dir: String,
    /// Папка аудиокэша (Soloist).
    pub cache_dir: String,
    /// Предел кэша, МБ (Soloist `-z`).
    pub cache_size_mb: u32,
    /// Адрес локального WebSocket управления Soloist (`-w`).
    pub ws_addr: String,
    /// Фиксированный TCP-порт ZeroConf (для librespot; у Soloist порт динамический
    /// и открывается в iptables автоматически по логу запуска).
    pub zeroconf_port: u16,
    /// Тишина дольше стольких секунд = поток Spotify закончился.
    pub idle_s: u32,
    /// Имена переменных окружения для Spotify Web API (хранятся в dotvoice.env, 600).
    pub client_id_env: String,
    pub client_secret_env: String,
    pub refresh_token_env: String,
    /// Базовые адреса OAuth и Web API (можно переопределить в тестах).
    pub accounts_url: String,
    pub api_base: String,
}

impl Default for SpotifySection {
    fn default() -> Self {
        Self {
            enabled: false,
            backend: SpotifyBackend::Soloist,
            pipe: "/data/local/tmp/dotvoice-spotify".into(),
            command: None,
            args: None,
            name: "Echo".into(),
            data_dir: "/data/local/share/soloist".into(),
            cache_dir: "/data/local/tmp/soloist-cache".into(),
            cache_size_mb: 100,
            ws_addr: "127.0.0.1:8780".into(),
            zeroconf_port: 57621,
            idle_s: 3,
            client_id_env: "SPOTIFY_CLIENT_ID".into(),
            client_secret_env: "SPOTIFY_CLIENT_SECRET".into(),
            refresh_token_env: "SPOTIFY_REFRESH_TOKEN".into(),
            accounts_url: "https://accounts.spotify.com".into(),
            api_base: "https://api.spotify.com/v1".into(),
        }
    }
}

/// Ночной режим: тише, «не беспокоить», будильник громче.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NightSection {
    pub enabled: bool,
    /// ЧЧ:ММ местного времени.
    pub start: String,
    pub end: String,
    /// Громкость 0..10 в начале ночи.
    pub volume: Option<u8>,
    /// Громкость 0..10 утром (конец ночи). Пусто = не трогать.
    pub day_volume: Option<u8>,
    /// Ночью не реагировать на слово пробуждения (кнопка работает).
    pub ignore_wake: bool,
    /// При ignore_wake слово всё-таки проходит, если позвать столько раз подряд
    /// за 30 с: случайный звук срабатывает раз, а хозяин зовёт снова. 0 = никогда.
    pub wake_insist: u8,
    /// Ночью не слать оповещения на телефон (кроме «где мой телефон»).
    pub quiet_notify: bool,
    /// Ночью продолжение разговора, секунды (обычно короче дневного).
    pub follow_up_s: Option<u32>,
    /// Громкость будильника 0..10 в любое время. Пусто = текущая.
    pub alarm_volume: Option<u8>,
}

impl Default for NightSection {
    fn default() -> Self {
        Self {
            enabled: false,
            start: "23:00".into(),
            end: "07:00".into(),
            volume: Some(2),
            day_volume: None,
            ignore_wake: false,
            wake_insist: 3,
            quiet_notify: true,
            follow_up_s: Some(0),
            alarm_volume: Some(7),
        }
    }
}

/// Журнал разговоров (journal.jsonl и звук фраз в state_dir).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct JournalSection {
    pub enabled: bool,
    /// Сколько последних ходов хранить.
    pub max_entries: usize,
    /// Сколько последних фраз хранить звуком (WAV 16 кГц, ~32 КБ/с). 0 = не хранить.
    pub keep_audio: usize,
    /// Записывать слова (распознанное и ответ). false = только тайминги и путь.
    pub text: bool,
}

impl Default for JournalSection {
    fn default() -> Self {
        Self {
            enabled: true,
            max_entries: 300,
            keep_audio: 30,
            text: true,
        }
    }
}

/// Кольцо LED как индикатор (только led_anim протокола EchoMuse).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LedSection {
    pub enabled: bool,
    /// Пропущенный таймер/будильник: янтарное медленное мигание до кнопки.
    pub missed: bool,
    /// Идущий таймер: короткая тусклая вспышка раз в минуту.
    pub timer_running: bool,
    /// Начало ночного режима: фиолетовая вспышка 3 с.
    pub night: bool,
    /// Ошибка движка: красная вспышка 2 с.
    pub errors: bool,
}

impl Default for LedSection {
    fn default() -> Self {
        Self {
            enabled: true,
            missed: true,
            timer_running: false,
            night: true,
            errors: true,
        }
    }
}

/// Погода Open-Meteo (без ключа и регистрации). Координаты здесь — запасное
/// место колонки, если его не выбрали на странице (см. `location.rs`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WeatherSection {
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub url: String,
    /// Поиск города для места колонки (Open-Meteo Geocoding).
    pub geocode_url: String,
}

impl Default for WeatherSection {
    fn default() -> Self {
        Self {
            latitude: None,
            longitude: None,
            url: "https://api.open-meteo.com/v1/forecast".into(),
            geocode_url: "https://geocoding-api.open-meteo.com/v1/search".into(),
        }
    }
}

impl WeatherSection {
    pub fn enabled(&self) -> bool {
        self.latitude.is_some() && self.longitude.is_some()
    }
}

/// Подключение к внешним MCP-серверам по Streamable HTTP (включая MegaMCP).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct McpSection {
    pub enabled: bool,
    /// Таймаут HTTP-запроса к MCP-серверу, секунды.
    pub timeout_s: u64,
    /// Максимум символов результата инструмента для голосовой модели.
    pub max_result_chars: usize,
    pub servers: Vec<McpServerConfig>,
}

impl Default for McpSection {
    fn default() -> Self {
        Self {
            enabled: false,
            timeout_s: 25,
            max_result_chars: 1800,
            servers: vec![],
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpMode {
    /// Авто: распознаёт MegaMCP (list_capabilities + execute) и разворачивает
    /// живые capabilities в плоские инструменты; для обычных MCP отдаёт tools/list.
    #[default]
    Auto,
    /// Всегда отдавать сырые инструменты из tools/list.
    Raw,
    /// Всегда разворачивать через MegaMCP list_capabilities -> execute.
    Megamcp,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServerConfig {
    /// Короткое имя сервера (латиница, цифры, _ и -).
    pub name: String,
    /// Адрес Streamable HTTP endpoint (например, https://mcp.rabbitmade.com/mcp).
    pub url: String,
    /// Имя переменной окружения с Bearer-токеном (например, MEGAMCP_TOKEN).
    #[serde(default)]
    pub token_env: Option<String>,
    #[serde(default)]
    pub mode: McpMode,
    /// Белый список capability (MegaMCP) или имён инструментов (raw). Пусто = по умолчанию.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Префикс имён инструментов; по умолчанию `<name>_`.
    #[serde(default)]
    pub prefix: Option<String>,
}

/// Сценарий: фраза -> действия по порядку: громкость, фраза, погода,
/// календарь, команды HA, затем радио/подкаст/звук.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Scene {
    pub name: String,
    pub phrases: Vec<String>,
    pub volume: Option<u8>,
    pub say: Option<String>,
    pub weather: bool,
    /// Сущность календаря HA (calendar.home). Нужен [home_assistant].
    pub calendar: Option<String>,
    /// Команды Home Assistant одной фразой каждая. Нужен [home_assistant].
    pub ha: Vec<String>,
    pub radio: Option<String>,
    pub podcast: Option<String>,
    pub sound: Option<String>,
    pub sound_minutes: Option<u32>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| {
            crate::tr!("чтение конфига {}", "reading the config {}", path.display())
        })?;
        // Плюс изменения со страницы из state_dir/settings.json.
        crate::settings::load_with_overlay(&text)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let c: Config =
            toml::from_str(text).context(crate::trs!("разбор конфига", "parsing the config"))?;
        c.validate()?;
        Ok(c)
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(v) = &self.grok_bot.client_version
            && !crate::grok::rpc::valid_version(v)
        {
            bail!(crate::tr!(
                "[grok_bot] client_version должна быть вида 1.2.3",
                "[grok_bot] client_version must look like 1.2.3"
            ));
        }
        if let Some(u) = &self.grok_bot.upstream
            && !crate::grok::is_local_test(u)
        {
            bail!("[grok_bot] upstream: http://127.0.0.1:PORT");
        }
        if self.grok_bot.speed.is_some_and(|s| !(0.7..=1.5).contains(&s)) {
            bail!(crate::tr!(
                "[grok_bot] speed от 0.7 до 1.5",
                "[grok_bot] speed from 0.7 to 1.5"
            ));
        }
        match self.engine {
            EngineKind::GrokBot
                if self.grok_bot.auth_file.is_none()
                    || self.grok_bot.agent_id.as_deref().is_none_or(|a| a.trim().is_empty()) =>
            {
                bail!(crate::tr!(
                    "[grok_bot] auth_file и agent_id обязательны для engine = grok_bot",
                    "[grok_bot] auth_file and agent_id are required for engine = grok_bot"
                ));
            }
            EngineKind::Chatgpt | EngineKind::ChatgptDot => {
                if self.chatgpt.auth_file.is_none() {
                    bail!(crate::tr!(
                        "[chatgpt] auth_file обязателен для engine = chatgpt/chatgpt_dot",
                        "[chatgpt] auth_file is required for engine = chatgpt/chatgpt_dot"
                    ));
                }
                if self.engine == EngineKind::ChatgptDot {
                    let id = self.chatgpt.dot_id.as_deref().unwrap_or("");
                    let ok = id.split_once('~').is_some_and(|(a, d)| {
                        !a.is_empty()
                            && !d.is_empty()
                            && id
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || "-_~".contains(c))
                    });
                    if !ok {
                        bail!(crate::tr!(
                            "[chatgpt] dot_id должен быть вида <account_id>~<dot_id>",
                            "[chatgpt] dot_id must look like <account_id>~<dot_id>"
                        ));
                    }
                }
            }
            EngineKind::Pipeline
                if (self.pipeline.vad_rms <= 0.0 || self.pipeline.vad_rms >= 1.0) =>
            {
                bail!(crate::tr!(
                    "[pipeline] vad_rms должен быть между 0 и 1",
                    "[pipeline] vad_rms must be between 0 and 1"
                ));
            }
            _ => {}
        }
        if self.language != "auto" && self.language.trim().is_empty() {
            bail!(crate::tr!(
                "language: BCP-47 (ru-RU) или auto",
                "language: BCP-47 (en-US) or auto"
            ));
        }
        if self.assistant.languages.is_empty() {
            bail!(crate::tr!(
                "[assistant] languages не может быть пустым",
                "[assistant] languages cannot be empty"
            ));
        }
        if let Some(tz) = &self.assistant.timezone {
            jiff::tz::TimeZone::get(tz).map_err(|e| anyhow!("[assistant] timezone {tz}: {e}"))?;
        }
        if self.pipeline.tts.provider == TtsProvider::Command
            && self.pipeline.tts.command.is_empty()
        {
            bail!(crate::tr!(
                "[pipeline.tts] provider = command требует command = [\"программа\", ...]",
                "[pipeline.tts] provider = command needs command = [\"program\", ...]"
            ));
        }
        if self.budget.enabled && (self.budget.daily_usd < 0.0 || self.budget.monthly_usd < 0.0) {
            bail!(crate::tr!(
                "[budget] лимиты не могут быть отрицательными",
                "[budget] limits cannot be negative"
            ));
        }
        self.validate_features()?;
        if self.music.enabled {
            if !self.home_assistant.enabled {
                bail!(crate::tr!(
                    "[music] работает через Home Assistant: включите [home_assistant]",
                    "[music] works through Home Assistant: turn on [home_assistant]"
                ));
            }
            if self.music.player_for("").is_none() && self.music.players.is_empty() {
                bail!(crate::tr!(
                    "[music] задайте default_player или players",
                    "[music] set default_player or players"
                ));
            }
            if !self.music.service.contains('.') {
                bail!(crate::tr!(
                    "[music] service должен быть вида domain.service",
                    "[music] service must look like domain.service"
                ));
            }
        }
        Ok(())
    }

    fn validate_features(&self) -> Result<()> {
        if self.airplay.enabled {
            if !self.media.enabled {
                bail!(crate::tr!(
                    "[airplay] нужен [media] enabled = true",
                    "[airplay] needs [media] enabled = true"
                ));
            }
            if self.airplay.pipe.trim().is_empty() {
                bail!(crate::tr!(
                    "[airplay] pipe пустой",
                    "[airplay] pipe is empty"
                ));
            }
            if self.airplay.name.trim().is_empty() {
                bail!(crate::tr!(
                    "[airplay] name пустой",
                    "[airplay] name is empty"
                ));
            }
            if !(1..=60).contains(&self.airplay.idle_s) {
                bail!(crate::tr!(
                    "[airplay] idle_s от 1 до 60",
                    "[airplay] idle_s from 1 to 60"
                ));
            }
        }
        if self.spotify.enabled {
            if !self.media.enabled {
                bail!(crate::tr!(
                    "[spotify] нужен [media] enabled = true",
                    "[spotify] needs [media] enabled = true"
                ));
            }
            if self.spotify.pipe.trim().is_empty() {
                bail!(crate::tr!(
                    "[spotify] pipe пустой",
                    "[spotify] pipe is empty"
                ));
            }
            if self.spotify.name.trim().is_empty() {
                bail!(crate::tr!(
                    "[spotify] name пустой",
                    "[spotify] name is empty"
                ));
            }
            if !(1..=60).contains(&self.spotify.idle_s) {
                bail!(crate::tr!(
                    "[spotify] idle_s от 1 до 60",
                    "[spotify] idle_s from 1 to 60"
                ));
            }
        }
        for k in self.assistant.follow_up.keys() {
            if EngineKind::parse(k).is_none() {
                bail!(crate::tr!(
                    "[assistant] follow_up: неизвестный движок {k}",
                    "[assistant] follow_up: unknown engine {k}"
                ));
            }
        }
        if let Some(t) = &self.gemini_live.thinking_level
            && !matches!(t.as_str(), "low" | "medium" | "high")
        {
            bail!("[gemini_live] thinking_level: low | medium | high");
        }
        for s in self.media.radio.iter().chain(&self.media.podcasts) {
            if !(s.url.starts_with("http://") || s.url.starts_with("https://")) {
                bail!(crate::tr!(
                    "[media] {}: url должен начинаться с http:// или https://",
                    "[media] {}: url must start with http:// or https://",
                    s.name
                ));
            }
            if s.name.trim().is_empty() {
                bail!(crate::tr!(
                    "[media] у станции/подкаста пустое name",
                    "[media] a station or podcast has an empty name"
                ));
            }
        }
        if !(0.0..=1.0).contains(&self.media.sound_gain) {
            bail!("[media] sound_gain: 0..1");
        }
        if self.mcp.enabled {
            if !(1..=120).contains(&self.mcp.timeout_s) {
                bail!(crate::tr!(
                    "[mcp] timeout_s: от 1 до 120",
                    "[mcp] timeout_s: from 1 to 120"
                ));
            }
            if !(200..=32_000).contains(&self.mcp.max_result_chars) {
                bail!(crate::tr!(
                    "[mcp] max_result_chars: от 200 до 32000",
                    "[mcp] max_result_chars: from 200 to 32000"
                ));
            }
            let mut names = std::collections::HashSet::new();
            for s in &self.mcp.servers {
                let n = s.name.trim();
                if n.is_empty()
                    || n.len() > 32
                    || !n.chars().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'
                    })
                {
                    bail!(crate::tr!(
                        "[mcp] имя сервера «{}»: 1..32 знаков (a-z, 0-9, _, -)",
                        "[mcp] server name \"{}\": 1..32 characters (a-z, 0-9, _, -)",
                        s.name
                    ));
                }
                if !names.insert(n.to_string()) {
                    bail!(crate::tr!(
                        "[mcp] сервер «{n}» указан дважды",
                        "[mcp] server \"{n}\" is listed twice"
                    ));
                }
                if !(s.url.starts_with("http://") || s.url.starts_with("https://")) {
                    bail!(crate::tr!(
                        "[mcp] {n}: url должен начинаться с http:// или https://",
                        "[mcp] {n}: url must start with http:// or https://"
                    ));
                }
                if s.mode == McpMode::Raw && s.allow.is_empty() {
                    bail!(crate::tr!(
                        "[mcp] {n}: для mode = \"raw\" нужен allow, список инструментов, которые можно давать модели",
                        "[mcp] {n}: mode = \"raw\" needs allow, the list of tools the model may use"
                    ));
                }
            }
        }
        if self.night.enabled {
            for (k, v) in [("start", &self.night.start), ("end", &self.night.end)] {
                if crate::intents::clock(v).is_none() {
                    bail!(crate::tr!(
                        "[night] {k} должен быть ЧЧ:ММ",
                        "[night] {k} must be HH:MM"
                    ));
                }
            }
        }
        for v in [
            self.night.volume,
            self.night.day_volume,
            self.night.alarm_volume,
        ]
        .into_iter()
        .flatten()
        {
            if v > 10 {
                bail!(crate::tr!(
                    "[night] громкость 0..10",
                    "[night] volume 0..10"
                ));
            }
        }
        if self.weather.latitude.is_some() != self.weather.longitude.is_some() {
            bail!(crate::tr!(
                "[weather] задайте и latitude, и longitude",
                "[weather] set both latitude and longitude"
            ));
        }
        for sc in &self.scenes {
            let n = &sc.name;
            if n.trim().is_empty() || sc.phrases.is_empty() {
                bail!(crate::tr!(
                    "[[scenes]] нужны name и phrases",
                    "[[scenes]] needs name and phrases"
                ));
            }
            if (sc.calendar.is_some() || !sc.ha.is_empty()) && !self.home_assistant.enabled {
                bail!(crate::tr!(
                    "сценарий {n}: calendar/ha требуют [home_assistant]",
                    "scene {n}: calendar/ha need [home_assistant]"
                ));
            }
            if let Some(s) = &sc.sound
                && crate::media::SoundKind::parse(s).is_none()
            {
                bail!(crate::tr!(
                    "сценарий {n}: неизвестный звук {s}",
                    "scene {n}: unknown sound {s}"
                ));
            }
            if sc.volume.is_some_and(|v| v > 10) {
                bail!(crate::tr!(
                    "сценарий {n}: volume 0..10",
                    "scene {n}: volume 0..10"
                ));
            }
            if let Some(r) = &sc.radio
                && !self.media.radio_catalog
                && crate::media::find_station(&self.media.radio, r).is_none()
                && !(self.media.builtin_radio
                    && crate::media::find_station(&crate::radio::builtin(), r).is_some())
            {
                bail!(crate::tr!(
                    "сценарий {n}: нет станции {r} в [[media.radio]]",
                    "scene {n}: no station {r} in [[media.radio]]"
                ));
            }
            if let Some(r) = &sc.podcast
                && crate::media::find_station(&self.media.podcasts, r).is_none()
            {
                bail!(crate::tr!(
                    "сценарий {n}: нет подкаста {r} в [[media.podcasts]]",
                    "scene {n}: no podcast {r} in [[media.podcasts]]"
                ));
            }
        }
        Ok(())
    }

    /// Секунды продолжения разговора для движка (с учётом ночи).
    pub fn follow_up_for(&self, kind: EngineKind, night: bool) -> u32 {
        if night && let Some(n) = self.night.follow_up_s {
            return n;
        }
        self.assistant
            .follow_up
            .get(kind.as_str())
            .copied()
            .unwrap_or(self.assistant.follow_up_s)
    }

    /// Окно после ответа-вопроса: не короче обычного, 0 — если обычное 0.
    pub fn follow_up_question_for(&self, kind: EngineKind, night: bool) -> u32 {
        match self.follow_up_for(kind, night) {
            0 => 0,
            base => base.max(self.assistant.follow_up_question_s),
        }
    }

    /// Язык по умолчанию: для auto — первый из [assistant] languages.
    pub fn default_language(&self) -> String {
        if self.language == "auto" {
            self.assistant.languages[0].clone()
        } else {
            self.language.clone()
        }
    }

    pub fn session_options(&self) -> SessionOptions {
        let c = &self.chatgpt;
        let mut s = SessionOptions {
            mode: c.mode,
            voice: c.voice.clone(),
            language: self.default_language(),
            timezone: c.timezone.clone(),
            timezone_offset_min: c.timezone_offset_min,
            precheck: c.precheck,
            resolve_model: c.resolve_model,
            history_and_training_disabled: false,
            ..Default::default()
        };
        if let Some(u) = &c.upstream {
            s.upstream = u.clone();
        }
        s
    }
}

/// Прочитать секрет из переменной окружения, имя которой задано в конфиге.
/// Ключи, сохранённые со страницы после старта: перекрывают окружение процесса
/// (env процесса не трогаем: set_var небезопасен при живых потоках).
/// Пустое значение — ключ снят.
static SECRET_OVERRIDES: std::sync::LazyLock<
    std::sync::RwLock<std::collections::HashMap<String, String>>,
> = std::sync::LazyLock::new(Default::default);

/// Подменить значение секрета для всего процесса (страница «Ключи»).
pub fn set_secret_override(env_name: &str, value: &str) {
    SECRET_OVERRIDES
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .insert(env_name.to_string(), value.trim().to_string());
}

fn secret_raw(env_name: &str) -> Option<String> {
    let o = SECRET_OVERRIDES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(env_name)
        .cloned();
    o.or_else(|| std::env::var(env_name).ok())
}

pub fn secret(env_name: &str) -> Result<String> {
    let v = secret_raw(env_name).ok_or_else(|| {
        anyhow!(crate::tr!(
            "переменная окружения {env_name} не задана",
            "environment variable {env_name} is not set"
        ))
    })?;
    if v.trim().is_empty() {
        bail!(crate::tr!(
            "переменная окружения {env_name} пустая",
            "environment variable {env_name} is empty"
        ));
    }
    Ok(v.trim().to_string())
}

/// Секрет необязателен (локальные серверы без ключа).
pub fn secret_opt(env_name: &str) -> Option<String> {
    secret_raw(env_name)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_mock() {
        let c = Config::parse("engine = \"mock\"").unwrap();
        assert_eq!(c.engine, EngineKind::Mock);
        assert_eq!(c.listen, "127.0.0.1:7700");
    }

    #[test]
    fn example_parses() {
        let text = include_str!("../../deploy/dotvoice.example.toml");
        let c = Config::parse(text).unwrap();
        assert_eq!(c.engine, EngineKind::Pipeline);
        assert_eq!(c.pipeline.stt.provider, SttProvider::Openai);
    }

    #[test]
    fn dot_requires_id() {
        let t = "engine = \"chatgpt_dot\"\n[chatgpt]\nauth_file = \"/x\"\ndot_id = \"bad\"";
        assert!(Config::parse(t).is_err());
        let t = "engine = \"chatgpt_dot\"\n[chatgpt]\nauth_file = \"/x\"\ndot_id = \"acc-1~g-abc\"";
        assert!(Config::parse(t).is_ok());
    }

    #[test]
    fn unknown_key_rejected() {
        assert!(Config::parse("engine = \"mock\"\nfoo = 1").is_err());
    }
}
