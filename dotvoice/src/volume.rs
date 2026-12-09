//! Громкость: одна шкала и один закон для голоса, страницы, кнопок, ночи и будильника.
//!
//! Шкала хранится как 0..1 (на странице и в голосе 0..10). Уровень Echo 0..127 —
//! программная громкость EchoMuse 2.20: 0,5 дБ на ступень, 127 — максимум, 0 — тишина.
//! Закон «шкала → дБ» кусочно-линейный в децибелах, как кривая громкости медиа
//! в Android (AOSP default_volume_tables: 1 % → −58 дБ, 20 % → −40, 60 % → −17,
//! 100 % → 0). Низ шкалы крутой, верх пологий: каждая ступень сверху около 4 дБ,
//! снизу больше, а «1» — около −48 дБ, ниже кнопочного порога Echo (57 = −35 дБ).
//! Подробности: docs/VOLUME.md.

use std::time::{Duration, Instant};

/// Максимум уровня Echo (единичное усиление).
pub const LEVEL_MAX: u8 = 127;
/// Нижняя граница, по которой ходят кнопки корпуса (EchoMuse volumeButtonFloor).
pub const BUTTON_FLOOR: u8 = 57;
/// Шаг кнопки корпуса: 2 уровня = 1 дБ.
pub const BUTTON_STEP: u8 = 2;

/// Точки закона: (шкала 0..1, дБ относительно уровня 127).
const CURVE: [(f32, f32); 5] = [
    (0.01, -58.0),
    (0.10, -48.0),
    (0.20, -40.0),
    (0.60, -17.0),
    (1.00, 0.0),
];

/// Шкала 0..1 → дБ относительно максимума; None — тишина.
pub fn scale_to_db(v: f32) -> Option<f32> {
    if !(v > 0.0) {
        return None;
    }
    let v = v.clamp(CURVE[0].0, 1.0);
    for w in CURVE.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        if v <= x1 {
            return Some(y0 + (y1 - y0) * (v - x0) / (x1 - x0));
        }
    }
    Some(0.0)
}

/// дБ → шкала 0..1 (обратный закон), с точностью до 0,01.
pub fn db_to_scale(db: f32) -> f32 {
    let db = db.clamp(CURVE[0].1, 0.0);
    for w in CURVE.windows(2) {
        let ((x0, y0), (x1, y1)) = (w[0], w[1]);
        if db <= y1 {
            let v = x0 + (x1 - x0) * (db - y0) / (y1 - y0);
            return (v * 100.0).round() / 100.0;
        }
    }
    1.0
}

/// Шкала 0..1 → уровень Echo 0..127.
pub fn scale_to_level(v: f32) -> u8 {
    match scale_to_db(v) {
        None => 0,
        Some(db) => (LEVEL_MAX as f32 + 2.0 * db).round().clamp(1.0, LEVEL_MAX as f32) as u8,
    }
}

/// Уровень Echo → дБ относительно максимума; None — тишина.
pub fn level_to_db(level: u8) -> Option<f32> {
    (level > 0).then(|| (level.min(LEVEL_MAX) as f32 - LEVEL_MAX as f32) / 2.0)
}

/// Уровень Echo → шкала 0..1.
pub fn level_to_scale(level: u8) -> f32 {
    level_to_db(level).map(db_to_scale).unwrap_or(0.0)
}

/// Закон EchoMuse до 08.12.2026 (em_volume.ha_volume_to_device): нужен только чтобы
/// перевести старый volume.json в новую шкалу без скачка громкости.
pub fn legacy_scale_to_level(v: f32) -> u8 {
    let pct = (v.clamp(0.0, 1.0) * 100.0).round() as i32;
    if pct <= 0 {
        return 0;
    }
    if pct >= 100 {
        return LEVEL_MAX;
    }
    let idx = (((pct - 1) as f32) / 99.0 * 35.0 + 0.5).floor() as i32;
    (57 + idx * 2).min(127) as u8
}

/// Файлы состояния: новая шкала и старая.
pub const STATE_FILE: &str = "volume-v2.json";
pub const LEGACY_FILE: &str = "volume.json";

/// Последняя громкость (шкала 0..1). Старый volume.json переводится по уровню Echo:
/// звучит так же, как до обновления.
pub fn load(state: &crate::state::StateDir) -> Option<f32> {
    if let Some(v) = state
        .load::<Option<f32>>(STATE_FILE)
        .filter(|v| (0.0..=1.0).contains(v))
    {
        return Some(v);
    }
    state
        .load::<Option<f32>>(LEGACY_FILE)
        .filter(|v| (0.0..=1.0).contains(v))
        .map(|v| level_to_scale(legacy_scale_to_level(v)))
}

pub fn save(state: &crate::state::StateDir, v: f32) {
    state.save(STATE_FILE, &Some(v));
}

/// Кнопки корпуса ниже порога Echo. EchoMuse из любого уровня ниже 57 по любой кнопке
/// прыгает на 57: «тише» на тихой громкости делает громче. Направление по одному
/// событию не узнать, поэтому смотрим на следующее нажатие: 57 → 55 сразу после прыжка
/// значит, что обе кнопки были «тише», и громкость ставится ниже прежней.
#[derive(Default, Debug)]
pub struct ButtonTracker {
    /// Прыжок снизу на порог: (уровень до прыжка, когда).
    jump: Option<(u8, Instant)>,
    /// Последнее распознанное «тише» ниже порога.
    down_at: Option<Instant>,
}

/// Окно, в котором нажатия считаются одной серией.
pub const SERIES: Duration = Duration::from_secs(4);

/// Что сделать с громкостью после нажатия кнопки.
#[derive(Debug, PartialEq)]
pub enum ButtonVerdict {
    /// Принять уровень, который сообщила Echo.
    Accept,
    /// Поставить этот уровень вместо сообщённого.
    Set(u8),
}

/// Уровень на «тише» ниже порога: −2 дБ, но не тише минимума шкалы.
fn quieter(level: u8, presses: u8) -> u8 {
    let min = scale_to_level(0.01);
    level.saturating_sub(4 * presses).max(min).min(BUTTON_FLOOR - BUTTON_STEP)
}

impl ButtonTracker {
    /// prev — уровень до нажатия, new — уровень, который сообщила Echo.
    pub fn on_press(&mut self, prev: u8, new: u8, now: Instant) -> ButtonVerdict {
        let recent = |t: Option<Instant>| t.is_some_and(|t| now.duration_since(t) < SERIES);
        if prev > 0 && prev < BUTTON_FLOOR && new == BUTTON_FLOOR {
            if recent(self.down_at) {
                // Серия «тише» продолжается.
                self.down_at = Some(now);
                return ButtonVerdict::Set(quieter(prev, 1));
            }
            self.jump = Some((prev, now));
            return ButtonVerdict::Accept;
        }
        if let Some((from, at)) = self.jump.take()
            && now.duration_since(at) < SERIES
            && prev == BUTTON_FLOOR
            && new == BUTTON_FLOOR - BUTTON_STEP
        {
            // Прыжок на порог был тоже «тише»: два нажатия вниз от прежнего уровня.
            self.down_at = Some(now);
            return ButtonVerdict::Set(quieter(from, 2));
        }
        if new < prev {
            self.down_at = Some(now);
        } else {
            self.down_at = None;
        }
        ButtonVerdict::Accept
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ends_and_anchors() {
        assert_eq!(scale_to_level(0.0), 0);
        assert_eq!(scale_to_level(1.0), 127);
        assert_eq!(scale_to_level(0.01), 11); // −58 дБ
        assert_eq!(scale_to_level(0.1), 31); // −48 дБ
        assert_eq!(scale_to_level(0.2), 47); // −40 дБ
        assert_eq!(scale_to_level(0.6), 93); // −17 дБ
        assert_eq!(level_to_scale(0), 0.0);
        assert_eq!(level_to_scale(127), 1.0);
    }

    #[test]
    fn floor_is_far_below_button_floor() {
        // «1» на шкале 0..10 минимум на 12 дБ тише кнопочного порога Echo.
        let one = scale_to_db(0.1).unwrap();
        let floor = level_to_db(BUTTON_FLOOR).unwrap();
        assert!(one <= floor - 12.0, "{one} vs {floor}");
    }

    #[test]
    fn monotonic_and_steps_sane() {
        // Каждые 0,1 шкалы (единица на странице) — от 3 до 10 дБ, тише — всегда тише.
        let mut prev = scale_to_db(0.1).unwrap();
        for i in 2..=10 {
            let db = scale_to_db(i as f32 / 10.0).unwrap();
            let step = db - prev;
            assert!((3.0..=10.0).contains(&step), "{i}: {step}");
            prev = db;
        }
        let mut last = 0u8;
        for i in 1..=100 {
            let l = scale_to_level(i as f32 / 100.0);
            assert!(l >= last, "{i}");
            last = l;
        }
    }

    #[test]
    fn round_trip_within_quantisation() {
        for i in 1..=100 {
            let v = i as f32 / 100.0;
            let back = level_to_scale(scale_to_level(v));
            assert!((back - v).abs() <= 0.011, "{v} -> {back}");
        }
    }

    #[test]
    fn legacy_values_keep_their_loudness() {
        // Старое «1» (уровень 63) после перевода даёт тот же уровень, ±1 ступень.
        for v in [0.01f32, 0.1, 0.2, 0.3, 0.5, 0.7, 1.0] {
            let old = legacy_scale_to_level(v);
            let new = scale_to_level(level_to_scale(old));
            assert!((new as i32 - old as i32).abs() <= 1, "{v}: {old} -> {new}");
        }
    }

    #[test]
    fn buttons_below_floor() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        // Одно «громче» снизу: прыжок на порог принимаем.
        let mut b = ButtonTracker::default();
        assert_eq!(b.on_press(31, 57, ms(0)), ButtonVerdict::Accept);
        assert_eq!(b.on_press(57, 59, ms(500)), ButtonVerdict::Accept);
        // «Тише», «тише» снизу: второе нажатие раскрывает направление.
        let mut b = ButtonTracker::default();
        assert_eq!(b.on_press(40, 57, ms(0)), ButtonVerdict::Accept);
        assert_eq!(b.on_press(57, 55, ms(400)), ButtonVerdict::Set(32));
        // Третье «тише»: Echo снова прыгает на 57, серия продолжается.
        assert_eq!(b.on_press(32, 57, ms(800)), ButtonVerdict::Set(28));
        // Минимум шкалы не пробиваем.
        assert_eq!(b.on_press(12, 57, ms(1200)), ButtonVerdict::Set(11));
        // После паузы серия кончилась: прыжок снова принимаем.
        assert_eq!(b.on_press(11, 57, ms(9000)), ButtonVerdict::Accept);
        // Обычные шаги выше порога не трогаем.
        let mut b = ButtonTracker::default();
        assert_eq!(b.on_press(81, 79, ms(0)), ButtonVerdict::Accept);
        assert_eq!(b.on_press(79, 77, ms(300)), ButtonVerdict::Accept);
    }
}
