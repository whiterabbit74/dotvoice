//! Колонка не должна слышать себя (docs/plan-echo-noise.md).
//!
//! - [`EchoMeter`] — сколько собственного звука доходит до микрофона после
//!   эхоподавления Echo: связь «динамик → микрофон» учится по ходу ответа.
//! - [`is_echo_text`] — распознанная фраза почти целиком из того, что колонка
//!   только что сказала.
//! - [`NoiseFloor`] — пол шума комнаты для порога VAD.
//! - [`HighPass`] — срез гула ниже ~100 Гц (вытяжка, сеть) только для VAD.

/// Кадр динамика тише этого — тишина (хвост ответа, паузы).
pub const AUDIBLE_RMS: f32 = 0.003;
/// Перебиванием считается звук в столько раз громче ожидаемого эха (+10 дБ).
pub const BARGE_MARGIN: f32 = 3.0;
/// Фраза в столько раз громче эха — точно человек, даже если слова совпали (+16 дБ).
pub const STRONG_MARGIN: f32 = 6.0;
/// Связь до первого замера: с запасом, чтобы в начале не перебить себя.
const INITIAL_COUPLING: f32 = 0.3;

/// Оценка эха. Связь хранится между звонками (меняется с громкостью и местом).
#[derive(Debug, Clone, Copy)]
pub struct EchoMeter {
    /// Огибающая звука динамика: пик с затуханием ~0,4 с — эхо приходит с
    /// задержкой (запас Echo + комната), так оно всегда под огибающей.
    spk_env: f32,
    /// Микрофон / динамик во время ответа, верхний квантиль.
    pub coupling: f32,
}

impl Default for EchoMeter {
    fn default() -> Self {
        Self {
            spk_env: 0.0,
            coupling: INITIAL_COUPLING,
        }
    }
}

impl EchoMeter {
    pub fn with_coupling(c: f32) -> Self {
        Self {
            spk_env: 0.0,
            coupling: c.clamp(0.005, 1.0),
        }
    }

    /// Период динамика (~43 мс) ушёл в Echo с уровнем `rms`.
    pub fn on_speaker(&mut self, rms: f32) {
        self.spk_env = rms.max(self.spk_env * 0.8);
    }

    /// Кадр микрофона (20 мс). Учимся только пока динамик явно звучит.
    /// Кадр намного громче оценки — скорее человек, его не учим, только
    /// медленно ползём вверх (громкость могли прибавить).
    pub fn on_mic(&mut self, rms: f32) {
        if self.spk_env < 0.01 {
            return;
        }
        let ratio = rms / self.spk_env;
        if ratio < self.coupling * 2.0 {
            // Вверх быстрее, вниз медленнее: держимся у верхних значений эха.
            let k = if ratio > self.coupling { 0.03 } else { 0.006 };
            self.coupling += (ratio - self.coupling) * k;
        } else {
            self.coupling *= 1.0005;
        }
        self.coupling = self.coupling.clamp(0.005, 1.0);
    }

    /// Ожидаемый уровень эха в микрофоне сейчас.
    pub fn expected(&self) -> f32 {
        self.spk_env * self.coupling
    }
}

fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| translit(w).chars().take(4).collect())
        .collect()
}

/// Латиница → кириллица грубо: «Tesla» и «Теслу» должны совпасть.
fn translit(w: &str) -> String {
    let mut out = String::new();
    let mut it = w.chars().peekable();
    while let Some(c) = it.next() {
        let r = match c {
            'a' => "а",
            'b' => "б",
            'c' => {
                if it.peek() == Some(&'h') {
                    it.next();
                    "ч"
                } else {
                    "к"
                }
            }
            'd' => "д",
            'e' => "е",
            'f' => "ф",
            'g' => "г",
            'h' => "х",
            'i' | 'y' => "и",
            'j' => "дж",
            'k' | 'q' => "к",
            'l' => "л",
            'm' => "м",
            'n' => "н",
            'o' => "о",
            'p' => "п",
            'r' => "р",
            's' => "с",
            't' => "т",
            'u' => "у",
            'v' | 'w' => "в",
            'x' => "кс",
            'z' => "з",
            'ё' => "е",
            _ => {
                out.push(c);
                continue;
            }
        };
        out.push_str(r);
    }
    out
}

/// Фраза — эхо сказанного: от двух слов и не меньше 80 % слов (по первым
/// четырём буквам) есть в `spoken`. Короткое «да» или «стоп» эхом не считается.
pub fn is_echo_text(heard: &str, spoken: &[String]) -> bool {
    let h = words(heard);
    if h.len() < 2 {
        return false;
    }
    let said: std::collections::HashSet<String> = spoken.iter().flat_map(|s| words(s)).collect();
    let hit = h.iter().filter(|w| said.contains(*w)).count();
    hit * 5 >= h.len() * 4
}

/// Громкое эхо: фраза дословно, подряд, взята из того, что колонка сказала.
/// Уровень такую не отсекает (эхо в микрофоне сильнее оценки), а пересказ
/// человеком («Про Теслу расскажи» на «Рассказать про Теслу?») не задевает:
/// слова целиком и в том же порядке. 08.12.2026 колонка сказала «Я тут. Что
/// нужно?», услышала «Я тут.» и ответила самой себе.
pub fn is_verbatim_echo(heard: &str, spoken: &[String]) -> bool {
    let full = |s: &str| -> Vec<String> {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect()
    };
    let h = full(heard);
    // Одно длинное слово — обрывок слова из ответа: «Твердила» из «не
    // подтвердила» (08.12.2026).
    if let [w] = h.as_slice()
        && w.chars().count() >= 5
    {
        return spoken.iter().any(|s| full(s).iter().any(|x| x.contains(w.as_str())));
    }
    if h.len() < 2 {
        return false;
    }
    spoken.iter().any(|s| full(s).windows(h.len()).any(|w| w == h.as_slice()))
}

/// Пол шума комнаты: медленно, только по тихим кадрам вне речи.
#[derive(Debug, Clone, Copy)]
pub struct NoiseFloor(f32);

impl NoiseFloor {
    pub fn new(vad_rms: f32) -> Self {
        Self(vad_rms / 4.0)
    }

    /// Кадр вне речи.
    pub fn update(&mut self, rms: f32) {
        let k = if rms > self.0 { 0.01 } else { 0.05 };
        self.0 += (rms - self.0) * k;
    }

    pub fn level(&self) -> f32 {
        self.0
    }

    /// Порог речи: настроенный или +10 дБ над шумом, что выше.
    pub fn threshold(&self, vad_rms: f32) -> f32 {
        vad_rms.max(self.0 * 3.0)
    }
}

/// Фильтр верхних частот ~100 Гц при 16 кГц: два однополюсных каскада.
#[derive(Debug, Clone, Copy, Default)]
pub struct HighPass {
    x: [f32; 2],
    y: [f32; 2],
}

impl HighPass {
    const A: f32 = 0.962;

    pub fn rms(&mut self, pcm: &[i16]) -> f32 {
        if pcm.is_empty() {
            return 0.0;
        }
        let mut sum = 0.0f64;
        for &s in pcm {
            let mut v = s as f32 / 32768.0;
            for k in 0..2 {
                let y = Self::A * (self.y[k] + v - self.x[k]);
                self.x[k] = v;
                self.y[k] = y;
                v = y;
            }
            sum += (v as f64) * (v as f64);
        }
        (sum / pcm.len() as f64).sqrt() as f32
    }
}

/// Приглушение микрофона для realtime-движков (Gemini Live, OpenAI Realtime,
/// ChatGPT): у них своя серверная детекция речи, и эхо ответа в микрофоне
/// перебивает модель. Пока динамик звучит, кадр тише `BARGE_MARGIN` × эхо
/// ослабляется в 10 раз; громче — проходит как есть (человек перебивает).
/// Без оценки эха (`echo_rms` = 0) ничего не меняет.
#[derive(Debug, Clone, Copy)]
pub struct MicGate {
    busy: bool,
    echo_rms: f32,
    gain: f32,
}

impl Default for MicGate {
    fn default() -> Self {
        Self {
            busy: false,
            echo_rms: 0.0,
            gain: 1.0,
        }
    }
}

impl MicGate {
    /// Во сколько раз ослабляем эхо (−20 дБ).
    pub const DUCK: f32 = 0.1;

    /// Пришёл `Command::Speaker`.
    pub fn on_speaker(&mut self, playing: bool, echo_rms: f32) {
        self.busy = playing;
        self.echo_rms = if playing { echo_rms.max(0.0) } else { 0.0 };
    }

    /// Обработать кадр микрофона на месте. Усиление меняется плавно внутри
    /// кадра, чтобы не было щелчков.
    pub fn process(&mut self, pcm: &mut [i16]) {
        let target = if self.busy
            && self.echo_rms > 0.0
            && crate::dsp::rms(pcm) < self.echo_rms * BARGE_MARGIN
        {
            Self::DUCK
        } else {
            1.0
        };
        if target == 1.0 && self.gain == 1.0 {
            return;
        }
        let n = pcm.len().max(1) as f32;
        let from = self.gain;
        for (i, s) in pcm.iter_mut().enumerate() {
            let g = from + (target - from) * (i + 1) as f32 / n;
            *s = (*s as f32 * g).round() as i16;
        }
        self.gain = target;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn echo_text_real_cases() {
        let said = s(&[
            "Главное на сегодня: Google DeepMind показала Gemini Robotics 2 — теперь роботы управляют всем телом и умеют ходить, приседать и завязывать узлы.",
        ]);
        // Эхо, услышанное 08.12.2026: «да», «все», «люди» не из ответа — 3 из 6.
        // По тексту не ловится: его отсекает уровень (тихо и рвано).
        assert!(!is_echo_text("Да, все, все люди умеют ходить.", &said));
        assert!(is_echo_text("умеют ходить приседать", &said));
        assert!(is_echo_text("роботы управляют всем телом", &said));
        // Ответ человека на вопрос повторяет его слова — по тексту похоже на эхо,
        // поэтому громкую фразу текст не отменяет (STRONG_MARGIN).
        let q = s(&["Ну а про Теслу и SpaceX рассказать?"]);
        assert!(is_echo_text("Про Tesla расскажи.", &q));
        assert!(!is_echo_text("Да.", &q));
        assert!(!is_echo_text("Нет, давай про погоду", &q));
        assert!(!is_echo_text("включи радио", &[]));
    }

    #[test]
    fn verbatim_echo_real_cases() {
        // 08.12.2026: колонка ответила сама себе дважды.
        assert!(is_verbatim_echo("Я тут.", &s(&["Я тут. Что нужно?"])));
        assert!(is_verbatim_echo("И я тут.", &s(&["И я тут. Слушаю."])));
        // Пересказ человеком и короткие ответы — не эхо.
        let q = s(&["Ну а про Теслу и SpaceX рассказать?"]);
        assert!(!is_verbatim_echo("Про Tesla расскажи.", &q));
        assert!(!is_verbatim_echo("Да.", &q));
        assert!(!is_verbatim_echo("Как дела?", &s(&["Ну вот и отлично, все на месте."])));
        assert!(!is_verbatim_echo("я тут", &[]));
        let r = s(&["Вроде выключила, но колонка не подтвердила."]);
        assert!(is_verbatim_echo("Твердила.", &r));
        assert!(!is_verbatim_echo("Стоп.", &r));
        assert!(!is_verbatim_echo("Нормально.", &r));
    }

    #[test]
    fn echo_meter_learns_and_follows_speaker() {
        let mut m = EchoMeter::default();
        assert_eq!(m.expected(), 0.0);
        // Динамик 0,1, эхо в микрофоне ~0,005 (связь 0,05).
        for _ in 0..400 {
            m.on_speaker(0.1);
            m.on_mic(0.005);
        }
        assert!((0.04..0.08).contains(&m.coupling), "{}", m.coupling);
        // Человек поверх (0,04) связь не раздувает.
        let c = m.coupling;
        for _ in 0..50 {
            m.on_speaker(0.1);
            m.on_mic(0.04);
        }
        assert!(m.coupling < c * 1.1, "{} -> {}", c, m.coupling);
        // Голос человека громче порога перебивания, эхо — нет.
        assert!(0.04 > m.expected() * BARGE_MARGIN);
        assert!(0.006 < m.expected() * BARGE_MARGIN);
        // Динамик замолчал — огибающая спадает за ~0,5 с (12 периодов).
        for _ in 0..12 {
            m.on_speaker(0.0);
        }
        assert!(m.expected() < 0.001);
    }

    #[test]
    fn noise_floor_raises_threshold_only_in_noise() {
        let mut f = NoiseFloor::new(0.008);
        for _ in 0..500 {
            f.update(0.0015);
        }
        assert_eq!(f.threshold(0.008), 0.008);
        for _ in 0..2000 {
            f.update(0.006);
        }
        assert!(f.threshold(0.008) > 0.015, "{}", f.threshold(0.008));
    }

    #[test]
    fn high_pass_cuts_hum_keeps_voice() {
        let hum = crate::dsp::tone(50.0, 500, 16_000, 0.3);
        let voice = crate::dsp::tone(400.0, 500, 16_000, 0.3);
        let (h, v) = (
            HighPass::default().rms(&hum),
            HighPass::default().rms(&voice),
        );
        assert!(h < v * 0.3, "hum {h} voice {v}");
        assert!(v > 0.18, "голос почти не теряет: {v}");
    }

    #[test]
    fn mic_gate_ducks_echo_and_keeps_voice() {
        let mut g = MicGate::default();
        let quiet = vec![300i16; 320]; // ~0.009
        let mut f = quiet.clone();
        g.process(&mut f);
        assert_eq!(f, quiet, "без динамика не трогаем");
        g.on_speaker(true, 0.0);
        g.process(&mut f);
        assert_eq!(f, quiet, "без оценки эха не трогаем");
        g.on_speaker(true, 0.01);
        let mut f = quiet.clone();
        g.process(&mut f);
        assert_eq!(f[319], 30, "к концу первого кадра уже −20 дБ");
        let mut f = quiet.clone();
        g.process(&mut f);
        assert!(f.iter().all(|&s| s.abs() <= 30), "эхо ослаблено: {:?}", &f[..4]);
        let loud = vec![3000i16; 320]; // ~0.09 > 3 × 0.01
        let mut f = loud.clone();
        g.process(&mut f);
        assert_eq!(f[319], 3000, "голос к концу кадра проходит целиком");
        g.on_speaker(false, 0.01);
        let mut f = quiet.clone();
        g.process(&mut f);
        assert_eq!(f, quiet);
    }
}
