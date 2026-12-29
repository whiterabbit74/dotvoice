//! Короткие голосовые сообщения о сбоях: «основной недоступен», «лимит».
//! Озвучка через [pipeline.tts]; не вышло или notices.voice = "tones" —
//! два коротких сигнала.

use crate::config::{TtsProvider, TtsSection, secret_opt};
use crate::engine::providers;
use crate::proto::SPK_RATE;
use crate::runtime::Runtime;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Notice {
    /// Основной движок не поднялся, отвечает запасной.
    Fallback,
    /// Веб-сессия ChatGPT истекла.
    SessionExpired,
    /// Лимит трат исчерпан.
    Budget,
    /// Ни один движок не поднялся.
    Failed,
    /// Ошибка внутри хода конвейера.
    TurnFailed,
}

pub fn text(n: Notice, lang: &str) -> &'static str {
    let en = lang == "en";
    match n {
        Notice::Fallback if en => "The main assistant is unavailable, the backup will answer.",
        Notice::Fallback => "Основной ассистент недоступен, отвечает запасной.",
        Notice::SessionExpired if en => "The assistant's sign-in has expired, the backup will answer.",
        Notice::SessionExpired => "Вход основного ассистента истёк, отвечает запасной.",
        Notice::Budget if en => "The spending limit for paid services is reached.",
        Notice::Budget => "Лимит трат на платные сервисы исчерпан.",
        Notice::Failed if en => "The assistant is unavailable right now.",
        Notice::Failed => "Ассистент сейчас недоступен.",
        Notice::TurnFailed if en => "Sorry, the service didn't answer.",
        Notice::TurnFailed => "Извините, сервис не ответил.",
    }
}

/// Два сигнала 880 Гц по 120 мс, 48 kHz.
pub fn tones() -> Vec<i16> {
    let beep = |ms: u32| -> Vec<i16> {
        let n = SPK_RATE * ms / 1000;
        (0..n)
            .map(|i| {
                let t = i as f32 / SPK_RATE as f32;
                let env = (i.min(n - i) as f32 / 240.0).min(1.0);
                ((t * 880.0 * std::f32::consts::TAU).sin() * 0.25 * env * 32767.0) as i16
            })
            .collect()
    };
    let mut v = beep(120);
    v.extend(std::iter::repeat_n(0, (SPK_RATE * 80 / 1000) as usize));
    v.extend(beep(120));
    v
}

/// Мелодии будильника: id и название для страницы. Первая — по умолчанию.
pub const TONES: [(&str, &str); 5] = [
    ("classic", "Классика"),
    ("chime", "Колокольчики"),
    ("soft", "Мягкий"),
    ("pulse", "Частый"),
    ("rise", "Нарастающий"),
];

/// Один проход мелодии будильника, 48 kHz (с паузой в конце; звонок
/// повторяет его). Неизвестный id — классика.
pub fn alarm_tone(id: &str) -> Vec<i16> {
    const SR: f32 = SPK_RATE as f32;
    let ms = |n: u32| (SPK_RATE * n / 1000) as usize;
    let tau = std::f32::consts::TAU;
    let silence = |v: &mut Vec<i16>, n: u32| v.extend(std::iter::repeat_n(0, ms(n)));
    // Нота: частота, длина, громкость, затухание (0 — ровная).
    let note = |v: &mut Vec<i16>, f: f32, len: u32, amp: f32, decay: f32| {
        let n = ms(len);
        let edge = ms(8).max(1) as f32;
        for i in 0..n {
            let t = i as f32 / SR;
            let env = (i.min(n - i) as f32 / edge).min(1.0)
                * if decay > 0.0 { (-t * decay).exp() } else { 1.0 };
            // Лёгкий обертон делает звук «колокольчиком», а не пищалкой.
            let x = (t * f * tau).sin() + 0.25 * (t * f * 2.0 * tau).sin();
            v.push((x / 1.25 * amp * env * 32767.0) as i16);
        }
    };
    let mut v = Vec::new();
    match id {
        "chime" => {
            for f in [1047.0, 1319.0, 1568.0, 2093.0] {
                note(&mut v, f, 220, 0.28, 6.0);
            }
            silence(&mut v, 700);
        }
        "soft" => {
            note(&mut v, 523.0, 450, 0.2, 2.5);
            note(&mut v, 659.0, 650, 0.2, 2.0);
            silence(&mut v, 900);
        }
        "pulse" => {
            for _ in 0..4 {
                note(&mut v, 1000.0, 70, 0.25, 0.0);
                silence(&mut v, 50);
            }
            silence(&mut v, 400);
        }
        "rise" => {
            let n = ms(700);
            let mut ph = 0.0f32;
            for i in 0..n {
                let k = i as f32 / n as f32;
                ph += (600.0 + 600.0 * k) / SR;
                let env = (i.min(n - i) as f32 / ms(10) as f32).min(1.0);
                v.push(((ph * tau).sin() * 0.25 * env * 32767.0) as i16);
            }
            silence(&mut v, 500);
        }
        _ => return tones(),
    }
    v
}

/// Облачный TTS без ключа не ответит: не ждать сеть зря.
fn cloud_without_key(tts: &TtsSection) -> bool {
    matches!(
        tts.provider,
        TtsProvider::Openai | TtsProvider::Elevenlabs | TtsProvider::Openrouter
    ) && tts.base_url.is_none()
        && secret_opt(&tts.api_key_env).is_none()
}

/// Сказать сообщение в динамик звонка.
pub async fn say(rt: &Runtime, n: Notice, lang: &str, spk: &mpsc::Sender<Vec<i16>>) {
    let phrase = text(n, lang);
    let tts = providers::tts_for_lang(&rt.cfg.pipeline.tts, lang);
    if rt.cfg.notices.voice == "pipeline" && !cloud_without_key(&tts) {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()
            .expect("http");
        match providers::speak(&http, &tts, lang, phrase, spk).await {
            Ok(()) => {
                rt.budget.charge_use(crate::budget::Use::Tts {
                    service: crate::budget::svc(&tts.provider),
                    model: tts.model.clone(),
                    chars: phrase.chars().count() as u64,
                });
                return;
            }
            Err(e) => tracing::warn!(
                "{}",
                crate::tr!(
                    "сообщение голосом не вышло: {e:#}",
                    "spoken message failed: {e:#}"
                )
            ),
        }
    }
    let _ = spk.send(tones()).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alarm_tones_are_distinct_and_not_clipped() {
        let all: Vec<Vec<i16>> = TONES.iter().map(|(id, _)| alarm_tone(id)).collect();
        for (t, (id, _)) in all.iter().zip(TONES) {
            assert!(t.len() > 4800, "{id} слишком короткий");
            let peak = t.iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!(peak > 3000 && peak < 32000, "{id}: пик {peak}");
        }
        for i in 0..all.len() {
            for j in i + 1..all.len() {
                assert_ne!(all[i], all[j]);
            }
        }
        assert_eq!(alarm_tone("nope"), tones());
    }

    #[test]
    fn cloud_tts_without_key_goes_straight_to_tones() {
        let mut t = TtsSection {
            api_key_env: "DV_NOTICE_NO_SUCH_KEY".into(),
            ..Default::default()
        };
        assert!(cloud_without_key(&t));
        t.base_url = Some("http://127.0.0.1:8880/v1".into());
        assert!(!cloud_without_key(&t), "local server needs no key");
        t.base_url = None;
        t.provider = TtsProvider::Command;
        assert!(!cloud_without_key(&t));
    }
}
