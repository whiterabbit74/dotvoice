//! Подача звука в динамик Echo (кадры 0x02).
//!
//! Echo начинает играть, когда в буфере 24 периода (~1 с), и после старта не
//! ждёт снова до EOS (pcm_speaker.go primePeriods, stream.go ready()).
//! Поэтому: в начале 24 периода тишины, затем ровно в реальном времени речь
//! ассистента или тишина. Запас в Echo `lead_periods`. Перебивание —
//! очистить свой буфер: в Echo лежит только `lead_periods`.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Сэмплов в периоде: 4096 байт / 2 = 2048 при 48 kHz ≈ 42.67 мс.
pub const PERIOD_SAMPLES: usize = 2048;
pub const PERIOD: Duration = Duration::from_micros(42_667);
pub const PRIME_PERIODS: usize = 24;
pub const SPEAKER_FRAME: u8 = 0x02;
pub const SPEAKER_EOS: u8 = 0x03;

pub struct Pacer {
    buf: VecDeque<i16>,
    filling: bool,
    last_audio: Instant,
    jitter: usize,
    pub speech_periods: u64,
}

impl Pacer {
    pub fn new(jitter_ms: u32) -> Self {
        Self {
            buf: VecDeque::new(),
            filling: true,
            last_audio: Instant::now(),
            jitter: (48_000 * jitter_ms / 1000) as usize,
            speech_periods: 0,
        }
    }

    pub fn feed(&mut self, pcm: &[i16]) {
        self.buf.extend(pcm);
        self.last_audio = Instant::now();
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.filling = true;
    }

    /// Сколько сэмплов ждёт отправки.
    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    pub fn is_playing(&self) -> bool {
        !self.buf.is_empty()
    }

    /// Следующий период: речь, если накопился запас от джиттера, иначе тишина.
    pub fn next_period(&mut self) -> Vec<i16> {
        if self.filling {
            let stale =
                !self.buf.is_empty() && self.last_audio.elapsed() > Duration::from_millis(120);
            if self.buf.len() >= self.jitter.max(PERIOD_SAMPLES) || stale {
                self.filling = false;
            }
        }
        if !self.filling && !self.buf.is_empty() {
            let n = PERIOD_SAMPLES.min(self.buf.len());
            let mut out: Vec<i16> = self.buf.drain(..n).collect();
            out.resize(PERIOD_SAMPLES, 0);
            self.speech_periods += 1;
            if self.buf.is_empty() {
                self.filling = true;
            }
            return out;
        }
        vec![0; PERIOD_SAMPLES]
    }
}

/// Периоды, которых Echo не дождалась: отправка опоздала больше, чем на
/// запас `lead` (поток tokio был занят). Слышно как щелчок или пауза.
static STARVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static STARVED_LOGGED: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// Учесть очередную пачку `n = due(...)`. `sent` — сколько отправлено до неё.
/// true — пачка опоздала и Echo сидела без звука.
pub fn note_due(n: usize, sent: usize, lead: usize, what: &str) -> bool {
    // Прайм (первые PRIME_PERIODS) уходит пачкой нарочно.
    if sent < PRIME_PERIODS || n <= lead {
        return false;
    }
    let gap = (n - lead) as u64;
    let total = STARVED.fetch_add(gap, std::sync::atomic::Ordering::Relaxed) + gap;
    let mut last = STARVED_LOGGED.lock().unwrap();
    if last.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
        *last = Some(Instant::now());
        tracing::warn!(
            what,
            gap_ms = gap * PERIOD.as_millis() as u64,
            total_periods = total,
            "{}",
            crate::tr!(
                "звук: отправка опоздала, Echo доиграла запас",
                "audio: sending fell behind, the Echo played out its buffer"
            )
        );
    }
    true
}

/// Сколько периодов Echo не дождалась с запуска.
pub fn starved_periods() -> u64 {
    STARVED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Кадр 0x04 (музыкальная плоскость, если Echo объявила audio_mix).
pub const MUSIC_FRAME: u8 = 0x04;
pub const MUSIC_EOS: u8 = 0x05;

/// Кадр 0x02 из периода.
pub fn speaker_frame(pcm: &[i16]) -> Vec<u8> {
    frame(SPEAKER_FRAME, pcm)
}

/// Кадр любого типа из периода.
pub fn frame(kind: u8, pcm: &[i16]) -> Vec<u8> {
    let mut v = Vec::with_capacity(1 + pcm.len() * 2);
    v.push(kind);
    for s in pcm {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

/// Сколько периодов пора отправить к моменту `now`, чтобы в Echo лежало
/// `lead` периодов. `sent` — уже отправлено после старта (включая прайм).
pub fn due(start: Instant, now: Instant, sent: usize, lead: usize) -> usize {
    let played = now.duration_since(start).as_secs_f64() / PERIOD.as_secs_f64();
    let want = PRIME_PERIODS.max((played.floor() as usize) + lead);
    want.saturating_sub(sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_until_jitter_filled() {
        let mut p = Pacer::new(80);
        p.feed(&[1000; 1000]);
        assert_eq!(p.next_period(), vec![0; PERIOD_SAMPLES]);
        p.feed(&[1000; 4000]);
        let a = p.next_period();
        assert_eq!(a[0], 1000);
        assert_eq!(p.speech_periods, 1);
    }

    #[test]
    fn clear_drops_speech() {
        let mut p = Pacer::new(0);
        p.feed(&[5; 10_000]);
        p.clear();
        assert!(!p.is_playing());
        assert_eq!(p.next_period()[0], 0);
    }

    #[test]
    fn late_batch_is_counted() {
        let before = starved_periods();
        assert!(!note_due(30, 0, 4, "тест"), "прайм не считается");
        assert!(!note_due(4, 100, 4, "тест"));
        assert!(note_due(7, 100, 4, "тест"));
        assert!(starved_periods() >= before + 3);
    }

    #[test]
    fn due_keeps_lead() {
        let t0 = Instant::now();
        assert_eq!(due(t0, t0, 0, 4), PRIME_PERIODS);
        assert_eq!(due(t0, t0, PRIME_PERIODS, 4), 0);
        let later = t0 + PERIOD * 30;
        assert_eq!(due(t0, later, PRIME_PERIODS, 4), 30 + 4 - PRIME_PERIODS);
    }
}
