//! Файлы состояния в [assistant] state_dir: JSON, запись через временный файл.
//! Без папки (тесты) состояние живёт только в памяти.

use anyhow::{Context, Result};
use serde::{Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct StateDir(Option<PathBuf>);

impl StateDir {
    pub fn new(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("state_dir {}", dir.display()))?;
        Ok(Self(Some(dir.to_path_buf())))
    }

    /// Состояние только в памяти.
    pub fn memory() -> Self {
        Self(None)
    }

    /// Папка состояния (None — только в памяти).
    pub fn path(&self) -> Option<&Path> {
        self.0.as_deref()
    }

    pub fn load<T: DeserializeOwned + Default>(&self, name: &str) -> T {
        let Some(d) = &self.0 else {
            return T::default();
        };
        let p = d.join(name);
        // Ещё не записанное фоновым потоком — свежее, чем файл на диске.
        let bytes = match io::pending(&p) {
            Some(b) => Ok(b.to_vec()),
            None => std::fs::read(&p),
        };
        match bytes {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                tracing::warn!(
                    "{}",
                    crate::tr!(
                        "{}: битый файл, начинаю с пустого: {e}",
                        "{}: broken file, starting empty: {e}",
                        p.display()
                    )
                );
                T::default()
            }),
            Err(_) => T::default(),
        }
    }

    pub fn save<T: Serialize>(&self, name: &str, v: &T) {
        self.write(name, v, true)
    }

    /// Без отступов: для больших массивов чисел (история ресурсов).
    pub fn save_compact<T: Serialize>(&self, name: &str, v: &T) {
        self.write(name, v, false)
    }

    fn write<T: Serialize>(&self, name: &str, v: &T, pretty: bool) {
        let Some(d) = &self.0 else { return };
        let p = d.join(name);
        let bytes = match if pretty {
            serde_json::to_vec_pretty(v)
        } else {
            serde_json::to_vec(v)
        } {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(
                    "{}",
                    crate::tr!("не записать {}: {e}", "cannot write {}: {e}", p.display())
                );
                return;
            }
        };
        // В рантайме tokio файл пишет отдельный поток: fsync на eMMC Echo
        // занимает десятки миллисекунд, а рабочих потоков tokio на колонке
        // два, и на них же такт звука. Вне tokio (тесты, утилиты) — сразу.
        if tokio::runtime::Handle::try_current().is_ok() {
            io::replace(p, bytes);
        } else {
            write_file(&p, &bytes);
        }
    }
}

/// Записать файл целиком: временный файл, fsync, rename.
fn write_file(p: &Path, bytes: &[u8]) {
    let Some(d) = p.parent() else { return };
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("state");
    let tmp = d.join(tmp_name(name));
    let r = (|| -> Result<()> {
        // fsync до rename: при выдёргивании питания Echo не остаётся пустой файл.
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, p)?;
        Ok(())
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        tracing::warn!(
            "{}",
            crate::tr!(
                "не записать {}: {e:#}",
                "cannot write {}: {e:#}",
                p.display()
            )
        );
    }
}

/// Дождаться, пока фоновый поток запишет всё из очереди (перед выходом).
pub fn flush() {
    io::flush();
}

/// Выполнить работу с файлами в фоновом потоке, по порядку с записями
/// состояния. Вне рантайма tokio — сразу.
pub fn background(job: impl FnOnce() + Send + 'static) {
    if tokio::runtime::Handle::try_current().is_ok() {
        io::run(Box::new(job));
    } else {
        job();
    }
}

/// Один поток ОС для записи файлов: очередь по порядку, а повторные записи
/// одного файла схлопываются в последнюю.
mod io {
    use std::collections::{HashMap, VecDeque};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    enum Job {
        Replace(PathBuf),
        Run(Box<dyn FnOnce() + Send>),
    }

    #[derive(Default)]
    struct Queue {
        jobs: VecDeque<Job>,
        /// Последнее содержимое файлов, ещё не легшее на диск.
        pending: HashMap<PathBuf, Arc<[u8]>>,
        busy: bool,
    }

    struct Io {
        q: Mutex<Queue>,
        work: Condvar,
        idle: Condvar,
    }

    fn io() -> &'static Io {
        static IO: OnceLock<&'static Io> = OnceLock::new();
        IO.get_or_init(|| {
            let io: &'static Io = Box::leak(Box::new(Io {
                q: Mutex::new(Queue::default()),
                work: Condvar::new(),
                idle: Condvar::new(),
            }));
            std::thread::Builder::new()
                .name("dotvoice-io".into())
                .spawn(move || worker(io))
                .expect("поток записи файлов");
            io
        })
    }

    fn worker(io: &'static Io) {
        let mut q = io.q.lock().unwrap();
        loop {
            let Some(job) = q.jobs.pop_front() else {
                q.busy = false;
                io.idle.notify_all();
                q = io.work.wait(q).unwrap();
                continue;
            };
            q.busy = true;
            match job {
                Job::Replace(p) => {
                    let Some(bytes) = q.pending.get(&p).cloned() else {
                        continue;
                    };
                    drop(q);
                    super::write_file(&p, &bytes);
                    q = io.q.lock().unwrap();
                    if q.pending.get(&p).is_some_and(|b| Arc::ptr_eq(b, &bytes)) {
                        q.pending.remove(&p);
                    } else if q.pending.contains_key(&p) {
                        // Пока писали, пришла новая версия: записать и её.
                        q.jobs.push_back(Job::Replace(p));
                    }
                }
                Job::Run(f) => {
                    drop(q);
                    f();
                    q = io.q.lock().unwrap();
                }
            }
        }
    }

    pub fn replace(p: PathBuf, bytes: Vec<u8>) {
        let io = io();
        let mut q = io.q.lock().unwrap();
        if q.pending.insert(p.clone(), bytes.into()).is_none() {
            q.jobs.push_back(Job::Replace(p));
        }
        io.work.notify_one();
    }

    pub fn run(f: Box<dyn FnOnce() + Send>) {
        let io = io();
        io.q.lock().unwrap().jobs.push_back(Job::Run(f));
        io.work.notify_one();
    }

    pub fn pending(p: &Path) -> Option<Arc<[u8]>> {
        let io = io();
        io.q.lock().unwrap().pending.get(p).cloned()
    }

    pub fn flush() {
        let io = io();
        let mut q = io.q.lock().unwrap();
        while !q.jobs.is_empty() || q.busy {
            q = io.idle.wait(q).unwrap();
        }
    }
}

/// Своё имя временного файла на каждую запись: две задачи, сохраняющие один
/// файл одновременно, не пишут в общий .tmp и не крадут его друг у друга.
pub fn tmp_name(name: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    format!(".{name}.tmp.{}.{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_saves_of_one_file_all_land() {
        let d = std::env::temp_dir().join(format!("dotvoice-state-{}", std::process::id()));
        let st = StateDir::new(&d).unwrap();
        std::thread::scope(|s| {
            for i in 0..8 {
                let st = &st;
                s.spawn(move || {
                    for j in 0..20 {
                        st.save("x.json", &(i * 100 + j));
                    }
                });
            }
        });
        // Файл цел, временных не осталось.
        let v: i32 = st.load("x.json");
        assert!(v % 100 == 19, "{v}");
        let left = std::fs::read_dir(&d).unwrap().count();
        assert_eq!(left, 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// В tokio запись уходит в фоновый поток, но чтение сразу видит новое,
    /// а flush кладёт на диск последнюю версию.
    #[tokio::test]
    async fn background_save_is_visible_and_flushes_last() {
        let d = std::env::temp_dir().join(format!("dotvoice-state-bg-{}", std::process::id()));
        let st = StateDir::new(&d).unwrap();
        for i in 0..50 {
            st.save("y.json", &i);
            let v: i32 = st.load("y.json");
            assert_eq!(v, i);
        }
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&done);
        background(move || flag.store(true, std::sync::atomic::Ordering::SeqCst));
        flush();
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
        let on_disk: i32 = serde_json::from_slice(&std::fs::read(d.join("y.json")).unwrap()).unwrap();
        assert_eq!(on_disk, 49);
        let left = std::fs::read_dir(&d).unwrap().count();
        assert_eq!(left, 1);
        let _ = std::fs::remove_dir_all(&d);
    }
}
