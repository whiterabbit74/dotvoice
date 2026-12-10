//! AirPlay 1 (classic) через shairport-sync.
//!
//! shairport-sync (`-o pipe -- <fifo>`) пишет в fifo сырой PCM s16le
//! 44.1 кГц стерео, пока телефон играет. Мы держим fifo открытым на чтение:
//! пошли данные — начинаем поток в Media (играет колонка), тишина дольше
//! `idle_s` — заканчиваем. «Стоп» голосом/в вебе
//! глушит поток до следующей паузы на телефоне.
//!
//! По желанию dotvoice сам запускает shairport-sync (`command`) и
//! перезапускает его при падении.

use crate::config::AirplaySection;
use crate::dsp::{Resampler, downmix};
use crate::media::{CHUNK, Media, RATE};
use anyhow::{Context, Result, bail};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{Notify, mpsc};

/// Частота shairport-sync в режиме pipe.
pub const IN_RATE: u32 = 44_100;

/// Байты s16le стерео 44.1 кГц -> моно 48 кГц, кусками по CHUNK.
pub struct PcmIn {
    rest: Vec<u8>,
    rs: Resampler,
    out: Vec<i16>,
}

impl Default for PcmIn {
    fn default() -> Self {
        Self::new()
    }
}

impl PcmIn {
    pub fn new() -> Self {
        Self {
            rest: Vec::new(),
            rs: Resampler::new(IN_RATE, RATE),
            out: Vec::new(),
        }
    }

    /// Добавить байты; вернуть готовые куски по CHUNK сэмплов.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Vec<i16>> {
        self.rest.extend_from_slice(bytes);
        let whole = self.rest.len() / 4 * 4;
        let st: Vec<i16> = self.rest[..whole]
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        self.rest.drain(..whole);
        let mono = downmix(&st, 2);
        self.out.extend(self.rs.process(&mono));
        let mut chunks = Vec::new();
        while self.out.len() >= CHUNK {
            chunks.push(self.out.drain(..CHUNK).collect());
        }
        chunks
    }

    /// Остаток (конец потока).
    pub fn flush(&mut self) -> Option<Vec<i16>> {
        self.rest.clear();
        (!self.out.is_empty()).then(|| std::mem::take(&mut self.out))
    }
}

/// Что делать с куском данных из fifo.
#[derive(Debug, PartialEq)]
pub enum Gate {
    /// Начать новый поток.
    Start,
    /// Продолжить текущий.
    Feed,
    /// Пользователь остановил: молчать до паузы.
    Muted,
}

/// Состояние сеанса AirPlay по активности fifo (без часов внутри, для тестов).
#[derive(Default)]
pub struct Session {
    active: bool,
    muted: bool,
    last: Option<Instant>,
}

impl Session {
    pub fn on_data(&mut self, now: Instant) -> Gate {
        self.last = Some(now);
        if self.muted {
            return Gate::Muted;
        }
        if self.active {
            Gate::Feed
        } else {
            self.active = true;
            Gate::Start
        }
    }

    /// true = сеанс закончился по тишине.
    pub fn on_idle(&mut self, now: Instant, idle: Duration) -> bool {
        let quiet = self.last.is_some_and(|l| now.duration_since(l) >= idle);
        if !quiet {
            return false;
        }
        self.last = None;
        self.muted = false;
        std::mem::replace(&mut self.active, false)
    }

    /// Поток остановили снаружи (голосом, в вебе).
    pub fn stopped(&mut self) {
        if self.active {
            self.active = false;
            self.muted = true;
        }
    }

    /// Явный старт снаружи (например, команда Spotify Web API) снимает заглушку.
    pub fn unmute(&mut self) {
        self.muted = false;
    }
}

/// Создать fifo с правами `mode`, если его нет. Симлинк или обычный файл на
/// этом месте — ошибка (иначе писатель перезапишет чужой файл звуком).
pub fn ensure_fifo(path: &str, mode: u32) -> Result<()> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_fifo() => {
            if m.permissions().mode() & 0o777 != mode {
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).ok();
            }
            return Ok(());
        }
        Ok(_) => bail!(crate::tr!(
            "{path} есть, но это не fifo",
            "{path} exists but is not a fifo"
        )),
        Err(_) => {}
    }
    if let Some(dir) = std::path::Path::new(path).parent() {
        std::fs::create_dir_all(dir).ok();
    }
    let c = std::ffi::CString::new(path).context(crate::trs!("путь fifo", "fifo path"))?;
    // SAFETY: c — корректная C-строка.
    let rc = unsafe { libc::mkfifo(c.as_ptr(), mode as libc::mode_t) };
    if rc != 0 {
        bail!("mkfifo {path}: {}", std::io::Error::last_os_error());
    }
    // mkfifo урезает права по umask: выставить точно.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).ok();
    Ok(())
}

enum Ev {
    Data(Vec<u8>),
    Tick,
}

/// Читать fifo в отдельном потоке ОС: данные или «тик» раз в 300 мс.
fn reader(path: String, label: &'static str, tx: mpsc::Sender<Ev>) {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let mut buf = vec![0u8; 16 * 1024];
    while !tx.is_closed() {
        let f = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!("{label}: {path}: {e}");
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
        };
        let fd = f.as_raw_fd();
        loop {
            let mut p = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: p живёт до конца вызова.
            let n = unsafe { libc::poll(&mut p, 1, 300) };
            if n == 0 {
                if tx.blocking_send(Ev::Tick).is_err() {
                    return;
                }
                continue;
            }
            // SAFETY: buf длиной buf.len().
            let r = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if r > 0 {
                if tx
                    .blocking_send(Ev::Data(buf[..r as usize].to_vec()))
                    .is_err()
                {
                    return;
                }
            } else if r == 0 || p.revents & libc::POLLHUP != 0 {
                // Писатель закрыл fifo (перезапуск приёмника): открыть заново.
                let _ = tx.blocking_send(Ev::Tick);
                std::thread::sleep(Duration::from_millis(300));
                break;
            } else {
                let e = std::io::Error::last_os_error();
                if e.kind() != std::io::ErrorKind::WouldBlock
                    && e.kind() != std::io::ErrorKind::Interrupted
                {
                    tracing::warn!(
                        "{}",
                        crate::tr!(
                            "{label}: чтение {path}: {e}",
                            "{label}: reading {path}: {e}"
                        )
                    );
                    std::thread::sleep(Duration::from_secs(1));
                    break;
                }
            }
        }
    }
}

pub type LineCallback = Arc<dyn Fn(&str) + Send + Sync>;
pub type TickCallback = Arc<dyn Fn() + Send + Sync>;

/// Дочерний процесс, который пишет PCM в fifo (shairport-sync, Soloist, librespot).
pub struct ChildSpec {
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Сигнал принудительного перезапуска (без задержки backoff).
    pub restart: Option<Arc<Notify>>,
    /// Построчный разбор stdout/stderr дочернего процесса.
    pub on_line: Option<LineCallback>,
    /// Периодический тик (раз в 30 с), пока процесс жив.
    pub on_tick: Option<TickCallback>,
}

/// Описание fifo-источника звука (s16le 44.1 кГц стерео -> Media).
pub struct FifoSource {
    pub label: &'static str,
    pub kind: &'static str,
    pub title: &'static str,
    pub thread_name: &'static str,
    pub pipe: String,
    pub idle_s: u32,
    pub child: Option<ChildSpec>,
    /// Флаг снятия заглушки при явном запуске воспроизведения снаружи.
    pub unmute: Option<Arc<AtomicBool>>,
}

/// Аргументы shairport-sync.
pub fn command_args(cfg: &AirplaySection) -> Vec<String> {
    vec![
        "-a".into(),
        cfg.name.clone(),
        "-p".into(),
        cfg.port.to_string(),
        "-o".into(),
        "pipe".into(),
        "--".into(),
        cfg.pipe.clone(),
    ]
}

async fn wait_notify(n: &Option<Arc<Notify>>) {
    match n {
        Some(n) => n.notified().await,
        None => std::future::pending().await,
    }
}

async fn stop_child(ch: &mut tokio::process::Child) {
    if let Some(pid) = ch.id() {
        // SAFETY: pid — живой дочерний процесс, созданный нами.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
    if tokio::time::timeout(Duration::from_secs(2), ch.wait())
        .await
        .is_err()
    {
        let _ = ch.start_kill();
        let _ = ch.wait().await;
    }
}

/// Держать дочерний процесс запущенным; перезапускать при падении или сигнале `restart`.
async fn supervise_child(label: &'static str, spec: ChildSpec) {
    let mut backoff = 2u64;
    loop {
        let started = Instant::now();
        let mut c = tokio::process::Command::new(&spec.command);
        c.args(&spec.args)
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null());
        if spec.on_line.is_some() {
            c.stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
        }
        // Умер dotvoice (SIGTERM/SIGKILL) — умирает и дочерний процесс, иначе
        // он держит порты и новый запуск не поднимется.
        // SAFETY: в pre_exec только prctl, без выделения памяти.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        unsafe {
            c.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let mut forced_restart = false;
        match c.spawn() {
            Ok(mut ch) => {
                tracing::info!(
                    cmd = %spec.command,
                    "{}",
                    crate::tr!("{label}: процесс запущен", "{label}: process started")
                );
                if let Some(cb) = &spec.on_line {
                    if let Some(out) = ch.stdout.take() {
                        let cb = Arc::clone(cb);
                        tokio::spawn(async move {
                            let mut lines = BufReader::new(out).lines();
                            while let Ok(Some(line)) = lines.next_line().await {
                                cb(&line);
                            }
                        });
                    }
                    if let Some(err) = ch.stderr.take() {
                        let cb = Arc::clone(cb);
                        tokio::spawn(async move {
                            let mut lines = BufReader::new(err).lines();
                            while let Ok(Some(line)) = lines.next_line().await {
                                cb(&line);
                            }
                        });
                    }
                }
                let mut tick = tokio::time::interval_at(
                    tokio::time::Instant::now() + Duration::from_secs(30),
                    Duration::from_secs(30),
                );
                loop {
                    tokio::select! {
                        st = ch.wait() => {
                            tracing::warn!(
                                "{}",
                                crate::tr!(
                                    "{label}: процесс завершился: {st:?}",
                                    "{label}: process exited: {st:?}"
                                )
                            );
                            break;
                        }
                        _ = wait_notify(&spec.restart) => {
                            tracing::info!(
                                "{}",
                                crate::tr!(
                                    "{label}: перезапуск процесса по запросу",
                                    "{label}: restarting the process on request"
                                )
                            );
                            stop_child(&mut ch).await;
                            forced_restart = true;
                            break;
                        }
                        _ = tick.tick(), if spec.on_tick.is_some() => {
                            if let Some(cb) = &spec.on_tick {
                                cb();
                            }
                        }
                    }
                }
            }
            Err(e) => tracing::warn!(
                "{}",
                crate::tr!(
                    "{label}: не запустить {}: {e}",
                    "{label}: cannot start {}: {e}",
                    spec.command
                )
            ),
        }
        if forced_restart {
            backoff = 2;
            continue;
        }
        if started.elapsed() > Duration::from_secs(60) {
            backoff = 2;
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(backoff)) => {
                backoff = (backoff * 2).min(60);
            }
            _ = wait_notify(&spec.restart) => {
                backoff = 2;
            }
        }
    }
}

/// Общий цикл fifo -> Media (переиспользуется для AirPlay и Spotify).
/// Если два источника начинают играть одновременно — побеждает начавший позже:
/// `Media::play_live` увеличивает `run_id`, и прежний источник уступает до паузы.
pub async fn run_fifo(src: FifoSource, media: Arc<Media>) -> Result<()> {
    // Писателя запускаем сами (тот же пользователь) — fifo только наш, 0600.
    // Внешний писатель (shairport-sync в другом контейнере) — 0622.
    ensure_fifo(&src.pipe, if src.child.is_some() { 0o600 } else { 0o622 })?;
    let label = src.label;
    if let Some(child) = src.child {
        tokio::spawn(supervise_child(label, child));
    }
    let (tx, mut rx) = mpsc::channel::<Ev>(64);
    let path = src.pipe.clone();
    std::thread::Builder::new()
        .name(src.thread_name.into())
        .spawn(move || reader(path, label, tx))
        .with_context(|| crate::tr!("поток {label}", "thread {label}"))?;
    let idle = Duration::from_secs(src.idle_s as u64);
    let mut s = Session::default();
    let mut pcm = PcmIn::new();
    // (отправитель PCM, run_id в Media)
    let mut out: Option<(mpsc::Sender<Vec<i16>>, u64)> = None;
    // Выброшенные куски (слушатель не успевал): в лог раз в минуту, иначе
    // редкие пропуски звука не видно в диагностике.
    let mut dropped = 0u64;
    let mut dropped_at = Instant::now();
    while let Some(ev) = rx.recv().await {
        let now = Instant::now();
        if let Some((_, run)) = &out
            && media.run_id() != *run
        {
            // Поток заменили (например, другим источником) или остановили снаружи.
            out = None;
            s.stopped();
        }
        match ev {
            Ev::Tick => {
                if s.on_idle(now, idle) {
                    if let Some((tx, _)) = out.take() {
                        if let Some(rest) = pcm.flush() {
                            let _ = tx.send(rest).await;
                        }
                        tracing::info!("{}", crate::tr!("{label}: конец", "{label}: end"));
                    }
                    pcm = PcmIn::new();
                }
            }
            Ev::Data(b) => {
                if let Some(flag) = &src.unmute
                    && flag.swap(false, Ordering::SeqCst)
                {
                    s.unmute();
                }
                match s.on_data(now) {
                    Gate::Muted => {}
                    g => {
                        if g == Gate::Start || out.is_none() {
                            match media.play_live(src.kind, src.title, "") {
                                Ok(tx) => out = Some((tx, media.run_id())),
                                Err(e) => {
                                    tracing::warn!("{label}: {e:#}");
                                    s.stopped();
                                    continue;
                                }
                            }
                        }
                        if let Some((tx, _)) = &out {
                            for c in pcm.feed(&b) {
                                // Не ждём медленного слушателя: лучше пропуск, чем
                                // забитый fifo у приёмника.
                                if tx.try_send(c).is_err() {
                                    dropped += 1;
                                }
                            }
                            if dropped > 0 && dropped_at.elapsed() >= Duration::from_secs(60) {
                                tracing::warn!(
                                    dropped,
                                    "{}",
                                    crate::tr!(
                                        "{label}: выброшены куски звука: очередь полна (с прошлой записи)",
                                        "{label}: audio chunks dropped: queue full (since the last entry)"
                                    )
                                );
                                dropped = 0;
                                dropped_at = Instant::now();
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Главный цикл AirPlay: fifo -> Media.
pub async fn run(cfg: AirplaySection, media: Arc<Media>) -> Result<()> {
    let child = cfg.command.as_ref().map(|cmd| ChildSpec {
        command: cmd.clone(),
        args: command_args(&cfg),
        env: vec![],
        restart: None,
        on_line: None,
        on_tick: None,
    });
    run_fifo(
        FifoSource {
            label: "AirPlay",
            kind: "airplay",
            title: "AirPlay",
            thread_name: "airplay-fifo",
            pipe: cfg.pipe,
            idle_s: cfg.idle_s,
            child,
            unmute: None,
        },
        media,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_in_rate_and_chunks() {
        let mut p = PcmIn::new();
        // 1 с стерео 44.1 кГц, по кускам нечётной длины.
        let mut bytes = Vec::new();
        for i in 0..IN_RATE {
            let v = ((i as f32 * 0.05).sin() * 8000.0) as i16;
            bytes.extend_from_slice(&v.to_le_bytes());
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let mut n = 0usize;
        for part in bytes.chunks(1001) {
            for c in p.feed(part) {
                assert_eq!(c.len(), CHUNK);
                n += c.len();
            }
        }
        n += p.flush().map_or(0, |r| r.len());
        assert!((n as i64 - RATE as i64).abs() < 50, "{n}");
    }

    #[test]
    fn session_gate() {
        let t0 = Instant::now();
        let idle = Duration::from_secs(3);
        let mut s = Session::default();
        assert!(!s.on_idle(t0, idle));
        assert_eq!(s.on_data(t0), Gate::Start);
        assert_eq!(s.on_data(t0 + Duration::from_secs(1)), Gate::Feed);
        assert!(!s.on_idle(t0 + Duration::from_secs(2), idle));
        assert!(s.on_idle(t0 + Duration::from_secs(5), idle));
        assert_eq!(s.on_data(t0 + Duration::from_secs(6)), Gate::Start);
        s.stopped();
        assert_eq!(s.on_data(t0 + Duration::from_secs(7)), Gate::Muted);
        assert!(!s.on_idle(t0 + Duration::from_secs(8), idle));
        assert!(!s.on_idle(t0 + Duration::from_secs(9), idle));
        assert!(!s.on_idle(t0 + Duration::from_secs(10), idle));
        assert_eq!(s.on_data(t0 + Duration::from_secs(20)), Gate::Start);
    }

    #[test]
    fn fifo_mode_and_symlink() {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        let d = std::env::temp_dir().join(format!("dv-fifo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("pipe");
        let ps = p.to_str().unwrap();
        ensure_fifo(ps, 0o622).unwrap();
        // Уже есть с другими правами: права ужимаются.
        ensure_fifo(ps, 0o600).unwrap();
        let m = std::fs::symlink_metadata(&p).unwrap();
        assert!(m.file_type().is_fifo());
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
        // Симлинк на чужой файл — ошибка, цель не трогается.
        let target = d.join("victim");
        std::fs::write(&target, b"x").unwrap();
        let link = d.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(ensure_fifo(link.to_str().unwrap(), 0o600).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"x");
        std::fs::remove_dir_all(&d).ok();
    }
}
