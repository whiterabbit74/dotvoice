//! Когда закрывать звонок на колонке: окно продолжения после ответа,
//! простой без ответа, предел длины, доигрывание после конца от движка.
//!
//! Чистая логика без ввода-вывода: время приходит аргументом, поэтому
//! её можно проверить тестами. Цикл звонка в `edge.rs` только сообщает
//! события и на каждом тике спрашивает [`CallWindow::tick`].
//!
//! Окно продолжения (docs/plan-conversation-turns.md) считается от момента,
//! когда речь ДОИГРАЛА на динамике (буфер pacer опустел + запас в Echo),
//! и от последнего голоса с микрофона — что позже. Не от прихода звука:
//! TTS отдаёт 20 с речи за секунду.

use std::time::{Duration, Instant};

/// После конца ответа ещё столько ждать хвост в буфере Echo.
pub const TAIL_GRACE: Duration = Duration::from_millis(1200);
/// За столько до конца окна продолжения кольцо тускнеет: «сейчас усну».
pub const DIM_BEFORE: Duration = Duration::from_secs(2);
/// Хвост из канала может прийти позже End: столько ждём его.
pub const END_DRAIN: Duration = Duration::from_millis(300);
/// Дольше этого не доигрываем после End.
pub const END_MAX: Duration = Duration::from_secs(30);

/// Что сделать после тика.
#[derive(Debug, Default, PartialEq)]
pub struct Tick {
    /// Закрыть звонок с этой причиной.
    pub close: Option<String>,
}

#[derive(Debug)]
pub struct CallWindow {
    started: Instant,
    max_call: Duration,
    idle: Duration,
    /// Запас звука в Echo: речь доиграет через столько после опустевшего буфера.
    echo_lead: Duration,
    /// Окно продолжения (обычное, после вопроса) от движка.
    follow_up: Option<(Duration, Duration)>,
    /// Ассистент уже что-то сказал в этом звонке.
    answered: bool,
    /// Ответ кончился вопросом — окно длиннее.
    question: bool,
    /// Ход в работе (распознавание, модель): окно не закрываем.
    thinking: bool,
    was_playing: bool,
    speech_end: Option<Instant>,
    /// Движок закончил: доиграть буфер и закрыть.
    ending: Option<(String, Instant)>,
    dimmed: bool,
}

impl CallWindow {
    pub fn new(started: Instant, max_call: Duration, idle: Duration, echo_lead: Duration) -> Self {
        Self {
            started,
            max_call,
            idle,
            echo_lead,
            follow_up: None,
            answered: false,
            question: false,
            thinking: false,
            was_playing: false,
            speech_end: None,
            ending: None,
            dimmed: false,
        }
    }

    /// Новый предел длины, считая от `now` (соединились с Dots).
    pub fn restart_limit(&mut self, now: Instant, max_call: Duration) {
        self.started = now;
        self.max_call = max_call;
    }

    /// Пришёл звук ответа.
    pub fn on_audio(&mut self) {
        self.answered = true;
    }

    /// Состояние движка (`listening`, `thinking`, `checking`, `speaking`…).
    pub fn on_state(&mut self, state: &str) {
        // Новый ход начался — признак вопроса от прошлого не тянем.
        if state == "thinking" {
            self.question = false;
        }
        // checking — конвейер проверяет фразу поверх ответа.
        self.thinking = state == "thinking" || state == "checking";
    }

    pub fn on_follow_up(&mut self, normal: Duration, question: Duration) {
        self.follow_up = Some((normal, question));
    }

    pub fn on_turn(&mut self, question: bool) {
        self.question = question;
    }

    pub fn on_end(&mut self, reason: String, now: Instant) {
        self.ending = Some((reason, now));
    }

    /// Окно продолжения вот-вот закроется.
    pub fn dimmed(&self) -> bool {
        self.dimmed
    }

    /// Ход в работе: распознавание или модель.
    pub fn thinking(&self) -> bool {
        self.thinking
    }

    pub fn question(&self) -> bool {
        self.question
    }

    pub fn speech_end(&self) -> Option<Instant> {
        self.speech_end
    }

    /// Ждём продолжения после ответа (а не первого вопроса).
    fn in_follow_up(&self) -> bool {
        self.answered && self.follow_up.is_some()
    }

    /// Текущая длина окна тишины.
    pub fn window(&self) -> Duration {
        match self.follow_up {
            Some((f, q)) if self.answered => (if self.question { q } else { f }) + TAIL_GRACE,
            _ => self.idle,
        }
    }

    /// `playing` — в буфере pacer есть речь; `last_voice` — последний голос
    /// с микрофона (или смена состояния движка).
    pub fn tick(&mut self, now: Instant, playing: bool, last_voice: Instant) -> Tick {
        let mut out = Tick::default();
        if self.was_playing && !playing {
            self.speech_end = Some(now + self.echo_lead);
        }
        self.was_playing = playing;
        if let Some((reason, at)) = &self.ending {
            let waited = now.saturating_duration_since(*at);
            if (!playing && waited > END_DRAIN) || waited > END_MAX {
                out.close = Some(reason.clone());
            }
            return out;
        }
        if now.saturating_duration_since(self.started) > self.max_call {
            out.close = Some("max_call".into());
            return out;
        }
        // Пока звучит ответ или готовится следующий — не закрываем.
        if playing || self.thinking {
            self.dimmed = false;
            return out;
        }
        let from = match self.speech_end {
            Some(e) if self.answered => e.max(last_voice),
            _ => last_voice,
        };
        let window = self.window();
        let quiet = now.saturating_duration_since(from);
        let near_end = self.in_follow_up() && quiet + DIM_BEFORE > window;
        self.dimmed = near_end;
        if quiet > window {
            out.close = Some(if self.in_follow_up() { "follow_up_end" } else { "idle" }.into());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Duration = Duration::from_secs(1);
    const LEAD: Duration = Duration::from_millis(170);

    fn window(t0: Instant) -> CallWindow {
        CallWindow::new(t0, 900 * S, 25 * S, LEAD)
    }

    #[test]
    fn idle_without_answer() {
        let t0 = Instant::now();
        let mut w = window(t0);
        assert_eq!(w.tick(t0 + 24 * S, false, t0), Tick::default());
        assert_eq!(w.tick(t0 + 26 * S, false, t0).close.as_deref(), Some("idle"));
    }

    #[test]
    fn follow_up_counts_from_speech_end_not_audio_arrival() {
        let t0 = Instant::now();
        let mut w = window(t0);
        w.on_follow_up(5 * S, 10 * S);
        w.on_audio();
        // Ответ играет 20 с, хотя пришёл сразу.
        assert_eq!(w.tick(t0 + S, true, t0), Tick::default());
        assert_eq!(w.tick(t0 + 20 * S, true, t0), Tick::default());
        let end = t0 + 21 * S;
        assert_eq!(w.tick(end, false, t0).close, None);
        assert_eq!(w.speech_end(), Some(end + LEAD));
        // Окно 5 с + TAIL_GRACE от конца речи.
        let limit = end + LEAD + 5 * S + TAIL_GRACE;
        assert_eq!(w.tick(limit - Duration::from_millis(10), false, t0).close, None);
        assert_eq!(
            w.tick(limit + Duration::from_millis(10), false, t0).close.as_deref(),
            Some("follow_up_end")
        );
    }

    #[test]
    fn question_gets_longer_window_and_resets_on_new_turn() {
        let t0 = Instant::now();
        let mut w = window(t0);
        w.on_follow_up(5 * S, 10 * S);
        w.on_audio();
        w.on_turn(true);
        assert_eq!(w.window(), 10 * S + TAIL_GRACE);
        w.on_state("thinking");
        assert!(!w.question());
        assert_eq!(w.window(), 5 * S + TAIL_GRACE);
    }

    #[test]
    fn thinking_and_playing_hold_the_call_open() {
        let t0 = Instant::now();
        let mut w = window(t0);
        w.on_state("checking");
        assert_eq!(w.tick(t0 + 100 * S, false, t0), Tick::default());
        w.on_state("listening");
        assert_eq!(w.tick(t0 + 100 * S, false, t0).close.as_deref(), Some("idle"));
    }

    #[test]
    fn later_voice_extends_the_window() {
        let t0 = Instant::now();
        let mut w = window(t0);
        w.on_follow_up(5 * S, 10 * S);
        w.on_audio();
        w.tick(t0, true, t0);
        w.tick(t0 + S, false, t0);
        let voice = t0 + 6 * S;
        assert_eq!(w.tick(t0 + 9 * S, false, voice).close, None);
    }

    #[test]
    fn ring_dims_before_the_end_and_comes_back() {
        let t0 = Instant::now();
        let mut w = window(t0);
        w.on_follow_up(5 * S, 10 * S);
        w.on_audio();
        w.tick(t0, true, t0);
        w.tick(t0, false, t0);
        let from = t0 + LEAD;
        // Окно 6.2 с; тускнеет после 4.2 с.
        w.tick(from + 4 * S, false, t0);
        assert!(!w.dimmed());
        w.tick(from + 5 * S, false, t0);
        assert!(w.dimmed());
        // Человек заговорил — кольцо обратно.
        w.tick(from + 5 * S, false, from + 5 * S);
        assert!(!w.dimmed());
    }

    #[test]
    fn no_dim_while_waiting_for_the_first_question() {
        let t0 = Instant::now();
        let mut w = window(t0);
        w.on_follow_up(5 * S, 10 * S);
        w.tick(t0 + 24 * S, false, t0);
        assert!(!w.dimmed());
    }

    #[test]
    fn end_drains_the_buffer_first() {
        let t0 = Instant::now();
        let mut w = window(t0);
        w.on_end("bye".into(), t0);
        assert_eq!(w.tick(t0 + S, true, t0).close, None);
        assert_eq!(w.tick(t0 + Duration::from_millis(200), false, t0).close, None);
        assert_eq!(w.tick(t0 + S, false, t0).close.as_deref(), Some("bye"));
        let mut w = window(t0);
        w.on_end("bye".into(), t0);
        assert_eq!(w.tick(t0 + 31 * S, true, t0).close.as_deref(), Some("bye"));
    }

    #[test]
    fn dots_call_gets_its_own_limit() {
        let t0 = Instant::now();
        let mut w = window(t0);
        w.restart_limit(t0 + 10 * S, 7200 * S);
        assert_eq!(w.tick(t0 + 901 * S, true, t0).close, None);
        assert_eq!(w.tick(t0 + 7211 * S, true, t0).close.as_deref(), Some("max_call"));
    }

    #[test]
    fn max_call_closes_even_while_playing() {
        let t0 = Instant::now();
        let mut w = CallWindow::new(t0, 60 * S, 25 * S, LEAD);
        w.on_audio();
        assert_eq!(w.tick(t0 + 61 * S, true, t0).close.as_deref(), Some("max_call"));
    }
}
