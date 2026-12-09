//! Мелкая обработка звука без зависимостей.

/// 16 kHz -> 48 kHz, линейная интерполяция. Для mock-движка, не для музыки.
pub fn upsample3(input: &[i16], last: &mut i16) -> Vec<i16> {
    let mut out = Vec::with_capacity(input.len() * 3);
    for &s in input {
        let a = *last as i32;
        let b = s as i32;
        out.push((a + (b - a) / 3) as i16);
        out.push((a + 2 * (b - a) / 3) as i16);
        out.push(s);
        *last = s;
    }
    out
}

/// Среднеквадратичный уровень 0.0..1.0.
pub fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    ((sum / samples.len() as f64).sqrt() / 32768.0) as f32
}

/// Синус для «гудка» о подключении.
pub fn tone(freq: f32, ms: u32, rate: u32, amp: f32) -> Vec<i16> {
    let n = (rate * ms / 1000) as usize;
    (0..n)
        .map(|i| {
            let t = i as f32 / rate as f32;
            ((t * freq * std::f32::consts::TAU).sin() * amp * 32767.0) as i16
        })
        .collect()
}

/// Потоковый ресемплер с линейной интерполяцией (речь, не музыка).
/// Держит состояние между кусками, чтобы на стыках не было щелчков.
pub struct Resampler {
    from: u32,
    to: u32,
    /// Позиция следующего выходного сэмпла во входных сэмплах,
    /// относительно начала текущего куска (с учётом `last`).
    pos: f64,
    last: i16,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Self {
            from,
            to,
            pos: 0.0,
            last: 0,
        }
    }

    pub fn process(&mut self, input: &[i16]) -> Vec<i16> {
        if self.from == self.to || input.is_empty() {
            return input.to_vec();
        }
        // Частота из чужого потока (радио, TTS): 0 Гц дал бы шаг 0 и вечный
        // цикл, 1 Гц — выход в десятки тысяч раз больше входа и OOM.
        if !valid_rate(self.from) || !valid_rate(self.to) {
            return Vec::new();
        }
        let step = self.from as f64 / self.to as f64;
        let n = input.len() as f64;
        let at = |i: f64| -> f64 {
            if i < 0.0 {
                self.last as f64
            } else {
                input[i as usize] as f64
            }
        };
        let mut out = Vec::with_capacity((n / step) as usize + 2);
        // Индекс -1 — последний сэмпл прошлого куска.
        while self.pos < n - 1.0 {
            let i = self.pos.floor();
            let frac = self.pos - i;
            let (a, b) = (at(i), at(i + 1.0));
            out.push((a + (b - a) * frac).round() as i16);
            self.pos += step;
        }
        self.last = input[input.len() - 1];
        self.pos -= n;
        out
    }
}

/// Частота дискретизации, с которой мы готовы работать.
pub fn valid_rate(rate: u32) -> bool {
    (4_000..=192_000).contains(&rate)
}

/// Разовая конвертация частоты. Длина ровно len * to / from.
pub fn resample(input: &[i16], from: u32, to: u32) -> Vec<i16> {
    // u64: на armv7 usize 32-битный, len * 48000 переполняется уже на ~3,7 с звука.
    let want = (input.len() as u64 * to as u64 / from.max(1) as u64) as usize;
    let mut r = Resampler::new(from, to);
    r.last = input.first().copied().unwrap_or(0);
    r.pos = 0.0;
    let mut out = r.process(input);
    let tail = input.last().copied().unwrap_or(0);
    out.resize(want, tail);
    out
}

/// WAV (RIFF, PCM s16le mono) для отправки в STT.
pub fn wav_encode(pcm: &[i16], rate: u32) -> Vec<u8> {
    let data_len = (pcm.len() * 2) as u32;
    let mut v = Vec::with_capacity(44 + data_len as usize);
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes()); // PCM
    v.extend_from_slice(&1u16.to_le_bytes()); // mono
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in pcm {
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

/// Заголовок WAV: (частота, каналы, смещение начала данных).
/// Поддерживается только PCM 16 бит. Размер data не проверяется:
/// при потоковой отдаче он бывает 0 или 0xFFFFFFFF.
pub fn wav_header(bytes: &[u8]) -> Option<(u32, u16, usize)> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut i = 12;
    let mut fmt = None;
    while i + 8 <= bytes.len() {
        let id = &bytes[i..i + 4];
        let len = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().ok()?) as usize;
        if id == b"fmt " && i + 8 + 16 <= bytes.len() {
            let f = &bytes[i + 8..];
            let format = u16::from_le_bytes([f[0], f[1]]);
            let ch = u16::from_le_bytes([f[2], f[3]]);
            let rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
            let bits = u16::from_le_bytes([f[14], f[15]]);
            if format != 1 || bits != 16 || !valid_rate(rate) || !(1..=8).contains(&ch) {
                return None;
            }
            fmt = Some((rate, ch));
        }
        if id == b"data" {
            let (rate, ch) = fmt?;
            return Some((rate, ch, i + 8));
        }
        // checked: на armv7 usize 32-битный, длина 0xFFFFFFF8 обнулила бы шаг
        // и зациклила разбор.
        i = i.checked_add(8)?.checked_add(len)?.checked_add(len & 1)?;
    }
    None
}

/// Стерео -> моно (среднее).
pub fn downmix(pcm: &[i16], channels: u16) -> Vec<i16> {
    if channels <= 1 {
        return pcm.to_vec();
    }
    pcm.chunks(channels as usize)
        .map(|c| (c.iter().map(|&s| s as i32).sum::<i32>() / c.len() as i32) as i16)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_rejects_absurd_rates() {
        // 0 Гц раньше зацикливал process навсегда, 1 Гц раздувал выход до OOM.
        assert!(Resampler::new(0, 48_000).process(&[1; 4096]).is_empty());
        assert!(Resampler::new(1, 48_000).process(&[1; 4096]).is_empty());
        assert!(Resampler::new(16_000, 48_000).process(&[1; 160]).len() >= 470);
    }

    #[test]
    fn wav_header_rejects_bad_rate_and_huge_chunk() {
        let mut w = wav_encode(&[0; 4], 0);
        assert!(wav_header(&w).is_none());
        w = wav_encode(&[0; 4], 24_000);
        assert_eq!(wav_header(&w), Some((24_000, 1, 44)));
        // Чужой чанк длиной 0xFFFFFFF8 до data: разбор должен кончиться, а не зациклиться.
        let mut v = b"RIFF\0\0\0\0WAVEjunk".to_vec();
        v.extend_from_slice(&0xFFFF_FFF8u32.to_le_bytes());
        v.extend_from_slice(&[0; 64]);
        assert!(wav_header(&v).is_none());
    }

    #[test]
    fn upsample_len() {
        let mut last = 0;
        assert_eq!(upsample3(&[100, 200], &mut last).len(), 6);
        assert_eq!(last, 200);
    }

    #[test]
    fn rms_silence_and_full() {
        assert_eq!(rms(&[0; 10]), 0.0);
        assert!(rms(&[i16::MAX; 10]) > 0.99);
    }

    #[test]
    fn resample_lengths() {
        let x = tone(440.0, 100, 16_000, 0.3);
        assert_eq!(resample(&x, 16_000, 24_000).len(), 2400);
        assert_eq!(resample(&x, 16_000, 48_000).len(), 4800);
        let y = tone(440.0, 100, 24_000, 0.3);
        assert_eq!(resample(&y, 24_000, 48_000).len(), 4800);
        assert_eq!(resample(&y, 24_000, 16_000).len(), 1600);
        // 10 с при 24 кГц: на 32-битном usize len * 48000 переполнился бы.
        let z = vec![0i16; 240_000];
        assert_eq!(resample(&z, 24_000, 48_000).len(), 480_000);
    }

    #[test]
    fn resampler_streaming_matches_rate() {
        let x = tone(300.0, 1000, 24_000, 0.3);
        let mut r = Resampler::new(24_000, 48_000);
        let total: usize = x.chunks(480).map(|c| r.process(c).len()).sum();
        assert!((total as i64 - 48_000).abs() <= 2, "got {total}");
        let mut r = Resampler::new(16_000, 24_000);
        let x = tone(300.0, 1000, 16_000, 0.3);
        let total: usize = x.chunks(1280).map(|c| r.process(c).len()).sum();
        assert!((total as i64 - 24_000).abs() <= 2, "got {total}");
    }

    #[test]
    fn wav_roundtrip() {
        let x = tone(440.0, 50, 16_000, 0.3);
        let w = wav_encode(&x, 16_000);
        let (rate, ch, off) = wav_header(&w).unwrap();
        assert_eq!((rate, ch, off), (16_000, 1, 44));
        assert_eq!(w.len() - off, x.len() * 2);
    }
}
