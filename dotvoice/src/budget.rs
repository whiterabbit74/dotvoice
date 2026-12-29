//! Лимит трат на платные API: счётчик за день и за месяц (state_dir/spend.json).
//! Цены — из [budget.prices], это оценка, а не счёт провайдера.
//!
//! Разбивка по сервисам и моделям — state_dir/spend-ledger.json: по дням
//! (последние LEDGER_DAYS), в каждом дне строки «вид · сервис · модель» с
//! объёмом (секунды, токены, символы, запросы) и суммой, плюс почасовые итоги
//! за последние 2 дня для графика «Сегодня».

use crate::config::{BudgetSection, Config, EngineKind};
use crate::state::StateDir;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Mutex, RwLock};

const FILE: &str = "spend.json";
const LEDGER: &str = "spend-ledger.json";
const LEDGER_DAYS: usize = 62;

/// Что потрачено: вид, сервис, модель и объём.
#[derive(Debug, Clone)]
pub enum Use {
    /// Распознавание: секунды звука.
    Stt {
        service: String,
        model: String,
        secs: f64,
    },
    /// Модель: токены (оценка, если сервер не прислал usage).
    Llm {
        service: String,
        model: String,
        tok_in: u64,
        tok_out: u64,
        /// Цена от провайдера (OpenRouter `usage.cost`), иначе по [budget.prices].
        usd: Option<f64>,
    },
    /// Синтез голоса: символы.
    Tts {
        service: String,
        model: String,
        chars: u64,
    },
    /// Голосовые движки с поминутной ценой (Realtime, Gemini Live).
    Minutes {
        kind: EngineKind,
        model: String,
        secs: f64,
    },
    /// Поиск в интернете: запросы.
    Search {
        service: String,
        count: u64,
        /// Цена от провайдера, иначе web_search_per_1k.
        usd: Option<f64>,
    },
}

/// Строка разбивки за день или за период.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Line {
    /// stt | llm | tts | realtime | gemini_live | search
    pub kind: String,
    pub service: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "is_zero_f")]
    pub secs: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tok_in: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tok_out: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub chars: u64,
    /// Запросов (поиск) или обращений (остальное).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub count: u64,
    pub usd: f64,
}

/// Имя сервиса из варианта перечисления провайдера: Openai -> "openai".
pub fn svc<T: std::fmt::Debug>(p: &T) -> String {
    format!("{p:?}").to_lowercase()
}

/// Сервис модели: OpenRouter узнаём по адресу.
pub fn llm_service(llm: &crate::config::LlmSection) -> String {
    if llm.base().contains("openrouter.ai") {
        "openrouter".into()
    } else {
        svc(&llm.provider)
    }
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}
fn is_zero_f(v: &f64) -> bool {
    *v == 0.0
}

impl Line {
    fn same(&self, o: &Line) -> bool {
        self.kind == o.kind && self.service == o.service && self.model == o.model
    }
    fn add(&mut self, o: &Line) {
        self.secs += o.secs;
        self.tok_in += o.tok_in;
        self.tok_out += o.tok_out;
        self.chars += o.chars;
        self.count += o.count;
        self.usd += o.usd;
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Ledger {
    days: BTreeMap<String, Vec<Line>>,
    /// Почасовые итоги за последние 2 дня: "YYYY-MM-DDTHH" -> (вид -> сумма).
    #[serde(default)]
    hours: BTreeMap<String, BTreeMap<String, f64>>,
}

/// Траты за период: строки по сервисам и моделям, итоги по дням и (для «сегодня») по часам.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub from: String,
    pub to: String,
    pub total_usd: f64,
    /// По убыванию суммы.
    pub lines: Vec<Line>,
    pub days: Vec<DayTotal>,
    /// Почасовые итоги за сегодня (только для period == "today", часы с тратами).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hours: Vec<HourTotal>,
    /// Текущий час (0..=23) в часовом поясе колонки (только для period == "today").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub now_hour: Option<u8>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DayTotal {
    pub day: String,
    pub usd: f64,
    /// Вид (stt, llm, …) -> сумма.
    pub by_kind: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HourTotal {
    /// Час суток 0..=23 в часовом поясе колонки.
    pub hour: u8,
    pub usd: f64,
    /// Вид (stt, llm, …) -> сумма.
    pub by_kind: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Spend {
    pub day: String,
    pub day_usd: f64,
    pub month: String,
    pub month_usd: f64,
}

pub struct Budget {
    state: StateDir,
    pub cfg: BudgetSection,
    tz: RwLock<TimeZone>,
    spend: Mutex<Spend>,
    ledger: Mutex<Ledger>,
}

impl Budget {
    pub fn new(state: StateDir, cfg: BudgetSection, tz: TimeZone) -> Self {
        let spend: Spend = state.load(FILE);
        let ledger: Ledger = state.load(LEDGER);
        Self {
            state,
            cfg,
            tz: RwLock::new(tz),
            spend: Mutex::new(spend),
            ledger: Mutex::new(ledger),
        }
    }

    pub fn set_tz(&self, tz: TimeZone) {
        *self.tz.write().unwrap() = tz;
    }

    fn tz(&self) -> TimeZone {
        self.tz.read().unwrap().clone()
    }

    fn now_date_hour(&self) -> (jiff::civil::Date, u8) {
        let z = Timestamp::now().to_zoned_datetime(self.tz());
        (z.date(), z.hour() as u8)
    }

    /// Записать трату с разбивкой: цена по [budget.prices], объём в журнал трат.
    /// Вернуть Some(лимит), если именно эта трата его перешла.
    pub fn charge_use(&self, u: Use) -> Option<&'static str> {
        let p = &self.cfg.prices;
        let line = match u {
            Use::Stt {
                service,
                model,
                secs,
            } => Line {
                kind: "stt".into(),
                service,
                model,
                secs,
                usd: self.stt_cost(secs),
                ..Default::default()
            },
            Use::Llm {
                service,
                model,
                tok_in,
                tok_out,
                usd,
            } => Line {
                kind: "llm".into(),
                service,
                model,
                tok_in,
                tok_out,
                usd: usd.unwrap_or_else(|| self.llm_cost(tok_in, tok_out)),
                ..Default::default()
            },
            Use::Tts {
                service,
                model,
                chars,
            } => Line {
                kind: "tts".into(),
                service,
                model,
                chars,
                usd: self.tts_cost(chars as usize),
                ..Default::default()
            },
            Use::Minutes { kind, model, secs } => Line {
                kind: match kind {
                    EngineKind::GeminiLive => "gemini_live",
                    EngineKind::OpenaiRealtime => "realtime",
                    _ => "other",
                }
                .into(),
                service: match kind {
                    EngineKind::GeminiLive => "google",
                    EngineKind::OpenaiRealtime => "openai",
                    _ => "other",
                }
                .into(),
                model,
                secs,
                usd: self.minutes_cost(kind, secs),
                ..Default::default()
            },
            Use::Search {
                service,
                count,
                usd,
            } => Line {
                kind: "search".into(),
                service,
                model: "web_search".into(),
                usd: usd.unwrap_or(p.web_search_per_1k * count as f64 / 1000.0),
                count,
                ..Default::default()
            },
        };
        self.record(line.clone());
        self.charge(line.usd)
    }

    fn record(&self, mut line: Line) {
        if line.count == 0 {
            line.count = 1;
        }
        let (date, hour) = self.now_date_hour();
        self.record_at(line, date, hour);
    }

    fn record_at(&self, line: Line, date: jiff::civil::Date, hour: u8) {
        let day = date.to_string();
        let hour_key = format!("{day}T{hour:02}");
        let mut l = self.ledger.lock().unwrap();
        if line.usd > 0.0 {
            *l.hours
                .entry(hour_key)
                .or_default()
                .entry(line.kind.clone())
                .or_insert(0.0) += line.usd;
        }
        let v = l.days.entry(day).or_default();
        match v.iter_mut().find(|x| x.same(&line)) {
            Some(x) => x.add(&line),
            None => v.push(line),
        }
        while l.days.len() > LEDGER_DAYS {
            let first = l.days.keys().next().cloned().unwrap_or_default();
            l.days.remove(&first);
        }
        let keep_from = date.saturating_sub(jiff::Span::new().days(1)).to_string();
        l.hours
            .retain(|k, _| k.get(..10).is_some_and(|d| d >= keep_from.as_str()));
        self.state.save(LEDGER, &*l);
    }

    /// Траты за период: "today", "7d", "30d", "month".
    pub fn report(&self, period: &str) -> Report {
        let (today, now_hour) = self.now_date_hour();
        let from = match period {
            "today" => today,
            "30d" => today.saturating_sub(jiff::Span::new().days(29)),
            "month" => today.first_of_month(),
            _ => today.saturating_sub(jiff::Span::new().days(6)),
        };
        let (f, t) = (from.to_string(), today.to_string());
        let l = self.ledger.lock().unwrap();
        let mut lines: Vec<Line> = vec![];
        let mut days = vec![];
        for (day, v) in l.days.range(f.clone()..=t.clone()) {
            let mut by_kind = BTreeMap::new();
            for x in v {
                *by_kind.entry(x.kind.clone()).or_insert(0.0) += x.usd;
                match lines.iter_mut().find(|y| y.same(x)) {
                    Some(y) => y.add(x),
                    None => lines.push(x.clone()),
                }
            }
            days.push(DayTotal {
                day: day.clone(),
                usd: v.iter().map(|x| x.usd).sum(),
                by_kind,
            });
        }
        let mut hours = vec![];
        let report_hour = if period == "today" {
            let prefix = format!("{t}T");
            for (k, by_kind) in l.hours.range(prefix.clone()..) {
                let Some(hh) = k.strip_prefix(&prefix) else {
                    break;
                };
                if let Ok(hour) = hh.parse::<u8>() {
                    if hour < 24 {
                        let usd: f64 = by_kind.values().sum();
                        if usd > 0.0 {
                            hours.push(HourTotal {
                                hour,
                                usd,
                                by_kind: by_kind.clone(),
                            });
                        }
                    }
                }
            }
            Some(now_hour)
        } else {
            None
        };
        lines.sort_by(|a, b| b.usd.total_cmp(&a.usd));
        Report {
            from: f,
            to: t,
            total_usd: lines.iter().fold(0.0, |a, x| a + x.usd),
            lines,
            days,
            hours,
            now_hour: report_hour,
        }
    }

    fn roll(&self, s: &mut Spend) {
        let today = Timestamp::now().to_zoned_datetime(self.tz()).date();
        let day = today.to_string();
        let month = day[..7].to_string();
        if s.day != day {
            s.day = day;
            s.day_usd = 0.0;
        }
        if s.month != month {
            s.month = month;
            s.month_usd = 0.0;
        }
    }

    pub fn snapshot(&self) -> Spend {
        let mut s = self.spend.lock().unwrap();
        self.roll(&mut s);
        s.clone()
    }

    /// Какой лимит исчерпан: "day" / "month" / None.
    pub fn exceeded(&self) -> Option<&'static str> {
        if !self.cfg.enabled {
            return None;
        }
        let s = self.snapshot();
        if s.month_usd >= self.cfg.monthly_usd {
            Some("month")
        } else if s.day_usd >= self.cfg.daily_usd {
            Some("day")
        } else {
            None
        }
    }

    /// Записать трату. Вернуть Some(лимит), если именно эта трата его перешла.
    pub fn charge(&self, usd: f64) -> Option<&'static str> {
        // NaN (цена `nan` в toml) навсегда отравил бы сумму: NaN >= лимит — всегда false.
        if !usd.is_finite() || usd <= 0.0 {
            return None;
        }
        let was = self.exceeded();
        {
            let mut s = self.spend.lock().unwrap();
            self.roll(&mut s);
            s.day_usd += usd;
            s.month_usd += usd;
            self.state.save(FILE, &*s);
        }
        match (was, self.exceeded()) {
            (None, Some(l)) => Some(l),
            _ => None,
        }
    }

    /// Стоит ли движок денег (тогда лимит его останавливает).
    pub fn is_paid(&self, kind: EngineKind, c: &Config) -> bool {
        let p = &self.cfg.prices;
        match kind {
            EngineKind::Mock
            | EngineKind::Chatgpt
            | EngineKind::ChatgptDot
            | EngineKind::GrokBot => false,
            EngineKind::OpenaiRealtime => p.realtime_per_min > 0.0,
            EngineKind::GeminiLive => p.gemini_live_per_min > 0.0,
            EngineKind::Pipeline => {
                let _ = c;
                p.stt_per_min > 0.0
                    || p.llm_per_1k_input > 0.0
                    || p.llm_per_1k_output > 0.0
                    || p.tts_per_1k_chars > 0.0
            }
        }
    }

    pub fn stt_cost(&self, secs: f64) -> f64 {
        self.cfg.prices.stt_per_min * secs / 60.0
    }

    pub fn llm_cost(&self, input_tokens: u64, output_tokens: u64) -> f64 {
        let p = &self.cfg.prices;
        p.llm_per_1k_input * input_tokens as f64 / 1000.0
            + p.llm_per_1k_output * output_tokens as f64 / 1000.0
    }

    pub fn tts_cost(&self, chars: usize) -> f64 {
        self.cfg.prices.tts_per_1k_chars * chars as f64 / 1000.0
    }

    pub fn minutes_cost(&self, kind: EngineKind, secs: f64) -> f64 {
        let p = &self.cfg.prices;
        let per_min = match kind {
            EngineKind::OpenaiRealtime => p.realtime_per_min,
            EngineKind::GeminiLive => p.gemini_live_per_min,
            _ => 0.0,
        };
        per_min * secs / 60.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crosses_limit_once() {
        let cfg = BudgetSection {
            enabled: true,
            daily_usd: 0.10,
            monthly_usd: 5.0,
            ..Default::default()
        };
        let b = Budget::new(StateDir::memory(), cfg, TimeZone::UTC);
        assert_eq!(b.charge(f64::NAN), None);
        assert_eq!(b.charge(f64::INFINITY), None);
        assert_eq!(b.charge(0.06), None);
        assert_eq!(b.charge(0.05), Some("day"));
        assert_eq!(b.charge(0.05), None);
        assert_eq!(b.exceeded(), Some("day"));
        assert!((b.snapshot().day_usd - 0.16).abs() < 1e-9);
    }

    #[test]
    fn ledger_by_service_and_model() {
        let mut cfg = BudgetSection::default();
        cfg.prices.stt_per_min = 0.006;
        cfg.prices.tts_per_1k_chars = 0.015;
        // Бесплатный уровень Gemini Live: минуты в отчёт не попадают.
        cfg.prices.gemini_live_per_min = 0.0;
        let b = Budget::new(StateDir::memory(), cfg, TimeZone::UTC);
        let stt = |m: &str, secs| Use::Stt {
            service: "openai".into(),
            model: m.into(),
            secs,
        };
        b.charge_use(stt("gpt-4o-mini-transcribe", 30.0));
        b.charge_use(stt("gpt-4o-mini-transcribe", 30.0));
        b.charge_use(stt("scribe_v3", 60.0));
        b.charge_use(Use::Tts {
            service: "openai".into(),
            model: "gpt-4o-mini-tts".into(),
            chars: 2000,
        });
        b.charge_use(Use::Minutes {
            kind: EngineKind::GeminiLive,
            model: "gemini-4-live".into(),
            secs: 120.0,
        });
        let r = b.report("today");
        assert_eq!(r.days.len(), 1);
        assert_eq!(r.lines.len(), 4, "{:?}", r.lines);
        // По убыванию суммы: голос 0.03, затем распознавание по 0.006.
        assert_eq!(r.lines[0].kind, "tts");
        assert!((r.lines[0].usd - 0.03).abs() < 1e-9);
        let mini = r
            .lines
            .iter()
            .find(|l| l.model == "gpt-4o-mini-transcribe")
            .unwrap();
        assert_eq!(mini.count, 2);
        assert!((mini.secs - 60.0).abs() < 1e-9);
        let g = r.lines.iter().find(|l| l.kind == "gemini_live").unwrap();
        assert_eq!((g.service.as_str(), g.usd), ("google", 0.0));
        assert!((r.total_usd - b.snapshot().day_usd).abs() < 1e-9);
        assert!((r.days[0].by_kind["stt"] - 0.012).abs() < 1e-9);
    }

    #[test]
    fn hourly_report_for_today() {
        let b = Budget::new(StateDir::memory(), BudgetSection::default(), TimeZone::UTC);
        let (today, _) = b.now_date_hour();
        let yesterday = today.saturating_sub(jiff::Span::new().days(1));
        let old_day = today.saturating_sub(jiff::Span::new().days(3));
        let mk = |kind: &str, usd: f64| Line {
            kind: kind.into(),
            service: "openai".into(),
            model: "test".into(),
            count: 1,
            usd,
            ..Default::default()
        };
        b.record_at(mk("llm", 0.50), old_day, 10);
        b.record_at(mk("stt", 0.20), yesterday, 18);
        b.record_at(mk("stt", 0.01), today, 9);
        b.record_at(mk("llm", 0.03), today, 14);
        b.record_at(mk("tts", 0.02), today, 14);
        b.record_at(mk("llm", 0.04), today, 22);

        let r = b.report("today");
        assert!(r.now_hour.is_some());
        assert_eq!(r.hours.len(), 3);
        assert_eq!(r.hours[0].hour, 9);
        assert!((r.hours[0].usd - 0.01).abs() < 1e-9);
        assert_eq!(r.hours[1].hour, 14);
        assert!((r.hours[1].usd - 0.05).abs() < 1e-9);
        assert!((r.hours[1].by_kind["llm"] - 0.03).abs() < 1e-9);
        assert!((r.hours[1].by_kind["tts"] - 0.02).abs() < 1e-9);
        assert_eq!(r.hours[2].hour, 22);
        assert!((r.hours[2].usd - 0.04).abs() < 1e-9);

        // За 7 дней почасовой разбивки нет; старые часы (>1 дня назад) очищены.
        let week = b.report("7d");
        assert!(week.hours.is_empty());
        assert!(week.now_hour.is_none());
        let l = b.ledger.lock().unwrap();
        assert!(!l.hours.keys().any(|k| k.starts_with(&old_day.to_string())));
        assert!(l.hours.keys().any(|k| k.starts_with(&yesterday.to_string())));

        // Обратная совместимость: старый spend-ledger.json без поля hours читается без ошибок.
        let legacy: Ledger = serde_json::from_str(r#"{"days":{}}"#).unwrap();
        assert!(legacy.hours.is_empty());
    }

    #[test]
    fn disabled_never_blocks() {
        let b = Budget::new(StateDir::memory(), BudgetSection::default(), TimeZone::UTC);
        b.charge(100.0);
        assert_eq!(b.exceeded(), None);
    }
}
