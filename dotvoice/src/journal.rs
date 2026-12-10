//! Журнал разговоров: что колонка услышала, что сделала и что ответила.
//! Нужен, чтобы разбирать «меня не так поняли»: текст распознавания, путь
//! (локальная команда или модель), инструменты, ответ, тайминги и звук фразы.
//!
//! Файлы в [assistant] state_dir:
//! - `journal.jsonl` — по строке на ход, хранятся последние `max_entries`;
//! - `journal-audio/<id>.wav` — звук фразы (16 кГц моно), последние `keep_audio`.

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
                    save_audio(&d, id, &wav, keep);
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

/// Звук фразы и чистка: оставить `keep` последних по номеру.
fn save_audio(d: &std::path::Path, id: u64, wav: &[u8], keep: usize) {
    let dir = d.join(AUDIO_DIR);
    if std::fs::create_dir_all(&dir).is_err() {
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
