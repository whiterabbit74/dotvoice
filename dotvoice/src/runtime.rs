//! Общее состояние процесса: таймеры, память, траты, оповещения, выбор
//! движка, режим on/off. Один экземпляр на dotvoice, Arc в каждом звонке.

use crate::budget::Budget;
use crate::config::{Config, EngineKind};
use crate::engine::Engine;
use crate::ha::HomeAssistant;
use crate::memory::Memory;
use crate::notify::Notifier;
use crate::state::StateDir;
use crate::timers::Timers;
use anyhow::{Context, Result};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// События для колонки вне звонка (edge).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeviceEvent {
    /// Сработал таймер или будильник. device_id пустой = все колонки.
    Ring {
        device_id: String,
        kind: String,
        label: String,
        /// Громкость звонка 0..1 (будильник громче), пусто = текущая.
        #[serde(skip_serializing_if = "Option::is_none")]
        volume: Option<f32>,
        /// Мелодия (`notice::TONES`), пусто — по умолчанию. kind = "preview" —
        /// прослушать мелодию несколько секунд со страницы.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        tone: String,
    },
    /// Громкость: level 0..1 или шаг step (+1 / -1 = ±10%).
    Volume {
        device_id: String,
        level: Option<f32>,
        step: i8,
    },
    /// Подвинуть громкость в границы (0..1), не трогая, если она уже в них.
    /// Начало ночи — `max` (только убавить), утро — `min` (только прибавить).
    VolumeLimit { min: Option<f32>, max: Option<f32> },
    /// Радио/подкаст/звук: play=false — остановить. Звук берётся из
    /// Media::take_stream(run_id).
    Media {
        device_id: String,
        play: bool,
        run_id: u64,
    },
    /// Анимация кольца (led_anim EchoMuse как есть).
    Led {
        device_id: String,
        anim: serde_json::Value,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Control {
    engine: Option<EngineKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timezone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    clock_auto_sync: Option<bool>,
    /// Место колонки со страницы (иначе [weather] из toml).
    #[serde(skip_serializing_if = "Option::is_none")]
    location: Option<crate::location::Location>,
}

const STATE_FILE: &str = "state.json";

/// Что пробуем в звонке: основная/запасная связка или движок из toml
/// (ручной выбор, маршруты, `fallback` без связок).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    Primary,
    Backup,
    Kind(EngineKind),
}

impl Slot {
    pub fn key(self) -> String {
        match self {
            Slot::Primary => "primary".into(),
            Slot::Backup => "backup".into(),
            Slot::Kind(k) => k.as_str().into(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct StoredBundles {
    /// Старый формат: только основная и запасная.
    #[serde(skip_serializing_if = "Option::is_none")]
    bundles: Option<crate::bundles::Bundles>,
    library: Option<crate::bundles::Library>,
}

/// Почему слот недоступен: с какого времени (unix) и причина.
#[derive(Debug, Clone)]
struct Down {
    since: Instant,
    at: i64,
    reason: String,
}

/// Последнее переключение на запасную.
#[derive(Debug, Clone, Serialize)]
pub struct Switch {
    pub at: i64,
    pub from: String,
    pub to: String,
    pub reason: String,
}
const ERRORS_MAX: usize = 20;

/// Ошибка движка: время (unix, с), движок, текст (до 200 символов).
#[derive(Debug, Clone, Serialize)]
pub struct ErrorEntry {
    pub at: i64,
    pub engine: String,
    pub message: String,
}

pub struct Runtime {
    pub cfg: Arc<Config>,
    pub state: StateDir,
    tz: RwLock<TimeZone>,
    tz_name: Mutex<String>,
    base_tz_name: String,
    pub clock: Arc<crate::clock::Clock>,
    pub timers: Arc<Timers>,
    pub memory: Memory,
    pub budget: Budget,
    pub notifier: Arc<Notifier>,
    pub events: broadcast::Sender<DeviceEvent>,
    pub ha: Option<HomeAssistant>,
    pub mcp: Arc<crate::mcp::McpManager>,
    pub media: Arc<crate::media::Media>,
    pub journal: Arc<crate::journal::Journal>,
    pub spotify_ctrl: crate::spotify::SpotifyControl,
    pub spotify: Option<Arc<crate::spotify::SpotifyClient>>,
    /// История музыки и избранное радио.
    pub music: Arc<crate::music_lib::MusicLib>,
    /// Ресурсы колонки и их история.
    pub sysmon: Arc<crate::sysmon::Sysmon>,
    control: Mutex<Control>,
    down: Mutex<HashMap<Slot, Down>>,
    errors: Mutex<std::collections::VecDeque<ErrorEntry>>,
    engines: Mutex<HashMap<Slot, Engine>>,
    /// Библиотека связок со страницы (None = связки из toml).
    library: Mutex<Option<crate::bundles::Library>>,
    last_switch: Mutex<Option<Switch>>,
    /// device_id Echo, что последней зарегистрировалась в edge (None — ещё
    /// не было): по нему API отличает чужой device_id.
    pub edge_device: Mutex<Option<String>>,
}

impl Runtime {
    /// Остановить всё, что играет: радио, звуки, AirPlay, Spotify (пауза),
    /// и снять таймер сна. true = что-то играло.
    pub fn stop_playback(&self, device_id: &str) -> bool {
        if self.media.now().is_some_and(|n| n.kind == "spotify")
            && let Some(sp) = self.spotify.clone()
        {
            tokio::spawn(async move {
                if let Err(e) = sp.pause().await {
                    tracing::warn!("spotify stop: {e:#}");
                }
            });
        }
        self.media.cancel_sleep();
        self.media.stop(device_id)
    }

    /// Прочитать сохранённый флаг автосинхронизации часов из state.json до старта Runtime.
    pub fn saved_clock_auto_sync(cfg: &Config) -> Option<bool> {
        let st = StateDir::new(&cfg.assistant.state_dir).ok()?;
        let c: Control = st.load(STATE_FILE);
        c.clock_auto_sync
    }

    /// С папкой состояния из конфига.
    pub fn new(cfg: Config) -> Result<Arc<Self>> {
        let st = StateDir::new(&cfg.assistant.state_dir)?;
        Self::with_state(cfg, st)
    }

    /// С папкой состояния и общим контроллером часов (режим edge).
    pub fn new_with_clock(cfg: Config, clock: Arc<crate::clock::Clock>) -> Result<Arc<Self>> {
        let st = StateDir::new(&cfg.assistant.state_dir)?;
        Self::with_state_and_clock(cfg, st, clock)
    }

    /// Состояние только в памяти (тесты, check-config).
    pub fn in_memory(cfg: Config) -> Arc<Self> {
        Self::with_state(cfg, StateDir::memory()).expect("runtime")
    }

    fn with_state(cfg: Config, state: StateDir) -> Result<Arc<Self>> {
        let clock = Arc::new(crate::clock::Clock::new(
            cfg.edge.ntp_servers.clone(),
            false,
            false,
        ));
        Self::with_state_and_clock(cfg, state, clock)
    }

    fn with_state_and_clock(
        cfg: Config,
        state: StateDir,
        clock: Arc<crate::clock::Clock>,
    ) -> Result<Arc<Self>> {
        let (base_tz, base_tz_name) = resolve_tz(cfg.assistant.timezone.as_deref())?;
        let ha = HomeAssistant::from_config(&cfg.home_assistant, &ha_language(&cfg))?;
        let spotify_ctrl = crate::spotify::SpotifyControl::default();
        let spotify =
            crate::spotify::SpotifyClient::from_config(&cfg.spotify, spotify_ctrl.clone())?;
        let music = Arc::new(crate::music_lib::MusicLib::new(state.clone()));
        if let Some(sp) = &spotify {
            sp.set_history(Arc::clone(&music));
        }
        // Подписчик один (edge). Отставший теряет события (Lagged), среди них
        // будильники: запас с избытком, отставание пишется в лог.
        let (events, _) = broadcast::channel(256);
        let control: Control = state.load(STATE_FILE);
        if let Some(on) = control.clock_auto_sync {
            clock.set_auto_sync(on);
        }
        let (tz, tz_name) = match control.timezone.as_deref() {
            Some(saved) => match resolve_tz(Some(saved)) {
                Ok(pair) => pair,
                Err(e) => {
                    tracing::warn!(
                        timezone = %saved,
                        "{}",
                        crate::tr!(
                            "state.json: неверный часовой пояс ({e:#}), беру из dotvoice.toml",
                            "state.json: invalid time zone ({e:#}), using the one from dotvoice.toml"
                        )
                    );
                    (base_tz, base_tz_name.clone())
                }
            },
            None => (base_tz, base_tz_name.clone()),
        };
        let stored: StoredBundles = state.load(crate::bundles::STATE_FILE);
        let library = stored
            .library
            .or_else(|| {
                stored
                    .bundles
                    .map(|b| {
                        crate::bundles::Library::from_bundles(
                            &b,
                            (&crate::tr!("Основная", "Main"), &crate::tr!("Запасная", "Fallback")),
                        )
                    })
            })
            .filter(|l| match l.validate(&cfg) {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(
                        "{}",
                        crate::tr!(
                            "bundles.json не подходит к dotvoice.toml ({e:#}), связки из toml",
                            "bundles.json does not fit dotvoice.toml ({e:#}), engine bundles from the toml"
                        )
                    );
                    false
                }
            });
        Ok(Arc::new(Self {
            timers: Arc::new(Timers::new(
                state.clone(),
                tz.clone(),
                cfg.assistant.missed_grace_s,
            )),
            memory: Memory::new(
                state.clone(),
                cfg.assistant.memory_max_facts,
                cfg.assistant.memory_max_chars,
            ),
            budget: Budget::new(state.clone(), cfg.budget.clone(), tz.clone()),
            notifier: Arc::new(Notifier::new(cfg.notify.clone())),
            media: Arc::new(crate::media::Media::new(
                cfg.media.clone(),
                events.clone(),
                state.clone(),
            )),
            journal: Arc::new(crate::journal::Journal::new(
                cfg.journal.clone(),
                state.path().map(|p| p.to_path_buf()),
            )),
            events,
            ha,
            mcp: Arc::new(crate::mcp::McpManager::new(cfg.mcp.clone())),
            spotify_ctrl,
            spotify,
            music,
            sysmon: Arc::new(crate::sysmon::Sysmon::new(state.clone())),
            control: Mutex::new(control),
            down: Mutex::new(HashMap::new()),
            errors: Mutex::new(std::collections::VecDeque::new()),
            engines: Mutex::new(HashMap::new()),
            library: Mutex::new(library),
            last_switch: Mutex::new(None),
            edge_device: Mutex::new(None),
            tz: RwLock::new(tz),
            tz_name: Mutex::new(tz_name),
            base_tz_name,
            clock,
            state,
            cfg: Arc::new(cfg),
        }))
    }

    /// Фоновые задачи: планировщик таймеров, ночной режим, автосинхронизация часов.
    pub fn start(self: &Arc<Self>) {
        // Громкость будильника — часть ночного режима: без него не трогаем.
        let n = &self.cfg.night;
        let alarm = n
            .enabled
            .then_some(n.alarm_volume)
            .flatten()
            .map(|v| v as f32 / 10.0);
        let timers_for_clock = Arc::clone(&self.timers);
        self.clock.set_on_step(Arc::new(move |delta_ms| {
            timers_for_clock.on_clock_step(delta_ms);
        }));
        tokio::spawn(Arc::clone(&self.clock).run());
        tokio::spawn(Arc::clone(&self.timers).run(self.events.clone(), alarm));
        tokio::spawn(Arc::clone(self).night_loop());
        tokio::spawn(Arc::clone(self).timer_led_loop());
        let sysmon = crate::sysmon::Sysmon::supported();
        if sysmon {
            tokio::spawn(Arc::clone(&self.sysmon).run());
        }
        // Штатная остановка (kill при деплое): дописать файлы из очереди,
        // сохранить историю ресурсов и отметить, что это не падение.
        #[cfg(unix)]
        {
            let sm = Arc::clone(&self.sysmon);
            tokio::spawn(async move {
                use tokio::signal::unix::{SignalKind, signal};
                let Ok(mut term) = signal(SignalKind::terminate()) else {
                    return;
                };
                term.recv().await;
                tracing::info!(
                    "{}",
                    crate::tr!(
                        "SIGTERM: сохраняю состояние и выхожу",
                        "SIGTERM: saving state and exiting"
                    )
                );
                if sysmon {
                    sm.save_on_exit();
                }
                crate::state::flush();
                std::process::exit(0);
            });
        }
        if self.mcp.enabled() {
            let mcp = Arc::clone(&self.mcp);
            tokio::spawn(async move {
                mcp.refresh_all().await;
                // Сеть и часы после загрузки Echo могут подняться не сразу
                // (TLS не проходит, пока часы 2010 г.): повторять до часа.
                for wait_s in [15u64, 60, 300, 900, 1800, 3600] {
                    if !mcp.has_failed() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(wait_s)).await;
                    mcp.refresh_all().await;
                }
            });
        }
    }

    /// [led] timer_running: пока идёт таймер — тусклая голубая вспышка раз в минуту
    /// (не ночью). Колонка покажет её, только если нет звонка и будильника.
    async fn timer_led_loop(self: Arc<Self>) {
        if !self.cfg.led.enabled || !self.cfg.led.timer_running {
            return;
        }
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        tick.tick().await;
        loop {
            tick.tick().await;
            if self.is_night() {
                continue;
            }
            let mut devices: Vec<String> = self
                .timers
                .list()
                .into_iter()
                .filter(|t| t.kind == crate::timers::Kind::Timer)
                .map(|t| t.device_id)
                .collect();
            devices.dedup();
            for d in devices {
                self.led(
                    &d,
                    serde_json::json!({"pattern": "pulse",
                    "colors": [[0, 60, 90]], "periodMs": 1000, "ttlSec": 2}),
                );
            }
        }
    }

    // ---------- время и часовой пояс ----------

    pub fn tz(&self) -> TimeZone {
        self.tz.read().unwrap().clone()
    }

    pub fn tz_name(&self) -> String {
        self.tz_name.lock().unwrap().clone()
    }

    /// Сменить часовой пояс сразу, без перезапуска. `None` — вернуть из dotvoice.toml.
    pub fn set_timezone(&self, iana: Option<&str>) -> Result<String> {
        let (tz, name, saved) = match iana.map(str::trim).filter(|s| !s.is_empty()) {
            Some(spec) => {
                let (tz, name) = resolve_tz(Some(spec))?;
                let saved = if name == self.base_tz_name {
                    None
                } else {
                    Some(name.clone())
                };
                (tz, name, saved)
            }
            None => {
                let (tz, name) = resolve_tz(self.cfg.assistant.timezone.as_deref())?;
                (tz, name, None)
            }
        };
        *self.tz.write().unwrap() = tz.clone();
        *self.tz_name.lock().unwrap() = name.clone();
        self.timers.set_tz(tz.clone());
        self.budget.set_tz(tz);
        // Пересобрать движки (ChatGPT Voice передаёт timezone и offset в signaling).
        self.engines.lock().unwrap().clear();
        {
            let mut c = self.control.lock().unwrap();
            c.timezone = saved;
            self.state.save(STATE_FILE, &*c);
        }
        tracing::info!(
            timezone = %name,
            "{}",
            crate::tr!("часовой пояс изменён", "time zone changed")
        );
        Ok(name)
    }

    /// Место колонки: выбранное на странице, иначе `[weather]` из toml.
    pub fn location(&self) -> Option<crate::location::Location> {
        if let Some(l) = self.control.lock().unwrap().location.clone() {
            return Some(l);
        }
        let w = &self.cfg.weather;
        Some(crate::location::Location::from_coords(w.latitude?, w.longitude?))
    }

    /// Откуда место: "saved" (страница), "toml" или None.
    pub fn location_source(&self) -> Option<&'static str> {
        if self.control.lock().unwrap().location.is_some() {
            Some("saved")
        } else if self.cfg.weather.enabled() {
            Some("toml")
        } else {
            None
        }
    }

    /// Сохранить место (`None` — сбросить к toml). С поясом места меняется и
    /// часовой пояс колонки: будильники и время в промпте следуют за местом.
    pub fn set_location(&self, loc: Option<crate::location::Location>) -> Result<()> {
        let loc = loc.map(|mut l| {
            l.name = l.name.trim().to_string();
            l
        });
        if let Some(l) = &loc {
            l.validate()?;
        }
        let tz = loc.as_ref().and_then(|l| l.timezone.clone());
        let old_tz = {
            let mut c = self.control.lock().unwrap();
            let old = std::mem::replace(&mut c.location, loc.clone());
            self.state.save(STATE_FILE, &*c);
            old.and_then(|l| l.timezone)
        };
        if let Some(tz) = tz
            && tz != self.tz_name()
        {
            self.set_timezone(Some(&tz))?;
        } else if loc.is_none() && old_tz.is_some_and(|t| t == self.tz_name()) {
            // Пояс пришёл от сброшенного места: вернуть пояс из toml, иначе
            // будильники жили бы в поясе города, которого нет в настройках.
            // Поставленный вручную (не совпадает с местом) не трогаем.
            self.set_timezone(None)?;
        }
        tracing::info!(
            location = ?loc.as_ref().map(|l| &l.name),
            "{}",
            crate::tr!("место колонки изменено", "speaker location changed")
        );
        Ok(())
    }

    /// Включить или выключить фоновую автосинхронизацию часов (сохраняется в state.json).
    pub fn set_clock_auto_sync(&self, on: bool) {
        self.clock.set_auto_sync(on);
        let mut c = self.control.lock().unwrap();
        c.clock_auto_sync = Some(on);
        self.state.save(STATE_FILE, &*c);
        tracing::info!(
            auto_sync = on,
            "{}",
            crate::tr!(
                "автосинхронизация часов изменена",
                "clock auto-sync changed"
            )
        );
    }

    /// Текущее время колонки, часовой пояс и состояние синхронизации для UI/API.
    pub fn clock_status(&self) -> serde_json::Value {
        let now_ms = crate::clock::now_ms();
        let now_ts =
            jiff::Timestamp::from_millisecond(now_ms).unwrap_or_else(|_| jiff::Timestamp::now());
        let tz = self.tz();
        let tz_name = self.tz_name();
        let z = now_ts.to_zoned_datetime(tz);
        let off_s = z.offset().seconds();
        let sign = if off_s < 0 { "−" } else { "+" };
        let abs = off_s.abs();
        let (oh, om) = (abs / 3600, (abs % 3600) / 60);
        let offset_label = if om == 0 {
            format!("UTC{sign}{oh}")
        } else {
            format!("UTC{sign}{oh}:{om:02}")
        };
        let sync = self.clock.status();
        let tz_changed = self.control.lock().unwrap().timezone.is_some();
        serde_json::json!({
            "unix": now_ms / 1000,
            "unix_ms": now_ms,
            "timezone": tz_name,
            "base_timezone": self.base_tz_name,
            "timezone_changed": tz_changed,
            "offset_seconds": off_s,
            "offset_label": offset_label,
            "local_date": z.date().to_string(),
            "local_hm": format!("{:02}:{:02}", z.hour(), z.minute()),
            "auto_sync": sync.auto_sync,
            "can_step": sync.can_step,
            "synced": sync.synced,
            "last_sync_at": sync.last_sync_at,
            "last_step_at": sync.last_step_at,
            "source": sync.source,
            "offset_ms": sync.offset_ms,
            "last_step_ms": sync.last_step_ms,
            "stepped": sync.stepped,
            "error": sync.error,
            "servers": sync.servers,
        })
    }

    fn cfg_with_tz(&self, mut c: Config) -> Config {
        let tz = self.tz();
        let name = self.tz_name();
        c.assistant.timezone = Some(name.clone());
        let off_s = tz.to_offset(jiff::Timestamp::now()).seconds();
        c.chatgpt.timezone = name;
        c.chatgpt.timezone_offset_min = -(off_s / 60);
        c
    }

    // ---------- ночной режим ----------

    /// Сейчас ночь по [night] (и он включён).
    pub fn is_night(&self) -> bool {
        self.night_at(jiff::Timestamp::now())
    }

    pub fn night_at(&self, ts: jiff::Timestamp) -> bool {
        let n = &self.cfg.night;
        if !n.enabled {
            return false;
        }
        let (Some(a), Some(b)) = (
            crate::intents::clock(&n.start),
            crate::intents::clock(&n.end),
        ) else {
            return false;
        };
        let z = ts.to_zoned_datetime(self.tz());
        let m = z.hour() as u32 * 60 + z.minute() as u32;
        let (a, b) = (a.0 as u32 * 60 + a.1 as u32, b.0 as u32 * 60 + b.1 as u32);
        if a <= b {
            m >= a && m < b
        } else {
            m >= a || m < b
        }
    }

    /// Переходы день/ночь: громкость и вспышка кольца. Раз в 30 с.
    async fn night_loop(self: Arc<Self>) {
        if !self.cfg.night.enabled {
            return;
        }
        let mut was = self.is_night();
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        loop {
            tick.tick().await;
            let now = self.is_night();
            if now == was {
                continue;
            }
            was = now;
            tracing::info!(night = now, "{}", crate::tr!("ночной режим", "night mode"));
            // Ночь только убавляет до ночного уровня, утро только прибавляет до
            // дневного: громкость, выставленную человеком в нужную сторону, не трогаем.
            let (min, max) = if now {
                (None, self.cfg.night.volume)
            } else {
                (self.cfg.night.day_volume, None)
            };
            if min.is_some() || max.is_some() {
                let _ = self.events.send(DeviceEvent::VolumeLimit {
                    min: min.map(|l| l as f32 / 10.0),
                    max: max.map(|l| l as f32 / 10.0),
                });
            }
            if now && self.cfg.led.night {
                self.led(
                    "",
                    serde_json::json!({"pattern": "pulse",
                    "colors": [[90, 0, 160]], "periodMs": 1500, "ttlSec": 3}),
                );
            }
        }
    }

    /// Сценарий, если фраза совпала с одной из его phrases.
    pub fn scene_for(&self, text: &str) -> Option<String> {
        let norm = |s: &str| {
            s.to_lowercase()
                .replace('ё', "е")
                .chars()
                .map(|c| if c.is_alphanumeric() { c } else { ' ' })
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        };
        let t = norm(text);
        let words = t.split(' ').count();
        self.cfg.scenes.iter().find_map(|sc| {
            sc.phrases.iter().find_map(|p| {
                let p = norm(p);
                let hit = !p.is_empty()
                    && format!(" {t} ").contains(&format!(" {p} "))
                    && words <= p.split(' ').count() + 3;
                hit.then(|| sc.name.clone())
            })
        })
    }

    /// Секунды продолжения разговора для движка сейчас.
    pub fn follow_up_question_s(&self, kind: EngineKind) -> u32 {
        self.cfg.follow_up_question_for(kind, self.is_night())
    }

    pub fn follow_up_s(&self, kind: EngineKind) -> u32 {
        self.cfg.follow_up_for(kind, self.is_night())
    }

    /// Оповещение на телефон с учётом ночной тишины.
    pub fn notify(&self, kind: &str, title: &str, message: &str) {
        if self.cfg.night.quiet_notify && self.is_night() {
            tracing::info!(
                kind,
                "{}",
                crate::tr!(
                    "ночь: оповещение не отправлено",
                    "night: notification not sent"
                )
            );
            return;
        }
        self.notifier.send(kind, title, message);
    }

    /// Анимация кольца, если [led] включён.
    pub fn led(&self, device_id: &str, anim: serde_json::Value) {
        if self.cfg.led.enabled {
            let _ = self.events.send(DeviceEvent::Led {
                device_id: device_id.to_string(),
                anim,
            });
        }
    }

    // ---------- режим on/off ----------

    pub fn mode_on(&self) -> bool {
        match std::fs::read_to_string(&self.cfg.control.mode_file) {
            Ok(s) => s.trim().to_lowercase() != "off",
            Err(_) => true,
        }
    }

    pub fn set_mode(&self, on: bool) -> Result<()> {
        let p = &self.cfg.control.mode_file;
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = p.with_extension("tmp");
        std::fs::write(&tmp, if on { "on\n" } else { "off\n" })?;
        std::fs::rename(&tmp, p)
            .with_context(|| crate::tr!("запись {}", "writing {}", p.display()))?;
        tracing::info!(
            on,
            "{}",
            crate::tr!("режим ассистента изменён", "assistant mode changed")
        );
        Ok(())
    }

    // ---------- выбор движка ----------

    pub fn engine_override(&self) -> Option<EngineKind> {
        self.control.lock().unwrap().engine
    }

    /// Выбрать движок вручную (голосом, из HA, с iPhone). None = по правилам.
    pub fn set_engine_override(&self, kind: Option<EngineKind>) -> Result<()> {
        if let Some(k) = kind {
            self.engine(k)?;
        }
        let mut c = self.control.lock().unwrap();
        c.engine = kind;
        self.state.save(STATE_FILE, &*c);
        Ok(())
    }

    /// Собрать движок по конфигу (кэшируется).
    pub fn engine(&self, kind: EngineKind) -> Result<Engine> {
        self.engine_for(Slot::Kind(kind))
    }

    /// Собрать движок слота (кэшируется до сохранения связок).
    pub fn engine_for(&self, slot: Slot) -> Result<Engine> {
        if let Some(e) = self.engines.lock().unwrap().get(&slot) {
            return Ok(e.clone());
        }
        let e = match slot {
            Slot::Kind(k) => {
                let stored = self.stored_resolved();
                let matched = stored.as_ref().and_then(|b| {
                    if b.primary.engine == k {
                        Some(&b.primary)
                    } else {
                        b.backup.as_ref().filter(|x| x.engine == k)
                    }
                });
                match matched {
                    Some(b) => {
                        let c = self.cfg_with_tz(b.apply(&self.cfg)?);
                        Engine::build(&c, k, self.ha.clone())?
                    }
                    None => {
                        let c = self.cfg_with_tz((*self.cfg).clone());
                        Engine::build(&c, k, self.ha.clone())?
                    }
                }
            }
            _ => {
                let b = self.bundle(slot).ok_or_else(|| {
                    anyhow::anyhow!(crate::tr!(
                        "запасная связка не задана",
                        "no fallback bundle set"
                    ))
                })?;
                let c = self.cfg_with_tz(b.apply(&self.cfg)?);
                Engine::build(&c, b.engine, self.ha.clone())?
            }
        };
        self.engines.lock().unwrap().insert(slot, e.clone());
        Ok(e)
    }

    /// Движок слота (вид), если слот есть.
    pub fn slot_kind(&self, slot: Slot) -> Option<EngineKind> {
        match slot {
            Slot::Kind(k) => Some(k),
            _ => self.bundle(slot).map(|b| b.engine),
        }
    }

    // ---------- связки ----------

    /// Связки со страницы (true) или из toml (false).
    pub fn bundles(&self) -> (crate::bundles::Bundles, bool) {
        if let Some(b) = self.stored_resolved() {
            return (b, true);
        }
        let c = &self.cfg;
        (
            crate::bundles::Bundles {
                primary: crate::bundles::Bundle::from_config(c, c.engine),
                backup: c
                    .fallback
                    .iter()
                    .find(|k| **k != c.engine)
                    .map(|k| crate::bundles::Bundle::from_config(c, *k)),
            },
            false,
        )
    }

    fn bundle(&self, slot: Slot) -> Option<crate::bundles::Bundle> {
        let (b, _) = self.bundles();
        match slot {
            Slot::Primary => Some(b.primary),
            Slot::Backup => b.backup,
            Slot::Kind(_) => None,
        }
    }

    fn stored_resolved(&self) -> Option<crate::bundles::Bundles> {
        self.library
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|l| l.resolve().ok())
    }

    /// Библиотека связок: со страницы (true) или две связки из toml (false).
    pub fn library(&self) -> (crate::bundles::Library, bool) {
        if let Some(l) = self.library.lock().unwrap().clone() {
            return (l, true);
        }
        let (b, _) = self.bundles();
        let c = &self.cfg;
        let backup = b.backup.as_ref().map(|x| x.engine.as_str()).unwrap_or("");
        (
            crate::bundles::Library::from_bundles(
                &b,
                (
                    &format!("dotvoice.toml ({})", c.engine.as_str()),
                    &format!("dotvoice.toml ({backup})"),
                ),
            ),
            false,
        )
    }

    /// Сохранить связки в слоты основной и запасной (None = вернуть связки
    /// из toml). Остальные сохранённые связки не трогаются.
    pub fn set_bundles(&self, b: Option<crate::bundles::Bundles>) -> Result<()> {
        let Some(b) = b else {
            return self.set_library(None);
        };
        b.primary
            .apply(&self.cfg)
            .map_err(|e| anyhow::anyhow!(crate::tr!("основная: {e:#}", "main: {e:#}")))?;
        if let Some(x) = &b.backup {
            x.apply(&self.cfg)
                .map_err(|e| anyhow::anyhow!(crate::tr!("запасная: {e:#}", "fallback: {e:#}")))?;
        }
        let cur = self.library.lock().unwrap().clone();
        self.set_library(Some(crate::bundles::Library::with_bundles(cur.as_ref(), b)))
    }

    /// Сохранить библиотеку связок со страницы (None = связки из toml).
    /// Действует со следующего звонка, без перезапуска.
    pub fn set_library(&self, l: Option<crate::bundles::Library>) -> Result<()> {
        if let Some(l) = &l {
            l.validate(&self.cfg)?;
        }
        self.state.save(
            crate::bundles::STATE_FILE,
            &StoredBundles {
                bundles: None,
                library: l.clone(),
            },
        );
        *self.library.lock().unwrap() = l;
        self.engines.lock().unwrap().clear();
        self.mark_up_slot(Slot::Primary);
        self.mark_up_slot(Slot::Backup);
        tracing::info!("{}", crate::tr!("связки сохранены", "engine bundles saved"));
        Ok(())
    }

    fn stored_bundles(&self) -> bool {
        self.library.lock().unwrap().is_some()
    }

    /// Движок для хода: ручной выбор > колонка > слово > кнопка > engine.
    pub fn select(&self, device_id: &str, trigger: &str, wake_model: Option<&str>) -> EngineKind {
        let s = self.select_slot(device_id, trigger, wake_model);
        self.slot_kind(s).unwrap_or(self.cfg.engine)
    }

    /// Слот для хода: ручной выбор > колонка > слово > кнопка > основная.
    pub fn select_slot(&self, device_id: &str, trigger: &str, wake_model: Option<&str>) -> Slot {
        if let Some(k) = self.engine_override() {
            return Slot::Kind(k);
        }
        let r = &self.cfg.routes;
        if let Some(k) = r.device.get(device_id) {
            return Slot::Kind(*k);
        }
        if trigger.starts_with("wake")
            && let Some(m) = wake_model
            && let Some(k) = r.wake.get(&model_key(m))
        {
            return Slot::Kind(*k);
        }
        if trigger.starts_with("button")
            && let Some(k) = r.button
        {
            return Slot::Kind(k);
        }
        if self.stored_bundles() {
            Slot::Primary
        } else {
            Slot::Kind(self.cfg.engine)
        }
    }

    /// Цепочка попыток: выбранный + запасные; упавшие недавно — в конец.
    pub fn chain(&self, primary: EngineKind) -> Vec<EngineKind> {
        self.chain_slots(Slot::Kind(primary))
            .into_iter()
            .filter_map(|s| self.slot_kind(s))
            .collect()
    }

    /// Цепочка слотов. Со связками со страницы: выбранный, основная,
    /// запасная. Без них: выбранный и `fallback` из toml.
    pub fn chain_slots(&self, first: Slot) -> Vec<Slot> {
        let mut all = vec![first];
        if self.stored_bundles() {
            for s in [Slot::Primary, Slot::Backup] {
                if !all.contains(&s) && self.bundle(s).is_some() {
                    all.push(s);
                }
            }
        } else {
            for k in &self.cfg.fallback {
                let s = Slot::Kind(*k);
                if !all.contains(&s) {
                    all.push(s);
                }
            }
        }
        let (up, down): (Vec<_>, Vec<_>) = all.into_iter().partition(|s| !self.is_down_slot(*s));
        up.into_iter().chain(down).collect()
    }

    /// Роль слота на странице: основная, запасная или движок из toml.
    pub fn role(&self, slot: Slot) -> &'static str {
        match slot {
            Slot::Primary => "primary",
            Slot::Backup => "backup",
            Slot::Kind(k) if !self.stored_bundles() && k == self.cfg.engine => "primary",
            Slot::Kind(k)
                if !self.stored_bundles()
                    && self.cfg.fallback.iter().find(|f| **f != self.cfg.engine) == Some(&k) =>
            {
                "backup"
            }
            Slot::Kind(_) => "other",
        }
    }

    pub fn slot_label(&self, slot: Slot) -> String {
        let kind = self.slot_kind(slot).map(|k| k.as_str()).unwrap_or("?");
        match self.role(slot) {
            "primary" => crate::tr!("основная ({kind})", "main ({kind})"),
            "backup" => crate::tr!("запасная ({kind})", "fallback ({kind})"),
            _ => kind.to_string(),
        }
    }

    pub fn mark_down(&self, kind: EngineKind) {
        self.mark_down_slot(Slot::Kind(kind), "");
    }

    pub fn mark_down_slot(&self, slot: Slot, reason: &str) {
        self.down.lock().unwrap().insert(
            slot,
            Down {
                since: Instant::now(),
                at: crate::timers::now(),
                reason: crate::bundles::reason_text(reason),
            },
        );
    }

    /// Записать переключение на следующий слот (для страницы).
    pub fn note_switch(&self, from: Slot, to: Slot, reason: &str) {
        *self.last_switch.lock().unwrap() = Some(Switch {
            at: crate::timers::now(),
            from: self.slot_label(from),
            to: self.slot_label(to),
            reason: crate::bundles::reason_text(reason),
        });
    }

    /// Состояние связок для страницы: какая отвечает и почему.
    pub fn bundle_status(&self) -> serde_json::Value {
        use serde_json::json;
        let (b, stored) = self.bundles();
        let cool = self.cfg.fallback_cooldown_s as i64;
        let slot_of = |role: &str| {
            if stored {
                if role == "primary" {
                    Slot::Primary
                } else {
                    Slot::Backup
                }
            } else if role == "primary" {
                Slot::Kind(self.cfg.engine)
            } else {
                Slot::Kind(
                    b.backup
                        .as_ref()
                        .map(|x| x.engine)
                        .unwrap_or(self.cfg.engine),
                )
            }
        };
        let budget_hit = self.budget.exceeded().is_some();
        let info = |role: &str, bundle: Option<&crate::bundles::Bundle>| {
            let Some(bundle) = bundle else {
                return json!(null);
            };
            let slot = slot_of(role);
            let d = self.down.lock().unwrap().get(&slot).cloned();
            let down = d
                .as_ref()
                .filter(|d| d.since.elapsed().as_secs() < cool as u64);
            let problems = bundle.problems_structured(&self.cfg);
            let paid_blocked = budget_hit && self.budget.is_paid(bundle.engine, &self.cfg);
            let reason = down
                .map(|d| d.reason.clone())
                .or_else(|| problems.first().map(|p| p.text.clone()))
                .or_else(|| {
                    paid_blocked
                        .then(|| crate::tr!("лимит трат исчерпан", "spending limit reached"))
                });
            json!({
                "engine": bundle.engine.as_str(),
                "ok": reason.is_none(),
                "down": down.is_some(),
                "reason": reason,
                "since": down.map(|d| d.at),
                "retry_at": down.map(|d| d.at + cool),
                "problems": problems,
            })
        };
        let p = info("primary", Some(&b.primary));
        let k = info("backup", b.backup.as_ref());
        let manual = self.engine_override();
        let active = if manual.is_some() {
            "manual"
        } else if p["ok"].as_bool().unwrap_or(false) {
            "primary"
        } else if k["ok"].as_bool().unwrap_or(false) {
            "backup"
        } else {
            "none"
        };
        json!({
            "active": active,
            "manual": manual.map(|k| k.as_str()),
            "stored": stored,
            "cooldown_s": cool,
            "primary": p,
            "backup": k,
            "last_switch": self.last_switch.lock().unwrap().clone(),
        })
    }

    /// Запомнить ошибку движка для веб-страницы (последние ERRORS_MAX, только в памяти).
    pub fn log_error(&self, engine: &str, message: &str) {
        let mut q = self.errors.lock().unwrap();
        if q.len() >= ERRORS_MAX {
            q.pop_front();
        }
        q.push_back(ErrorEntry {
            at: crate::timers::now(),
            engine: engine.to_string(),
            message: message.chars().take(200).collect(),
        });
        self.error_flash();
    }

    /// Новые первыми.
    /// Красная вспышка кольца при ошибке ([led] errors).
    fn error_flash(&self) {
        if self.cfg.led.errors {
            self.led(
                "",
                serde_json::json!({"pattern": "pulse", "colors": [[255, 0, 0]],
                "periodMs": 500, "ttlSec": 2}),
            );
        }
    }

    pub fn recent_errors(&self) -> Vec<ErrorEntry> {
        self.errors.lock().unwrap().iter().rev().cloned().collect()
    }

    pub fn mark_up(&self, kind: EngineKind) {
        self.mark_up_slot(Slot::Kind(kind));
    }

    pub fn mark_up_slot(&self, slot: Slot) {
        self.down.lock().unwrap().remove(&slot);
    }

    pub fn is_down(&self, kind: EngineKind) -> bool {
        self.is_down_slot(Slot::Kind(kind))
    }

    pub fn is_down_slot(&self, slot: Slot) -> bool {
        let cool = Duration::from_secs(self.cfg.fallback_cooldown_s);
        self.down
            .lock()
            .unwrap()
            .get(&slot)
            .is_some_and(|t| t.since.elapsed() < cool)
    }

    /// Инструкции для realtime-движков (Gemini Live, OpenAI Realtime): общий
    /// промпт со страницы «Модель» ([pipeline.llm] system_prompt) + голос +
    /// память + правило языка. Свои `instructions` движка — только если
    /// общий промпт пуст.
    pub fn instructions(&self, own: &str) -> String {
        let mut s = String::new();
        for (_, t) in self.realtime_prompt_parts(own) {
            if !s.is_empty() {
                s.push_str("\n\n");
            }
            s.push_str(&t);
        }
        s
    }

    /// Части промпта realtime-движка: (заголовок, текст), первая — базовая.
    pub fn realtime_prompt_parts(&self, own: &str) -> Vec<(&'static str, String)> {
        let shared = self.cfg.pipeline.llm.system_prompt.trim();
        let base = if shared.is_empty() {
            own.trim()
        } else {
            shared
        };
        let mut v = vec![("Промпт", base.to_string())];
        v.push(("Голос", REALTIME_VOICE.to_string()));
        if let Some(m) = self.memory.prompt_block() {
            v.push(("Что попросили запомнить", m));
        }
        v.push(("Язык", self.language_rule()));
        v.extend(self.context_parts());
        v
    }

    /// Где и когда колонка: дата и время, место. Одинаково для всех движков,
    /// собирается заново на каждый запрос (конвейер) или звонок (realtime).
    pub fn context_parts(&self) -> Vec<(&'static str, String)> {
        let mut v = vec![(
            "Дата и время",
            crate::engine::pipeline::now_note(self.tz(), &self.tz_name(), jiff::Timestamp::now()),
        )];
        if let Some(loc) = self.location() {
            v.push(("Место", crate::location::prompt_note(&loc)));
        }
        v
    }

    // ---------- языки ----------

    /// Правило языка ответа для модели: по фразе (auto) или заданный `language`.
    pub fn language_rule(&self) -> String {
        if self.auto_language() {
            crate::lang::reply_rule(self.languages())
        } else {
            crate::lang::answer_in(&self.cfg.language)
        }
    }

    pub fn auto_language(&self) -> bool {
        self.cfg.language == "auto"
    }

    pub fn languages(&self) -> &[String] {
        &self.cfg.assistant.languages
    }

    /// Двухбуквенный язык по умолчанию.
    pub fn lang2(&self) -> String {
        self.cfg
            .default_language()
            .split(['-', '_'])
            .next()
            .unwrap_or("ru")
            .to_lowercase()
    }
}

/// Realtime-движки говорят сами: подсказка про интонацию вместо тегов.
const REALTIME_VOICE: &str = "You speak with a voice and people listen. Keep the intonation \
    lively and natural: warmth, surprise, sympathy, a smile in the voice where it fits, \
    without overdoing it or theatrics.";

fn resolve_tz(spec: Option<&str>) -> Result<(TimeZone, String)> {
    match spec {
        Some(t) => {
            let tz = TimeZone::get(t).with_context(|| {
                crate::tr!("неизвестный часовой пояс {t}", "unknown time zone {t}")
            })?;
            let name = tz.iana_name().unwrap_or(t).to_string();
            Ok((tz, name))
        }
        None => {
            let tz = TimeZone::try_system().unwrap_or(TimeZone::UTC);
            let name = tz.iana_name().unwrap_or("UTC").to_string();
            Ok((tz, name))
        }
    }
}

fn ha_language(c: &Config) -> String {
    c.home_assistant
        .language
        .clone()
        .unwrap_or_else(|| c.default_language())
}

/// «/data/oww/hey_jarvis_v0.1.onnx» -> «hey_jarvis».
pub fn model_key(m: &str) -> String {
    let base = m.rsplit(['/', '\\']).next().unwrap_or(m);
    let base = base.strip_suffix(".onnx").unwrap_or(base);
    let base = base.strip_suffix(".tflite").unwrap_or(base);
    match base.rfind("_v") {
        Some(i)
            if base[i + 2..]
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.')
                && i + 2 < base.len() =>
        {
            base[..i].to_string()
        }
        _ => base.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn realtime_uses_shared_prompt() {
        let c = Config::parse(
            "engine = \"mock\"\n[pipeline.llm]\nsystem_prompt = \"Общий\"\n[gemini_live]\ninstructions = \"Свой\"\n",
        )
        .unwrap();
        let rt = Runtime::in_memory(c);
        let s = rt.instructions(&rt.cfg.gemini_live.instructions);
        assert!(s.starts_with("Общий"));
        assert!(!s.contains("Свой"));
        assert!(s.contains("intonation"));
        // Общий пуст — свой промпт движка.
        let c = Config::parse("engine = \"mock\"\n[pipeline.llm]\nsystem_prompt = \"\"\n").unwrap();
        let rt = Runtime::in_memory(c);
        assert!(rt.instructions("Свой").starts_with("Свой"));
    }

    #[test]
    fn default_prompts_follow_language() {
        for (lang, rule) in [
            ("en-US", "Answer in English."),
            ("ru-RU", "Answer in Russian."),
        ] {
            let c = Config::parse(&format!("engine = \"mock\"\nlanguage = \"{lang}\"\n")).unwrap();
            let rt = Runtime::in_memory(c);
            for own in [
                &rt.cfg.gemini_live.instructions,
                &rt.cfg.openai_realtime.instructions,
            ] {
                let s = rt.instructions(own);
                assert!(s.contains(rule), "{lang}: {s}");
                assert!(!s.contains("по-русски"), "{lang}: {s}");
            }
        }
        let c = Config::parse("engine = \"mock\"\nlanguage = \"auto\"\n").unwrap();
        let rt = Runtime::in_memory(c);
        assert!(
            rt.instructions("")
                .contains("Answer in the language the user speaks")
        );
    }

    #[test]
    fn model_keys() {
        assert_eq!(model_key("hey_jarvis_v0.1"), "hey_jarvis");
        assert_eq!(model_key("/app/oww/alexa_v0.1.onnx"), "alexa");
        assert_eq!(model_key("okay_nabu"), "okay_nabu");
    }

    #[test]
    fn routing() {
        let c = Config::parse(
            r#"engine = "mock"
fallback = ["pipeline"]
[routes]
button = "pipeline"
wake = { alexa = "gemini_live" }
device = { kitchen = "openai_realtime" }
"#,
        )
        .unwrap();
        let rt = Runtime::in_memory(c);
        assert_eq!(rt.select("x", "button", None), EngineKind::Pipeline);
        assert_eq!(
            rt.select("x", "wake", Some("alexa_v0.1")),
            EngineKind::GeminiLive
        );
        assert_eq!(
            rt.select("x", "wake", Some("hey_jarvis_v0.1")),
            EngineKind::Mock
        );
        assert_eq!(
            rt.select("kitchen", "button", None),
            EngineKind::OpenaiRealtime
        );
        assert_eq!(
            rt.chain(EngineKind::Mock),
            vec![EngineKind::Mock, EngineKind::Pipeline]
        );
        rt.mark_down(EngineKind::Mock);
        assert_eq!(
            rt.chain(EngineKind::Mock),
            vec![EngineKind::Pipeline, EngineKind::Mock]
        );
        rt.set_engine_override(Some(EngineKind::Pipeline)).unwrap();
        assert_eq!(rt.select("kitchen", "wake", None), EngineKind::Pipeline);
    }

    #[test]
    fn saved_bundle_voice_kept_with_engine_override() {
        let c = Config::parse(
            r#"engine = "gemini_live"
[pipeline.tts]
provider = "openai"
voice = "marin"
"#,
        )
        .unwrap();
        let rt = Runtime::in_memory(c);
        let mut primary = crate::bundles::Bundle::from_config(&rt.cfg, EngineKind::Pipeline);
        primary.tts.provider = "elevenlabs".into();
        primary.tts.voice = Some("X".into());
        rt.set_bundles(Some(crate::bundles::Bundles {
            primary: primary.clone(),
            backup: None,
        }))
        .unwrap();
        rt.set_engine_override(Some(EngineKind::Pipeline)).unwrap();
        let slot = rt.select_slot("dev", "wake", None);
        let Engine::Pipeline(p) = rt.engine_for(slot).unwrap() else {
            panic!("expected pipeline");
        };
        assert_eq!(p.section.tts.voice, "X");

        // Смена голоса в связках сбрасывает кэш и для Slot::Kind.
        primary.tts.voice = Some("Y".into());
        rt.set_bundles(Some(crate::bundles::Bundles {
            primary,
            backup: None,
        }))
        .unwrap();
        let Engine::Pipeline(p2) = rt.engine_for(slot).unwrap() else {
            panic!("expected pipeline");
        };
        assert_eq!(p2.section.tts.voice, "Y");
    }

    #[test]
    fn old_bundles_file_migrates_to_library() {
        let d = std::env::temp_dir().join(format!("dv-lib-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let c = Config::parse("engine = \"pipeline\"\nfallback = [\"gemini_live\"]").unwrap();
        let p = crate::bundles::Bundle::from_config(&c, EngineKind::Pipeline);
        let g = crate::bundles::Bundle::from_config(&c, EngineKind::GeminiLive);
        let old = serde_json::json!({"bundles": {"primary": g, "backup": p}});
        std::fs::write(d.join(crate::bundles::STATE_FILE), old.to_string()).unwrap();
        let rt = Runtime::with_state(c.clone(), StateDir::new(&d).unwrap()).unwrap();
        let (l, stored) = rt.library();
        assert!(stored);
        assert_eq!(l.items.len(), 2);
        assert_eq!(l.get(&l.primary).unwrap().name, "Основная");
        assert_eq!(rt.bundles().0.primary.engine, EngineKind::GeminiLive);

        // Третья связка и смена ролей переживают перезапуск.
        let mut l2 = l.clone();
        l2.items.push(crate::bundles::Saved {
            id: "b3".into(),
            name: "Новая".into(),
            bundle: p.clone(),
        });
        l2.primary = "b3".into();
        l2.backup = Some("b1".into());
        rt.set_library(Some(l2.clone())).unwrap();
        let rt2 = Runtime::with_state(c, StateDir::new(&d).unwrap()).unwrap();
        assert_eq!(rt2.library().0, l2);
        assert_eq!(rt2.bundles().0.primary.engine, EngineKind::Pipeline);
        assert_eq!(
            rt2.bundles().0.backup.unwrap().engine,
            EngineKind::GeminiLive
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn location_is_one_source_for_place_and_timezone() {
        let rt = Runtime::in_memory(
            Config::parse("engine = \"mock\"\n[weather]\nlatitude = 10.0\nlongitude = 20.0").unwrap(),
        );
        assert_eq!(rt.location_source(), Some("toml"));
        assert_eq!(rt.location().unwrap().latitude, 10.0);
        let msk = crate::location::Location {
            name: " Москва, Россия ".into(),
            latitude: 55.75,
            longitude: 37.62,
            timezone: Some("Europe/Moscow".into()),
        };
        rt.set_location(Some(msk)).unwrap();
        assert_eq!(rt.location_source(), Some("saved"));
        assert_eq!(rt.location().unwrap().name, "Москва, Россия");
        assert_eq!(rt.tz_name(), "Europe/Moscow");
        let extras = crate::engine::pipeline::prompt_extras(&rt.cfg.pipeline.llm, &rt, None);
        assert!(extras.iter().any(|(h, t)| *h == "Место" && t.contains("Москва")));
        // Realtime-движки (Gemini Live, OpenAI) получают то же самое.
        let live = rt.instructions("Свой");
        assert!(live.contains("Колонка стоит здесь: Москва") && live.contains("Europe/Moscow"), "{live}");
        // Сброс места возвращает и пояс, который пришёл от места.
        let base = rt.base_tz_name.clone();
        rt.set_location(None).unwrap();
        assert_eq!(rt.location().unwrap().latitude, 10.0);
        assert_eq!(rt.tz_name(), base);
        // Пояс, поставленный вручную, сброс места не трогает.
        rt.set_location(Some(crate::location::Location {
            name: "Москва".into(),
            latitude: 55.75,
            longitude: 37.62,
            timezone: Some("Europe/Moscow".into()),
        }))
        .unwrap();
        rt.set_timezone(Some("Asia/Tokyo")).unwrap();
        rt.set_location(None).unwrap();
        assert_eq!(rt.tz_name(), "Asia/Tokyo");
        let bad = crate::location::Location::from_coords(95.0, 0.0);
        assert!(rt.set_location(Some(bad)).is_err());
    }
}
