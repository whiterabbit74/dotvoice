//! Выравнивание громкости источников до того, как звук уйдёт на Echo.
//!
//! Медленная автоподстройка (AGC) по среднеквадратичному уровню после фильтра
//! высоких частот ~100 Гц (грубая замена K-взвешивания LUFS). Тихие блоки (пауза,
//! тишина между треками) не учитываются, поэтому тишина не раскачивает усиление.
//! Подстройка запоминается по ключу (станция, движок TTS): следующее включение
//! начинается сразу с правильного уровня. Подробности: docs/VOLUME.md.

use std::collections::HashMap;

use crate::media::RATE;
use crate::state::StateDir;

/// Файл памяти подстроек: ключ → усиление в дБ.
pub const STATE_FILE: &str = "loudness.json";

#[derive(Clone, Copy, Debug)]
pub struct Profile {
    /// Целевой уровень, дБ к полной шкале (RMS после фильтра).
    pub target_db: f32,
    pub max_boost_db: f32,
    pub max_cut_db: f32,
    /// Окно усреднения, с.
    pub window_s: f32,
    /// Скорость подъёма и спуска усиления, дБ/с.
    pub rise_db_s: f32,
    pub fall_db_s: f32,
    /// Блоки тише этого не учитываются.
    pub gate_db: f32,
}

/// Музыка: радио, Spotify, AirPlay. Около −16 дБ RMS ≈ −16…−18 LUFS.
pub const MUSIC: Profile = Profile {
    target_db: -16.0,
    max_boost_db: 9.0,
    max_cut_db: 12.0,
    window_s: 6.0,
    rise_db_s: 1.0,
    fall_db_s: 4.0,
    gate_db: -45.0,
};

/// Голос ассистента: на 3 дБ тише музыки в PCM, Echo поднимает его на 6 дБ
/// (responseLevel = medium), итого голос примерно на 3 дБ громче музыки.
pub const VOICE: Profile = Profile {
    target_db: -19.0,
    max_boost_db: 12.0,
    max_cut_db: 12.0,
    window_s: 1.5,
    rise_db_s: 6.0,
    fall_db_s: 12.0,
    gate_db: -45.0,
};

const BLOCK_S: f32 = 0.1;

pub struct Leveler {
    p: Profile,
    block: usize,
    acc: f64,
    n: usize,
    hp_a: f32,
    hp_x: f32,
    hp_y: f32,
    /// Оценка мощности (линейная, к 32768²); None — ещё не слышали звука.
    est: Option<f64>,
    gain_db: f32,
    /// Плавное линейное усиление по сэмплам.
    g: f32,
    clipped: bool,
}

impl Leveler {
    pub fn new(p: Profile, start_gain_db: Option<f32>) -> Self {
        let gain_db = start_gain_db
            .unwrap_or(0.0)
            .clamp(-p.max_cut_db, p.max_boost_db);
        let rc = 1.0 / (2.0 * std::f32::consts::PI * 100.0);
        let dt = 1.0 / RATE as f32;
        Self {
            p,
            block: (RATE as f32 * BLOCK_S) as usize,
            acc: 0.0,
            n: 0,
            hp_a: rc / (rc + dt),
            hp_x: 0.0,
            hp_y: 0.0,
            est: None,
            gain_db,
            g: db_to_lin(gain_db),
            clipped: false,
        }
    }

    /// Текущее усиление, дБ.
    pub fn gain_db(&self) -> f32 {
        self.gain_db
    }

    /// Оценка уровня входа, дБ (None — звука ещё не было).
    pub fn input_db(&self) -> Option<f32> {
        self.est.map(|p| (10.0 * p.max(1e-12).log10()) as f32)
    }

    pub fn process(&mut self, pcm: &mut [i16]) {
        let mut target_g = db_to_lin(self.gain_db);
        // Сглаживание за ~50 мс, чтобы смена усиления не щёлкала.
        let k = 1.0 / (0.05 * RATE as f32);
        for s in pcm.iter_mut() {
            let x = *s as f32;
            self.hp_y = self.hp_a * (self.hp_y + x - self.hp_x);
            self.hp_x = x;
            self.acc += (self.hp_y as f64).powi(2);
            self.n += 1;
            self.g += (target_g - self.g) * k;
            let y = x * self.g;
            if y.abs() > 32_000.0 {
                self.clipped = true;
            }
            *s = soft_clip(y);
            if self.n >= self.block {
                self.end_block();
                target_g = db_to_lin(self.gain_db);
            }
        }
    }

    fn end_block(&mut self) {
        let p = self.acc / self.n as f64 / (32768.0f64 * 32768.0);
        self.acc = 0.0;
        self.n = 0;
        let db = (10.0 * p.max(1e-12).log10()) as f32;
        if self.clipped {
            // Пики не помещаются: сразу −1 дБ, оценку не ждём.
            self.clipped = false;
            self.gain_db = (self.gain_db - 1.0).max(-self.p.max_cut_db);
        }
        if db < self.p.gate_db {
            return;
        }
        let alpha = (BLOCK_S / self.p.window_s) as f64;
        let est = match self.est {
            None => p,
            Some(e) => e + alpha * (p - e),
        };
        self.est = Some(est);
        let est_db = (10.0 * est.max(1e-12).log10()) as f32;
        let want = (self.p.target_db - est_db).clamp(-self.p.max_cut_db, self.p.max_boost_db);
        let d = want - self.gain_db;
        let step = if d > 0.0 {
            d.min(self.p.rise_db_s * BLOCK_S)
        } else {
            d.max(-self.p.fall_db_s * BLOCK_S)
        };
        self.gain_db += step;
    }
}

fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Мягкое ограничение выше −1 дБ: без жёсткого среза на редких пиках.
fn soft_clip(y: f32) -> i16 {
    const KNEE: f32 = 29_000.0;
    const MAX: f32 = 32_767.0;
    let a = y.abs();
    let out = if a <= KNEE {
        a
    } else {
        let over = (a - KNEE) / (MAX - KNEE);
        KNEE + (MAX - KNEE) * (over / (1.0 + over))
    };
    (out.copysign(y)).round().clamp(-32_768.0, MAX) as i16
}

/// Запомненное усиление для ключа.
pub fn remembered(state: &StateDir, key: &str) -> Option<f32> {
    state
        .load::<HashMap<String, f32>>(STATE_FILE)
        .get(key)
        .copied()
        .filter(|g| g.is_finite())
}

/// Запомнить усиление для ключа (до 500 ключей, лишние — по алфавиту).
pub fn remember(state: &StateDir, key: &str, gain_db: f32) {
    // Радио и подкаст могут запомнить уровень одновременно.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut m = state.load::<HashMap<String, f32>>(STATE_FILE);
    m.insert(key.to_string(), (gain_db * 10.0).round() / 10.0);
    while m.len() > 500 {
        let k = m.keys().next().cloned().unwrap();
        m.remove(&k);
    }
    state.save(STATE_FILE, &m);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(amp: f32, secs: f32) -> Vec<i16> {
        let n = (RATE as f32 * secs) as usize;
        (0..n)
            .map(|i| (amp * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / RATE as f32).sin()) as i16)
            .collect()
    }

    fn rms_db(x: &[i16]) -> f32 {
        let p: f64 = x.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / x.len() as f64;
        (10.0 * (p / (32768.0 * 32768.0)).log10()) as f32
    }

    fn settle(l: &mut Leveler, amp: f32) -> f32 {
        let mut out = Vec::new();
        for _ in 0..40 {
            let mut b = tone(amp, 1.0);
            l.process(&mut b);
            out = b;
        }
        rms_db(&out)
    }

    #[test]
    fn two_streams_12db_apart_end_up_close() {
        // Громкий поток (−9 дБ RMS) и тихий (−21 дБ RMS): на выходе разница < 2 дБ.
        let loud = settle(&mut Leveler::new(MUSIC, None), 0.5 * 32767.0);
        let quiet = settle(&mut Leveler::new(MUSIC, None), 0.125 * 32767.0);
        assert!((loud - quiet).abs() < 2.0, "{loud} vs {quiet}");
        assert!((loud - MUSIC.target_db).abs() < 1.5, "{loud}");
    }

    #[test]
    fn silence_does_not_pump_gain() {
        let mut l = Leveler::new(MUSIC, Some(-5.0));
        let mut z = vec![0i16; RATE as usize * 20];
        l.process(&mut z);
        assert_eq!(l.gain_db(), -5.0);
        assert!(z.iter().all(|&s| s == 0));
    }

    #[test]
    fn remembered_gain_starts_right_away() {
        // Станция с запомненной поправкой −7 дБ сразу звучит на целевом уровне.
        let mut l = Leveler::new(MUSIC, Some(-7.0));
        let mut b = tone(0.5 * 32767.0, 0.5);
        l.process(&mut b);
        let head = rms_db(&b[RATE as usize / 4..]);
        assert!((head - MUSIC.target_db).abs() < 1.5, "{head}");
    }

    #[test]
    fn peaks_stay_in_range() {
        let mut l = Leveler::new(MUSIC, Some(9.0));
        let mut b = tone(32000.0, 2.0);
        l.process(&mut b);
        assert!(l.gain_db() < 9.0);
    }

    #[test]
    fn voice_settles_fast() {
        let mut l = Leveler::new(VOICE, None);
        let mut b = tone(0.06 * 32767.0, 3.0); // около −27 дБ RMS
        l.process(&mut b);
        let tail = rms_db(&b[RATE as usize * 2..]);
        assert!((tail - VOICE.target_db).abs() < 2.0, "{tail}");
    }
}
