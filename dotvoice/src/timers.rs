//! Таймеры и будильники: живут в dotvoice, переживают перезапуск
//! (state_dir/timers.json), звонят событием Ring на колонку.

use crate::runtime::DeviceEvent;
use crate::state::StateDir;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, RwLock};
use std::time::Duration;
use tokio::sync::{Notify, broadcast};

const FILE: &str = "timers.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Timer,
    Alarm,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Timer => "timer",
            Kind::Alarm => "alarm",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Timer {
    pub id: u64,
    pub kind: Kind,
    /// Unix-время срабатывания, секунды.
    pub due: i64,
    pub label: String,
    /// Пусто = все колонки.
    pub device_id: String,
    pub daily: bool,
    pub hour: u8,
    pub minute: u8,
    /// Дни недели будильника: бит 0 — понедельник … бит 6 — воскресенье.
    /// 0 — один раз. 127 — каждый день (тогда и `daily`).
    #[serde(default)]
    pub days: u8,
    /// Выключенный будильник хранится, но не звонит.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Мелодия звонка (`notice::TONES`), пусто — по умолчанию.
    #[serde(default)]
    pub tone: String,
    /// Пропустить звонок в этот момент (unix, с): «отмени будильник» у
    /// повторяющегося снимает только ближайший звонок, как в телефонах.
    #[serde(default)]
    pub skip: i64,
}

fn yes() -> bool {
    true
}

/// Каждый день.
pub const EVERY_DAY: u8 = 0x7f;

/// Что можно поменять у будильника со страницы. None — не трогать.
#[derive(Debug, Default, Clone, Deserialize)]
pub struct AlarmPatch {
    pub hour: Option<u8>,
    pub minute: Option<u8>,
    pub days: Option<u8>,
    pub label: Option<String>,
    pub tone: Option<String>,
    pub enabled: Option<bool>,
}

impl Timer {
    fn repeats(&self) -> bool {
        self.days & EVERY_DAY != 0
    }

    /// Ближайший срабатывание после `after`.
    fn next(&self, tz: &TimeZone, after: i64) -> i64 {
        let n = next_alarm(tz, self.hour, self.minute, self.days, after);
        if self.skip != 0 && n == self.skip {
            next_alarm(tz, self.hour, self.minute, self.days, n)
        } else {
            n
        }
    }
}

/// Что отменено голосом (`Timers::cancel_voice`).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct VoiceCancel {
    /// Убрано таймеров.
    pub timers: usize,
    /// Будильников выключено целиком.
    pub alarms_off: usize,
    /// Выключен ближайший разовый будильник.
    pub once: Option<(u8, u8)>,
    /// У повторяющегося будильника пропущен ближайший звонок.
    pub skipped: Option<(u8, u8)>,
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    next_id: u64,
    items: Vec<Timer>,
}

pub struct Timers {
    state: StateDir,
    tz: RwLock<TimeZone>,
    inner: Mutex<Store>,
    changed: Notify,
    /// При старте нашёлся будильник, проспанный выключенной колонкой.
    missed: std::sync::atomic::AtomicBool,
}

pub fn now() -> i64 {
    Timestamp::now().as_second()
}

impl Timers {
    pub fn new(state: StateDir, tz: TimeZone, grace_s: i64) -> Self {
        let mut store: Store = state.load(FILE);
        let n = now();
        let before = store.items.len();
        let tz2 = tz.clone();
        let mut missed = false;
        store.items.retain_mut(|t| {
            // Старый файл: daily без дней недели.
            if t.daily && t.days == 0 {
                t.days = EVERY_DAY;
            }
            if t.due >= n - grace_s {
                return true;
            }
            if t.kind == Kind::Alarm {
                // Включённый, проспанный за последние сутки: показать «пропущенный».
                if t.enabled && t.due >= n - 86_400 {
                    missed = true;
                }
                // Разовый, проспанный выключенной колонкой: выключить, но не терять.
                if !t.repeats() {
                    t.enabled = false;
                }
                t.due = t.next(&tz2, n);
                return true;
            }
            false
        });
        if store.items.len() != before {
            tracing::info!(
                dropped = before - store.items.len(),
                "{}",
                crate::tr!(
                    "таймеры: просроченные убраны",
                    "timers: expired ones removed"
                )
            );
        }
        let t = Self {
            state,
            tz: RwLock::new(tz),
            inner: Mutex::new(store),
            changed: Notify::new(),
            missed: std::sync::atomic::AtomicBool::new(missed),
        };
        t.save();
        t
    }

    fn save(&self) {
        let s = self.inner.lock().unwrap();
        self.state.save(FILE, &*s);
    }

    fn push(&self, mut t: Timer) -> Timer {
        {
            let mut s = self.inner.lock().unwrap();
            s.next_id += 1;
            t.id = s.next_id;
            s.items.push(t.clone());
            s.items.sort_by_key(|t| t.due);
        }
        self.save();
        self.changed.notify_one();
        t
    }

    pub fn add_timer(&self, secs: u64, label: &str, device_id: &str) -> Timer {
        // Не дольше недели: огромное число переполнило бы now() + secs,
        // и таймер прозвенел бы сразу.
        let secs = secs.clamp(1, 7 * 86_400);
        self.push(Timer {
            id: 0,
            kind: Kind::Timer,
            due: now() + secs as i64,
            label: label.to_string(),
            device_id: device_id.to_string(),
            daily: false,
            hour: 0,
            minute: 0,
            days: 0,
            enabled: true,
            tone: String::new(),
            skip: 0,
        })
    }

    /// Будильник голосом: «разбуди в 7», «каждый день в 7». Такой же
    /// (время и повтор) уже есть, пусть выключенный — включить его, а не
    /// плодить копии.
    pub fn add_alarm(&self, hour: u8, minute: u8, daily: bool, device_id: &str) -> Timer {
        let days = if daily { EVERY_DAY } else { 0 };
        let same = self.inner.lock().unwrap().items.iter().find_map(|t| {
            (t.kind == Kind::Alarm && t.hour == hour && t.minute == minute && t.days == days)
                .then_some(t.id)
        });
        if let Some(id) = same
            && let Some(t) = self.update_alarm(
                id,
                AlarmPatch {
                    enabled: Some(true),
                    ..Default::default()
                },
            )
        {
            return t;
        }
        self.add_alarm_full(hour, minute, days, "", "", device_id)
    }

    /// Будильник со страницы: название, дни недели, мелодия.
    pub fn add_alarm_full(
        &self,
        hour: u8,
        minute: u8,
        days: u8,
        label: &str,
        tone: &str,
        device_id: &str,
    ) -> Timer {
        let tz = self.tz();
        let days = days & EVERY_DAY;
        self.push(Timer {
            id: 0,
            kind: Kind::Alarm,
            due: next_alarm(&tz, hour, minute, days, now()),
            label: label.to_string(),
            device_id: device_id.to_string(),
            daily: days == EVERY_DAY,
            hour,
            minute,
            days,
            enabled: true,
            tone: tone.to_string(),
            skip: 0,
        })
    }

    /// Поменять будильник. None — нет такого будильника.
    pub fn update_alarm(&self, id: u64, p: AlarmPatch) -> Option<Timer> {
        let tz = self.tz();
        let t = {
            let mut s = self.inner.lock().unwrap();
            let t = s
                .items
                .iter_mut()
                .find(|t| t.id == id && t.kind == Kind::Alarm)?;
            if let Some(h) = p.hour.filter(|h| *h < 24) {
                t.hour = h;
            }
            if let Some(m) = p.minute.filter(|m| *m < 60) {
                t.minute = m;
            }
            if let Some(d) = p.days {
                t.days = d & EVERY_DAY;
                t.daily = t.days == EVERY_DAY;
            }
            if let Some(l) = p.label {
                t.label = l;
            }
            if let Some(x) = p.tone {
                t.tone = x;
            }
            if let Some(e) = p.enabled {
                t.enabled = e;
            }
            // Любая правка будильника отменяет пропуск ближайшего звонка.
            t.skip = 0;
            t.due = t.next(&tz, now());
            let t = t.clone();
            s.items.sort_by_key(|t| t.due);
            t
        };
        self.save();
        self.changed.notify_one();
        Some(t)
    }

    /// Голосом «отмени таймер/будильник», как в телефонах:
    /// - таймеры убираются;
    /// - без уточнений из будильников снимается только ближайший: разовый
    ///   выключается, у повторяющегося пропускается один звонок;
    /// - `at` (назван будильник по времени) или `all` — выключаются целиком
    ///   (настроенные на странице не пропадают, их можно включить);
    /// - `kind` None без `all`: идущие таймеры, а если их нет — будильник.
    pub fn cancel_voice(&self, kind: Option<Kind>, all: bool, at: Option<(u8, u8)>) -> VoiceCancel {
        let tz = self.tz();
        let n = now();
        let mut r = VoiceCancel::default();
        {
            let mut s = self.inner.lock().unwrap();
            let has_timers = s.items.iter().any(|t| t.kind == Kind::Timer);
            let (timers, alarms) = match kind {
                Some(Kind::Timer) => (true, false),
                Some(Kind::Alarm) => (false, true),
                None if all || at.is_some() => (at.is_none(), true),
                None => (has_timers, !has_timers),
            };
            if timers {
                let before = s.items.len();
                s.items.retain(|t| t.kind != Kind::Timer);
                r.timers = before - s.items.len();
            }
            if alarms {
                let on = |t: &Timer| t.kind == Kind::Alarm && t.enabled;
                if all || at.is_some() {
                    for t in s.items.iter_mut().filter(|t| on(t)) {
                        if at.is_none_or(|(h, m)| t.hour == h && t.minute == m) {
                            t.enabled = false;
                            r.alarms_off += 1;
                        }
                    }
                } else if let Some(t) = s.items.iter_mut().filter(|t| on(t)).min_by_key(|t| t.due) {
                    if t.repeats() {
                        t.skip = t.due;
                        t.due = t.next(&tz, n);
                        r.skipped = Some((t.hour, t.minute));
                    } else {
                        t.enabled = false;
                        r.once = Some((t.hour, t.minute));
                    }
                }
            }
            s.items.sort_by_key(|t| t.due);
        }
        if r != VoiceCancel::default() {
            self.save();
            self.changed.notify_one();
        }
        r
    }

    /// Убрать все (или только этой колонки). Вернуть сколько убрано.
    pub fn cancel_all(&self, kind: Option<Kind>) -> usize {
        let n = {
            let mut s = self.inner.lock().unwrap();
            let before = s.items.len();
            s.items.retain(|t| kind.is_some_and(|k| t.kind != k));
            before - s.items.len()
        };
        if n > 0 {
            self.save();
            self.changed.notify_one();
        }
        n
    }

    /// Убрать один по id. true, если был.
    pub fn cancel(&self, id: u64) -> bool {
        let found = {
            let mut s = self.inner.lock().unwrap();
            let before = s.items.len();
            s.items.retain(|t| t.id != id);
            before != s.items.len()
        };
        if found {
            self.save();
            self.changed.notify_one();
        }
        found
    }

    /// Был ли будильник проспан, пока колонка была выключена (один раз).
    pub fn take_missed(&self) -> bool {
        self.missed.swap(false, std::sync::atomic::Ordering::SeqCst)
    }

    pub fn list(&self) -> Vec<Timer> {
        self.inner.lock().unwrap().items.clone()
    }

    pub fn tz(&self) -> TimeZone {
        self.tz.read().unwrap().clone()
    }

    /// Сменить часовой пояс на лету и пересчитать время ближайших будильников.
    pub fn set_tz(&self, tz: TimeZone) {
        *self.tz.write().unwrap() = tz.clone();
        let n = now();
        let mut changed = false;
        {
            let mut s = self.inner.lock().unwrap();
            for t in &mut s.items {
                if t.kind == Kind::Alarm {
                    let due = t.next(&tz, n);
                    if t.due != due {
                        t.due = due;
                        changed = true;
                    }
                }
            }
            if changed {
                s.items.sort_by_key(|t| t.due);
            }
        }
        if changed {
            self.save();
        }
        self.changed.notify_one();
    }

    /// Разбудить планировщик после перевода системных часов; при крупном скачке
    /// (например с 2010 на 2026) пересчитать просроченные/далёкие будильники.
    pub fn on_clock_step(&self, delta_ms: i64) {
        // Таймер — это «через N минут». Поставленный до синхронизации (часы
        // 2010 г.) после перевода оказался бы в прошлом и зазвенел сразу:
        // сдвигаем его на тот же скачок. Таймеры из timers.json, записанные
        // при верных часах, после перевода и так правдоподобны — их не трогаем.
        let shift = delta_ms.div_euclid(1000);
        if shift != 0 {
            let n = now();
            let sane = |d: i64| d >= n - 60 && d <= n + 7 * 86_400 + 60;
            let mut s = self.inner.lock().unwrap();
            let mut moved = false;
            for t in s.items.iter_mut().filter(|t| t.kind == Kind::Timer) {
                let shifted = t.due.saturating_add(shift);
                if !sane(t.due) && sane(shifted) {
                    t.due = shifted;
                    moved = true;
                }
            }
            if moved {
                s.items.sort_by_key(|t| t.due);
                drop(s);
                self.save();
            }
        }
        if delta_ms.abs() >= 60_000 {
            let tz = self.tz();
            let n = now();
            let mut changed = false;
            {
                let mut s = self.inner.lock().unwrap();
                for t in &mut s.items {
                    if t.kind == Kind::Alarm && (t.due < n - 3600 || t.due > n + 8 * 86_400) {
                        t.due = t.next(&tz, n);
                        changed = true;
                    }
                }
                if changed {
                    s.items.sort_by_key(|t| t.due);
                }
            }
            if changed {
                self.save();
            }
        }
        self.changed.notify_one();
    }

    /// Снять сработавшие: разовые удалить, ежедневные перенести на завтра.
    fn take_due(&self, at: i64) -> Vec<Timer> {
        let mut fired = vec![];
        {
            let mut s = self.inner.lock().unwrap();
            let tz = self.tz();
            s.items.retain_mut(|t| {
                if t.due > at {
                    return true;
                }
                if t.kind == Kind::Timer {
                    fired.push(t.clone());
                    return false;
                }
                if t.enabled {
                    fired.push(t.clone());
                }
                t.due = t.next(&tz, at + 1);
                if !t.repeats() {
                    // Разовый: прозвенел и выключился, но остаётся в списке.
                    t.enabled = false;
                }
                true
            });
            s.items.sort_by_key(|t| t.due);
        }
        if !fired.is_empty() {
            self.save();
        }
        fired
    }

    fn next_due(&self) -> Option<i64> {
        self.inner
            .lock()
            .unwrap()
            .items
            .iter()
            .find(|t| t.enabled)
            .map(|t| t.due)
    }

    /// Планировщик: ждёт ближайший срок и шлёт Ring.
    pub async fn run(
        self: std::sync::Arc<Self>,
        events: broadcast::Sender<DeviceEvent>,
        alarm_volume: Option<f32>,
    ) {
        loop {
            let wait = match self.next_due() {
                Some(d) => Duration::from_secs((d - now()).clamp(0, 3600) as u64),
                None => Duration::from_secs(3600),
            };
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = self.changed.notified() => continue,
            }
            for t in self.take_due(now()) {
                tracing::info!(
                    id = t.id,
                    kind = t.kind.as_str(),
                    "{}",
                    crate::tr!("таймер сработал", "timer fired")
                );
                let _ = events.send(DeviceEvent::Ring {
                    device_id: t.device_id.clone(),
                    kind: t.kind.as_str().into(),
                    label: t.label.clone(),
                    volume: (t.kind == Kind::Alarm).then_some(alarm_volume).flatten(),
                    tone: t.tone.clone(),
                });
            }
        }
    }
}

/// Ближайший момент hh:mm в поясе tz строго позже `after`.
pub fn next_at(tz: &TimeZone, hour: u8, minute: u8, after: i64) -> i64 {
    let after_ts = Timestamp::from_second(after).unwrap_or_else(|_| Timestamp::now());
    let today = after_ts.to_zoned_datetime(tz.clone()).date();
    for day in [today, today.tomorrow().unwrap_or(today)] {
        if let Ok(z) = day
            .at(hour as i8, minute as i8, 0, 0)
            .to_zoned_datetime(tz.clone())
        {
            let s = z.timestamp().as_second();
            if s > after {
                return s;
            }
        }
    }
    after + 86_400
}

/// Ближайший момент hh:mm строго позже `after` в один из дней `days`
/// (бит 0 — понедельник). days = 0 — любой день (разовый).
pub fn next_alarm(tz: &TimeZone, hour: u8, minute: u8, days: u8, after: i64) -> i64 {
    let days = days & EVERY_DAY;
    if days == 0 || days == EVERY_DAY {
        return next_at(tz, hour, minute, after);
    }
    let after_ts = Timestamp::from_second(after).unwrap_or_else(|_| Timestamp::now());
    let mut day = after_ts.to_zoned_datetime(tz.clone()).date();
    for _ in 0..8 {
        let wd = day.weekday().to_monday_zero_offset() as u8;
        if days & (1 << wd) != 0
            && let Ok(z) = day
                .at(hour as i8, minute as i8, 0, 0)
                .to_zoned_datetime(tz.clone())
        {
            let s = z.timestamp().as_second();
            if s > after {
                return s;
            }
        }
        day = day.tomorrow().unwrap_or(day);
    }
    after + 7 * 86_400
}

/// «пн, ср», «будни», «каждый день», «один раз».
pub fn describe_days(days: u8) -> String {
    const N: [&str; 7] = ["пн", "вт", "ср", "чт", "пт", "сб", "вс"];
    match days & EVERY_DAY {
        0 => "один раз".into(),
        EVERY_DAY => "каждый день".into(),
        0x1f => "по будням".into(),
        0x60 => "по выходным".into(),
        d => (0..7)
            .filter(|i| d & (1 << i) != 0)
            .map(|i| N[i])
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// «5 минут 30 секунд» / «5 minutes 30 seconds».
pub fn describe_secs(secs: i64, lang: &str) -> String {
    let secs = secs.max(0);
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    let mut parts = vec![];
    if lang == "en" {
        let f = |n: i64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        if h > 0 {
            parts.push(f(h, "hour", "hours"));
        }
        if m > 0 {
            parts.push(f(m, "minute", "minutes"));
        }
        if s > 0 && h == 0 {
            parts.push(f(s, "second", "seconds"));
        }
    } else {
        let f = |n: i64, forms: [&str; 3]| format!("{n} {}", ru_plural(n, forms));
        if h > 0 {
            parts.push(f(h, ["час", "часа", "часов"]));
        }
        if m > 0 {
            parts.push(f(m, ["минута", "минуты", "минут"]));
        }
        if s > 0 && h == 0 {
            parts.push(f(s, ["секунда", "секунды", "секунд"]));
        }
    }
    if parts.is_empty() {
        return if lang == "en" {
            "0 seconds".into()
        } else {
            "0 секунд".into()
        };
    }
    parts.join(" ")
}

pub fn ru_plural(n: i64, forms: [&str; 3]) -> &str {
    let n = n.abs();
    if n % 10 == 1 && n % 100 != 11 {
        forms[0]
    } else if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) {
        forms[1]
    } else {
        forms[2]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_step_keeps_timer_remaining_but_not_saved_ones() {
        let t = Timers::new(StateDir::memory(), TimeZone::UTC, 60);
        let n = now();
        let year = 365 * 86_400i64;
        // Таймер, поставленный при часах на год назад: due = (n - year) + 300.
        // Таймер из файла с верным абсолютным сроком: n + 600.
        {
            let mut s = t.inner.lock().unwrap();
            for (id, due) in [(1, n - year + 300), (2, n + 600)] {
                s.items.push(Timer {
                    id,
                    kind: Kind::Timer,
                    due,
                    label: String::new(),
                    device_id: String::new(),
                    daily: false,
                    hour: 0,
                    minute: 0,
                    days: 0,
                    enabled: true,
                    tone: String::new(),
                    skip: 0,
                });
            }
        }
        t.on_clock_step(year * 1000);
        let l = t.list();
        let due = |id| l.iter().find(|x| x.id == id).unwrap().due;
        assert_eq!(due(1), n + 300);
        assert_eq!(due(2), n + 600);
    }

    #[test]
    fn next_alarm_rolls_over() {
        let tz = TimeZone::get("America/Los_Angeles").unwrap();
        // 2026-12-02 10:00 PST = 18:00 UTC
        let base = 1_796_234_400; // 2026-12-02T18:00:00Z
        let at7 = next_at(&tz, 7, 0, base);
        assert_eq!(at7 - base, 21 * 3600, "завтра в 7:00");
        let at11 = next_at(&tz, 11, 0, base);
        assert_eq!(at11 - base, 3600, "сегодня в 11:00");
    }

    #[test]
    fn weekday_alarms() {
        let tz = TimeZone::UTC;
        // 2026-12-02 — среда, 18:00 UTC.
        let base = 1_796_234_400;
        let mon = 1;
        let wed = 1 << 2;
        let sat = 1 << 5;
        // Среда 07:00 уже прошла -> следующая среда.
        assert_eq!(next_alarm(&tz, 7, 0, wed, base) - base, 7 * 86_400 - 11 * 3600);
        // Среда 19:00 — сегодня.
        assert_eq!(next_alarm(&tz, 19, 0, wed, base) - base, 3600);
        // Пн или сб в 08:00 -> суббота.
        assert_eq!(next_alarm(&tz, 8, 0, mon | sat, base) - base, 2 * 86_400 + 14 * 3600);
        assert_eq!(describe_days(0x1f), "по будням");
        assert_eq!(describe_days(mon | wed), "пн, ср");
    }

    #[test]
    fn alarms_toggle_fire_and_survive_restart() {
        let dir = std::env::temp_dir().join(format!("dv-alarms-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let st = StateDir::new(&dir).unwrap();
        let tz = TimeZone::UTC;
        let t = Timers::new(st.clone(), tz.clone(), 600);
        let a = t.add_alarm_full(6, 30, 0x1f, "Работа", "chime", "");
        let b = t.add_alarm_full(9, 0, 0, "Разово", "", "");
        let off = t
            .update_alarm(
                a.id,
                AlarmPatch {
                    enabled: Some(false),
                    hour: Some(7),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(!off.enabled);
        assert_eq!(off.hour, 7);
        // Выключенный не звонит; разовый прозвенел и выключился, но остался.
        let fired = t.take_due(b.due);
        assert_eq!(fired.iter().map(|x| x.id).collect::<Vec<_>>(), [b.id]);
        let l = t.list();
        assert_eq!(l.len(), 2);
        assert!(l.iter().all(|x| !x.enabled));
        assert_eq!(t.next_due(), None);
        drop(t);
        let t2 = Timers::new(st, tz, 600);
        let l = t2.list();
        assert_eq!(l.len(), 2, "выключенные переживают перезапуск");
        let a2 = l.iter().find(|x| x.id == a.id).unwrap();
        assert_eq!((a2.label.as_str(), a2.tone.as_str(), a2.days), ("Работа", "chime", 0x1f));
        // Голос: «разбуди в 9» включает тот же разовый, а не делает копию.
        let again = t2.add_alarm(9, 0, false, "");
        assert_eq!(again.id, b.id);
        assert!(again.enabled);
        assert_eq!(t2.list().len(), 2);
        // «Отмени будильники» голосом: выключить, не удалять.
        t2.add_timer(60, "", "");
        let r = t2.cancel_voice(None, true, None);
        assert_eq!((r.timers, r.alarms_off), (1, 1));
        assert_eq!(t2.list().len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn old_daily_file_reads_as_every_day() {
        let v: Timer = serde_json::from_str(
            r#"{"id":2,"kind":"alarm","due":1796752800,"label":"","device_id":"","daily":true,"hour":10,"minute":0}"#,
        )
        .unwrap();
        assert!(v.enabled);
        assert_eq!(v.days, 0);
        let dir = std::env::temp_dir().join(format!("dv-alarms-old-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let st = StateDir::new(&dir).unwrap();
        st.save(FILE, &serde_json::json!({"next_id": 2, "items": [v]}));
        let t = Timers::new(st, TimeZone::UTC, 600);
        assert_eq!(t.list()[0].days, EVERY_DAY);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn huge_timer_does_not_ring_at_once() {
        let t = Timers::new(StateDir::memory(), TimeZone::UTC, 600);
        let x = t.add_timer(u64::MAX, "", "");
        assert!(x.due > now() + 6 * 86_400, "{}", x.due - now());
    }

    #[test]
    fn describe() {
        assert_eq!(describe_secs(330, "ru"), "5 минут 30 секунд");
        assert_eq!(describe_secs(3660, "ru"), "1 час 1 минута");
        assert_eq!(describe_secs(62, "en"), "1 minute 2 seconds");
        assert_eq!(ru_plural(22, ["минута", "минуты", "минут"]), "минуты");
        assert_eq!(ru_plural(12, ["минута", "минуты", "минут"]), "минут");
    }

    #[test]
    fn survives_restart() {
        let dir = std::env::temp_dir().join(format!("dv-timers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let st = StateDir::new(&dir).unwrap();
        let tz = TimeZone::UTC;
        let t = Timers::new(st.clone(), tz.clone(), 600);
        t.add_timer(300, "паста", "dot1");
        t.add_alarm(7, 0, true, "");
        drop(t);
        let t2 = Timers::new(st, tz, 600);
        let l = t2.list();
        assert_eq!(l.len(), 2);
        assert!(l.iter().any(|x| x.label == "паста"));
        assert_eq!(t2.cancel_all(Some(Kind::Timer)), 1);
        assert_eq!(t2.list().len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn voice_cancel_like_phones() {
        let t = Timers::new(StateDir::memory(), TimeZone::UTC, 60);
        let n = now();
        let at = |secs: i64| {
            let z = Timestamp::from_second(n + secs).unwrap().to_zoned_datetime(TimeZone::UTC);
            (z.hour() as u8, z.minute() as u8)
        };
        // Будни-будильник через 2 ч и разовый через 5 ч, таймер на 10 мин.
        let (h1, m1) = at(2 * 3600);
        let (h2, m2) = at(5 * 3600);
        let weekly = t.add_alarm_full(h1, m1, EVERY_DAY, "", "", "");
        let once = t.add_alarm_full(h2, m2, 0, "", "", "");
        t.add_timer(600, "", "");
        // Просто «отмени»: идут таймеры — только они.
        let r = t.cancel_voice(None, false, None);
        assert_eq!((r.timers, r.once, r.skipped), (1, None, None));
        // «Отмени будильник»: ближайший повторяющийся пропускает один звонок.
        let r = t.cancel_voice(Some(Kind::Alarm), false, None);
        assert_eq!(r.skipped, Some((h1, m1)));
        let w = t.list().into_iter().find(|x| x.id == weekly.id).unwrap();
        assert!(w.enabled);
        assert_eq!(w.due, weekly.due + 86_400, "следующий звонок — через сутки");
        // Пропуск переживает пересчёт (смена пояса, перезапуск).
        t.set_tz(TimeZone::UTC);
        assert_eq!(t.list().iter().find(|x| x.id == weekly.id).unwrap().due, weekly.due + 86_400);
        // Ещё раз: теперь ближайший — разовый, он выключается.
        let r = t.cancel_voice(Some(Kind::Alarm), false, None);
        assert_eq!(r.once, Some((h2, m2)));
        assert!(!t.list().iter().find(|x| x.id == once.id).unwrap().enabled);
        // Правка со страницы снимает пропуск.
        t.update_alarm(weekly.id, AlarmPatch::default());
        assert_eq!(t.list().iter().find(|x| x.id == weekly.id).unwrap().due, weekly.due);
        // Назван по времени — выключается целиком.
        let r = t.cancel_voice(Some(Kind::Alarm), false, Some((h1, m1)));
        assert_eq!(r.alarms_off, 1);
        assert!(t.list().iter().all(|x| !x.enabled));
        assert_eq!(t.cancel_voice(Some(Kind::Alarm), false, None), VoiceCancel::default());
    }

    #[test]
    fn alarm_slept_through_while_off_is_missed() {
        let dir = std::env::temp_dir().join(format!("dv-missed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let st = StateDir::new(&dir).unwrap();
        let t = Timers::new(st.clone(), TimeZone::UTC, 60);
        let a = t.add_alarm_full(7, 0, 0, "", "", "");
        {
            let mut s = t.inner.lock().unwrap();
            s.items[0].due = now() - 2 * 3600;
        }
        t.save();
        drop(t);
        let t2 = Timers::new(st, TimeZone::UTC, 60);
        assert!(t2.take_missed(), "проспанный не замечен");
        assert!(!t2.take_missed(), "сообщается один раз");
        assert!(!t2.list().iter().find(|x| x.id == a.id).unwrap().enabled);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
