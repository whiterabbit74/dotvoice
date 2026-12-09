//! События движка для edge ([`ServerMsg`]) и PCM s16le: микрофон Echo
//! 16 kHz, динамик 48 kHz.

use serde::Serialize;

pub const MIC_RATE: u32 = 16_000;
pub const SPK_RATE: u32 = 48_000;

/// Движок -> edge.
#[derive(Debug, Serialize, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    /// Движок подключён, можно говорить.
    Ready { engine: String },
    /// Продолжение разговора: после ответа слушать столько секунд без
    /// слова пробуждения, потом положить трубку. 0 = одна реплика.
    /// `question` — окно, если ответ кончился вопросом (см. [`ServerMsg::Turn`]).
    FollowUp { seconds: u32, question: u32 },
    /// Ход ассистента сформирован: `question` — ответ кончается вопросом,
    /// окно продолжения длиннее. Звук ответа может ещё играть.
    Turn { question: bool },
    /// Состояние ассистента: listening | thinking | speaking | idle.
    State { state: String },
    /// Ассистента перебили: выбросить ещё не сыгранный звук.
    Interrupt,
    /// Похоже, человек заговорил поверх ответа: приглушить ответ (on), пока
    /// фраза проверяется, или вернуть громкость (off).
    SpeakerDuck { on: bool },
    /// Звонок окончен. Демон закроет сокет следом.
    End { reason: String },
    /// Ошибка, звонок продолжается или следом придёт End.
    Error { message: String },
}

pub fn pcm_from_le(bytes: &[u8]) -> Vec<i16> {
    bytes
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect()
}

pub fn pcm_to_le(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialize_state() {
        let s = serde_json::to_string(&ServerMsg::State {
            state: "speaking".into(),
        })
        .unwrap();
        assert_eq!(s, r#"{"type":"state","state":"speaking"}"#);
    }

    #[test]
    fn pcm_roundtrip() {
        let v = vec![0i16, 1, -1, i16::MAX, i16::MIN];
        assert_eq!(pcm_from_le(&pcm_to_le(&v)), v);
    }
}

/// Ответ кончается вопросом: «…подробнее рассказать?». Теги интонации
/// в квадратных скобках и кавычки в конце не считаются.
pub fn asks_question(text: &str) -> bool {
    let mut t = text.trim_end();
    loop {
        let before = t;
        if t.ends_with(']')
            && let Some(i) = t.rfind('[')
        {
            t = t[..i].trim_end();
        }
        t = t
            .trim_end_matches(['»', '"', '\'', ')', '…', '.', ' '])
            .trim_end();
        if t == before {
            break;
        }
    }
    t.ends_with('?')
}
