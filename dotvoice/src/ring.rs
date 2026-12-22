//! Кольцо в разговоре отвечает на один вопрос: слышит ли колонка сейчас.
//!
//! Горит ровно — слушает, бежит по кругу — думает, мерцает в такт голосу —
//! говорит. Цвет — с кем разговор: синий — обычный помощник, зелёный — Dots.
//! Нет разговора — кольцо тёмное, музыка его не зажигает.

use crate::pacer::{self, Pacer};
use serde_json::{Value, json};
use std::time::Duration;

/// Пауза между словами короче этой — колонка всё ещё говорит.
pub const SPEECH_HOLD: Duration = Duration::from_millis(700);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mood {
    Listening,
    /// Слушает, но разговор вот-вот закроется.
    Fading,
    Thinking,
    Speaking,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ring {
    pub mood: Mood,
    pub dots: bool,
}

impl Ring {
    pub const START: Ring = Ring {
        mood: Mood::Listening,
        dots: false,
    };

    /// `speaking` — речь слышна из динамика; она важнее остального.
    pub fn new(speaking: bool, thinking: bool, fading: bool, dots: bool) -> Self {
        let mood = if speaking {
            Mood::Speaking
        } else if thinking {
            Mood::Thinking
        } else if fading {
            Mood::Fading
        } else {
            Mood::Listening
        };
        Self { mood, dots }
    }

    /// Команда Echo. ttlSec — страховка: пропадёт dotvoice, кольцо погаснет.
    pub fn anim(self) -> Value {
        let (full, dim) = if self.dots {
            ([0, 200, 60], [0, 50, 15])
        } else {
            ([0, 120, 255], [0, 30, 70])
        };
        let anim = match self.mood {
            Mood::Listening => json!({"pattern": "solid", "colors": [full], "listening": true, "ttlSec": 30}),
            Mood::Fading => json!({"pattern": "solid", "colors": [dim], "listening": true, "ttlSec": 30}),
            Mood::Thinking => json!({"pattern": "spin", "colors": [full, dim], "periodMs": 80, "ttlSec": 30}),
            // floor выше обычного: между словами кольцо не гаснет совсем,
            // тёмное значит «разговора нет».
            Mood::Speaking => json!({"pattern": "meter", "colors": [full], "floor": 0.4, "ttlSec": 30}),
        };
        json!({"type": "led_anim", "anim": anim})
    }
}

/// Тихие две ноты: вверх — соединились с Dots, вниз — трубка положена. 48 кГц.
pub fn dots_tone(up: bool) -> Vec<i16> {
    let notes = if up { [659.0, 880.0] } else { [880.0, 659.0] };
    notes
        .iter()
        .flat_map(|f| {
            let mut n = crate::dsp::tone(*f, 130, 48_000, 0.07);
            let len = n.len();
            // Мягкое начало и плавное затухание, без щелчков.
            for (i, s) in n.iter_mut().enumerate() {
                let k = (i as f32 / 480.0).min(1.0) * (1.0 - i as f32 / len as f32);
                *s = (*s as f32 * k) as i16;
            }
            n
        })
        .collect()
}

/// Тот же сигнал готовыми кадрами для Echo.
pub fn dots_tone_frames(up: bool) -> Vec<Vec<i16>> {
    let mut pcm = dots_tone(up);
    pcm.resize(pcm.len().next_multiple_of(pacer::PERIOD_SAMPLES), 0);
    let mut p = Pacer::new(0);
    p.feed(&pcm);
    let n = pcm.len() / pacer::PERIOD_SAMPLES;
    (0..n).map(|_| p.next_period()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_beats_thinking_beats_fading() {
        let mood = |s, t, f| Ring::new(s, t, f, false).mood;
        assert_eq!(mood(true, true, true), Mood::Speaking);
        assert_eq!(mood(false, true, true), Mood::Thinking);
        assert_eq!(mood(false, false, true), Mood::Fading);
        assert_eq!(mood(false, false, false), Mood::Listening);
    }

    #[test]
    fn same_movement_other_colour_for_dots() {
        for mood in [Mood::Listening, Mood::Fading, Mood::Thinking, Mood::Speaking] {
            let (a, b) = (
                Ring { mood, dots: false }.anim(),
                Ring { mood, dots: true }.anim(),
            );
            assert_eq!(a["anim"]["pattern"], b["anim"]["pattern"]);
            assert_ne!(a["anim"]["colors"], b["anim"]["colors"]);
        }
    }

    #[test]
    fn tone_is_quiet_and_survives_framing() {
        let pcm = dots_tone(true);
        let peak = pcm.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((1000..2400).contains(&peak), "{peak}");
        let framed: Vec<i16> = dots_tone_frames(false).concat();
        assert_eq!(&framed[..pcm.len()], &dots_tone(false)[..]);
    }
}
