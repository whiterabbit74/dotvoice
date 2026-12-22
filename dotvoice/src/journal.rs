//! Журнал разговоров: что колонка услышала, что сделала и что ответила.
//! Нужен, чтобы разбирать «меня не так поняли»: текст распознавания, путь
//! (локальная команда или модель), инструменты, ответ, тайминги и звук фразы.
//!
//! Файлы в [assistant] state_dir:
//! - `journal.jsonl` — по строке на ход, хранятся последние `max_entries`;
//! - `journal-audio/<id>.wav` — звук фразы (16 кГц моно), последние `keep_audio`;
//! - `wakes.jsonl` — срабатывания слова активации;
//! - `wake-audio/<at>.wav` — звук вокруг срабатываний и почти-срабатываний от
//!   прошивки dot2, последние `[edge] wake_clips`.

use crate::config::JournalSection;
use crate::dsp;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const FILE: &str = "journal.jsonl";
pub const AUDIO_DIR: &str = "journal-audio";
pub const WAKE_AUDIO_DIR: &str = "wake-audio";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub id: u64,
    /// Unix, мс.
    pub at: i64,
    pub engine: String,
    /// Чем распознавали: "openai/gpt-4o-mini-transcribe".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stt: String,
    /// Распознанный текст ("" — распознаватель ничего не вернул).
    pub heard: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lang: String,
    /// local | llm | empty | error | interrupted
    pub route: String,
    /// Локальная команда, как её понял разбор: PlayMusic("…").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    /// Модель, если ответ шёл через неё.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Инструменты модели: "play_music {\"query\":\"…\"}".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    pub reply: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Длина фразы, мс.
    pub audio_ms: u32,
    /// Распознавание, мс.
    pub stt_ms: u32,
    /// От конца фразы до конца ответа, мс.
    pub total_ms: u32,
    /// Есть файл со звуком.
    #[serde(default)]
    pub audio: bool,
}

pub struct Journal {
    cfg: JournalSection,
    dir: Option<PathBuf>,
    items: Mutex<VecDeque<Entry>>,
    /// Строк в journal.jsonl (файл сжимается при 2×max_entries).
    file_lines: std::sync::atomic::AtomicUsize,
}

impl Journal {
    pub fn new(cfg: JournalSection, dir: Option<PathBuf>) -> Self {
        let dir = dir.filter(|_| cfg.enabled);
        let mut items = VecDeque::new();
        let mut lines = 0;
        if let Some(d) = &dir
            && let Ok(s) = std::fs::read_to_string(d.join(FILE))
        {
            for line in s.lines() {
                lines += 1;
                if let Ok(e) = serde_json::from_str::<Entry>(line) {
                    items.push_back(e);
                }
            }
            while items.len() > cfg.max_entries {
                items.pop_front();
            }
        }
        Self {
            cfg,
            dir,
            items: Mutex::new(items),
            file_lines: lines.into(),
        }
    }

    pub fn enabled(&self) -> bool {
        self.cfg.enabled
    }

    /// Новые сверху.
    pub fn list(&self, limit: usize) -> Vec<Entry> {
        let items = self.items.lock().unwrap();
        items.iter().rev().take(limit).cloned().collect()
    }

    pub fn audio_path(&self, id: u64) -> Option<PathBuf> {
        let p = self.dir.as_ref()?.join(AUDIO_DIR).join(format!("{id}.wav"));
        p.exists().then_some(p)
    }

    /// Записать ход. `audio` — звук фразы (16 кГц), сохраняется при keep_audio > 0.
    pub fn record(&self, mut e: Entry, audio: &[i16], rate: u32) {
        if !self.cfg.enabled {
            return;
        }
        let mut items = self.items.lock().unwrap();
        e.id = items.back().map_or(1, |l| l.id + 1).max(e.at as u64);
        if !self.cfg.text {
            e.heard = if e.heard.is_empty() {
                String::new()
            } else {
                "…".into()
            };
            e.reply = if e.reply.is_empty() {
                String::new()
            } else {
                "…".into()
            };
            e.intent = e.intent.map(|_| "…".into());
            e.tools.clear();
        }
        if let Some(d) = &self.dir {
            // Файлы пишет фоновый поток (crate::state::background): запись WAV
            // и чистка папки на сотни файлов не держат рабочий поток tokio.
            let wav = (self.cfg.keep_audio > 0 && !audio.is_empty())
                .then(|| dsp::wav_encode(audio, rate));
            e.audio = wav.is_some();
            let write = self.append_job(d, &e, &items);
            let (d, id, keep) = (d.clone(), e.id, self.cfg.keep_audio);
            crate::state::background(move || {
                if let Some(wav) = wav {
                    save_capped(&d.join(AUDIO_DIR), id, &wav, keep);
                }
                write();
            });
        }
        tracing::info!(
            heard = %e.heard, route = %e.route, intent = ?e.intent, reply = %e.reply,
            stt_ms = e.stt_ms, total_ms = e.total_ms, "{}", crate::tr!("журнал", "journal"));
        items.push_back(e);
        while items.len() > self.cfg.max_entries {
            items.pop_front();
        }
    }

    /// Что дописать в journal.jsonl. Файл растёт до 2×max строк, затем
    /// переписывается последними max.
    fn append_job(
        &self,
        d: &std::path::Path,
        e: &Entry,
        items: &VecDeque<Entry>,
    ) -> Box<dyn FnOnce() + Send> {
        let path = d.join(FILE);
        let line = serde_json::to_string(e).unwrap_or_default();
        use std::sync::atomic::Ordering::Relaxed;
        if self.file_lines.load(Relaxed) + 1 >= self.cfg.max_entries * 2 {
            let keep = self.cfg.max_entries.saturating_sub(1);
            let skip = items.len().saturating_sub(keep);
            let mut out = String::new();
            for it in items.iter().skip(skip) {
                out.push_str(&serde_json::to_string(it).unwrap_or_default());
                out.push('\n');
            }
            out.push_str(&line);
            out.push('\n');
            self.file_lines.store(keep.min(items.len()) + 1, Relaxed);
            let tmp = d.join(format!(".{FILE}.tmp"));
            return Box::new(move || {
                if let Err(err) =
                    std::fs::write(&tmp, out).and_then(|_| std::fs::rename(&tmp, &path))
                {
                    tracing::warn!(
                        "{}",
                        crate::tr!(
                            "журнал: не переписать {}: {err}",
                            "journal: cannot rewrite {}: {err}",
                            path.display()
                        )
                    );
                }
            });
        }
        self.file_lines.fetch_add(1, Relaxed);
        Box::new(move || {
            let r = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .and_then(|mut f| writeln!(f, "{line}"));
            if let Err(err) = r {
                tracing::warn!(
                    "{}",
                    crate::tr!(
                        "журнал: не записать {}: {err}",
                        "journal: cannot write {}: {err}",
                        path.display()
                    )
                );
            }
        })
    }
}

pub const WAKES: &str = "wakes.jsonl";
/// wakes.jsonl больше этого переписывается последней половиной (~5000 строк в 1 МБ).
const WAKES_MAX_BYTES: u64 = 1 << 20;

/// Срабатывание слова активации: оценка от Echo и что колонка с ним сделала.
/// По wakes.jsonl и journal.jsonl проверяют модель и порог: настоящее
/// срабатывание — за ним следует фраза, ложное — пустой или короткий ход.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Wake {
    /// Unix, мс.
    pub at: i64,
    pub score: f64,
    pub threshold: f64,
    /// Шум комнаты (RMS) по оценке Echo.
    pub floor: f64,
    /// Слово прозвучало поверх звука колонки (порог barge-in).
    pub barge: bool,
    /// call | in_call | hangup (слово положило трубку Dots) | night | assistant_off | ring_dismissed — что сделала
    /// колонка; near — почти-срабатывание (оценка от 0.3 до порога), clip — звук
    /// срабатывания, записанного строкой раньше.
    pub action: String,
    /// Модель слова ([edge] wake_model).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Файл звука в wake-audio/: 2 с до оценённого кадра и 0.5 с после.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub clip: String,
    /// Где в клипе кончается оценённый кадр, мс.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset_ms: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

impl Journal {
    /// Дописать срабатывание в wakes.jsonl (если журнал включён и есть папка).
    pub fn wake(&self, w: &Wake) {
        let Some(d) = self.dir.clone() else { return };
        let line = serde_json::to_string(w).unwrap_or_default();
        crate::state::background(move || append_capped(&d.join(WAKES), &line, WAKES_MAX_BYTES));
    }

    /// Клип от прошивки: звук в wake-audio/<at>.wav (остаются `keep` последних)
    /// и строка `w` в wakes.jsonl.
    pub fn wake_clip(&self, mut w: Wake, wav: Vec<u8>, keep: usize) {
        let Some(d) = self.dir.clone() else { return };
        w.clip = format!("{}.wav", w.at);
        let line = serde_json::to_string(&w).unwrap_or_default();
        let id = w.at.max(0) as u64;
        crate::state::background(move || {
            save_capped(&d.join(WAKE_AUDIO_DIR), id, &wav, keep);
            append_capped(&d.join(WAKES), &line, WAKES_MAX_BYTES);
        });
    }
}

/// Дописать строку; файл больше `max` байт сначала обрезается до последней половины.
fn append_capped(path: &std::path::Path, line: &str, max: u64) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > max)
        && let Ok(s) = std::fs::read_to_string(path)
    {
        let cut = s.len() / 2;
        let from = s[cut..].find('\n').map_or(s.len(), |i| cut + i + 1);
        let _ = std::fs::write(path, &s[from..]);
    }
    let r = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| writeln!(f, "{line}"));
    if let Err(err) = r {
        tracing::warn!(
            "{}",
            crate::tr!(
                "журнал: не записать {}: {err}",
                "journal: cannot write {}: {err}",
                path.display()
            )
        );
    }
}

/// Звук `<id>.wav` в папку `dir` и чистка: оставить `keep` последних по номеру.
fn save_capped(dir: &std::path::Path, id: u64, wav: &[u8], keep: usize) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    if let Err(e) = std::fs::write(dir.join(format!("{id}.wav")), wav) {
        tracing::warn!(
            "{}",
            crate::tr!("журнал: звук {id}: {e}", "journal: audio {id}: {e}")
        );
    }
    if let Ok(rd) = std::fs::read_dir(&dir) {
        let mut ids: Vec<u64> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| e.file_name().to_str()?.strip_suffix(".wav")?.parse().ok())
            .collect();
        ids.sort_unstable();
        let extra = ids.len().saturating_sub(keep);
        for old in &ids[..extra] {
            let _ = std::fs::remove_file(dir.join(format!("{old}.wav")));
        }
    }
}

/// Черновик хода: заполняется по ходу и пишется в журнал при сбросе, в том
/// числе когда ход отменили (перебивание, конец звонка) — тогда route
/// "interrupted".
pub struct Draft {
    journal: Arc<Journal>,
    pub entry: Entry,
    pub audio: Vec<i16>,
    rate: u32,
    started: Instant,
    done: bool,
}

impl Draft {
    pub fn new(journal: Arc<Journal>, engine: &str, audio: Vec<i16>, rate: u32) -> Self {
        let audio_ms = (audio.len() as u64 * 1000 / rate.max(1) as u64) as u32;
        Self {
            journal,
            entry: Entry {
                at: jiff::Timestamp::now().as_millisecond(),
                engine: engine.into(),
                route: "interrupted".into(),
                audio_ms,
                ..Default::default()
            },
            audio,
            rate,
            started: Instant::now(),
            done: false,
        }
    }

    pub fn elapsed_ms(&self) -> u32 {
        self.started.elapsed().as_millis() as u32
    }

    pub fn finish(mut self, route: &str) {
        self.entry.route = route.into();
        self.write();
    }

    pub fn fail(mut self, err: &str) {
        self.entry.route = "error".into();
        self.entry.error = Some(err.chars().take(300).collect());
        self.write();
    }

    fn write(&mut self) {
        if self.done {
            return;
        }
        self.done = true;
        self.entry.total_ms = self.elapsed_ms();
        let e = std::mem::take(&mut self.entry);
        self.journal.record(e, &self.audio, self.rate);
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        if !self.done {
            self.entry.route = "interrupted".into();
        }
        self.write();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(max: usize, audio: usize) -> JournalSection {
        JournalSection {
            enabled: true,
            max_entries: max,
            keep_audio: audio,
            text: true,
        }
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dv-journal-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn wakes_are_appended_and_capped() {
        let d = tmp("wakes");
        let j = Journal::new(cfg(3, 0), Some(d.clone()));
        let w = Wake {
            at: 1,
            score: 0.95,
            threshold: 0.9,
            action: "call".into(),
            ..Default::default()
        };
        j.wake(&w);
        j.wake(&Wake { at: 2, ..w.clone() });
        let s = std::fs::read_to_string(d.join(WAKES)).unwrap();
        let got: Vec<Wake> = s
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], w);
        // Предел: файл обрезается до последней половины целыми строками.
        let p = d.join("cap.jsonl");
        for i in 0..100 {
            append_capped(&p, &format!("{{\"n\":{i}}}"), 400);
        }
        let s = std::fs::read_to_string(&p).unwrap();
        assert!(s.len() <= 400 + 20, "{}", s.len());
        assert!(
            s.ends_with("{\"n\":99}\n") && s.starts_with("{\"n\":"),
            "{s}"
        );
        // Выключенный журнал ничего не пишет.
        let off = tmp("wakes-off");
        let j = Journal::new(
            JournalSection {
                enabled: false,
                ..cfg(3, 0)
            },
            Some(off.clone()),
        );
        j.wake(&w);
        assert!(!off.join(WAKES).exists());
    }

    #[test]
    fn wake_clips_are_saved_and_capped() {
        let d = tmp("wake-clips");
        let j = Journal::new(cfg(3, 0), Some(d.clone()));
        let w = Wake {
            score: 0.42,
            threshold: 0.9,
            action: "near".into(),
            offset_ms: 2000,
            ..Default::default()
        };
        for at in [10, 20, 30] {
            j.wake_clip(Wake { at, ..w.clone() }, b"RIFF".to_vec(), 2);
        }
        let mut files: Vec<String> = std::fs::read_dir(d.join(WAKE_AUDIO_DIR))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        assert_eq!(files, ["20.wav", "30.wav"]);
        let s = std::fs::read_to_string(d.join(WAKES)).unwrap();
        let last: Wake = serde_json::from_str(s.lines().last().unwrap()).unwrap();
        assert_eq!(last.clip, "30.wav");
        assert_eq!(last.offset_ms, 2000);
        assert_eq!(s.lines().count(), 3);
    }

    #[test]
    fn keeps_last_entries_and_audio_across_restart() {
        let d = tmp("keep");
        let j = Arc::new(Journal::new(cfg(3, 2), Some(d.clone())));
        for i in 0..7 {
            let mut dr = Draft::new(Arc::clone(&j), "pipeline", vec![100; 1600], 16_000);
            dr.entry.heard = format!("фраза {i}");
            dr.finish("llm");
        }
        let l = j.list(10);
        assert_eq!(l.len(), 3);
        assert_eq!(l[0].heard, "фраза 6");
        assert_eq!(l[0].audio_ms, 100);
        let wavs = std::fs::read_dir(d.join(AUDIO_DIR)).unwrap().count();
        assert_eq!(wavs, 2);
        assert!(j.audio_path(l[0].id).is_some());
        assert!(j.audio_path(l[2].id).is_none());
        // Файл не растёт бесконечно и читается после перезапуска.
        let lines = std::fs::read_to_string(d.join(FILE))
            .unwrap()
            .lines()
            .count();
        assert!(lines <= 6, "{lines}");
        let j2 = Journal::new(cfg(3, 2), Some(d.clone()));
        assert_eq!(j2.list(10), l);
    }

    #[test]
    fn dropped_draft_is_interrupted() {
        let j = Arc::new(Journal::new(cfg(10, 0), None));
        {
            let mut dr = Draft::new(Arc::clone(&j), "pipeline", vec![], 16_000);
            dr.entry.heard = "стоп".into();
        }
        let l = j.list(10);
        assert_eq!(l[0].route, "interrupted");
        assert_eq!(l[0].heard, "стоп");
        assert!(!l[0].audio);
    }

    #[test]
    fn text_off_hides_words() {
        let mut c = cfg(10, 0);
        c.text = false;
        let j = Arc::new(Journal::new(c, None));
        let mut dr = Draft::new(Arc::clone(&j), "pipeline", vec![], 16_000);
        dr.entry.heard = "секрет".into();
        dr.entry.reply = "ответ".into();
        dr.finish("llm");
        let l = j.list(1);
        assert_eq!(l[0].heard, "…");
        assert_eq!(l[0].reply, "…");
    }
}
