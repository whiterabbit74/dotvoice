//! Часы Echo: автоматическая синхронизация по SNTP (запасной путь — HTTP Date)
//! и перевод системного CLOCK_REALTIME.
//!
//! Под emOS Echo грузится с 2010-м годом, отдельного ntpd на устройстве нет:
//! без точных часов не проходит проверка TLS-сертификатов, врут будильники,
//! ночной режим и почасовые траты. Поэтому dotvoice синхронизирует время при
//! старте edge и затем каждый час (с повтором при ошибке), а состояние отдаёт
//! на веб-страницу с возможностью ручной синхронизации.

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;

/// Порог автоперевода часов при фоновой синхронизации.
pub const STEP_THRESHOLD: Duration = Duration::from_secs(2);
/// Порог перевода при ручной синхронизации по кнопке.
pub const MANUAL_STEP_THRESHOLD: Duration = Duration::from_millis(500);
/// Интервал периодической автосинхронизации после успеха.
pub const SYNC_INTERVAL: Duration = Duration::from_secs(3600);
/// Раньше этого времени ответ сервера считается мусором (2026-12-01).
pub const FLOOR_UNIX: i64 = 1_796_083_200;
/// 2037-12-31: дальше 32-битный time_t на armv7 musl переполняется,
/// а такое «время» от сервера — подделка или сбой.
pub const CEILING_UNIX: i64 = 2_145_830_400;

/// Время от сервера похоже на правду.
fn plausible(ms: i64) -> bool {
    (FLOOR_UNIX..CEILING_UNIX).contains(&(ms / 1000))
}
const NTP_EPOCH_OFFSET: i64 = 2_208_988_800;

const HTTP_DATE_FALLBACKS: &[&str] = &[
    "http://connectivitycheck.gstatic.com/generate_204",
    "http://clients3.google.com/generate_204",
];

/// Нужно ли переводить часы на `server_ms` при своих `now_ms`.
pub fn should_step(now_ms: i64, server_ms: i64) -> bool {
    should_step_with(now_ms, server_ms, STEP_THRESHOLD)
}

pub fn should_step_with(now_ms: i64, server_ms: i64, threshold: Duration) -> bool {
    plausible(server_ms)
        && (server_ms - now_ms).unsigned_abs() >= threshold.as_millis() as u64
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Время из ответа SNTP (48 байт): transmit timestamp, мс Unix.
pub fn parse_sntp(b: &[u8]) -> Result<i64> {
    if b.len() < 48 {
        bail!(crate::tr!("короткий ответ NTP", "short NTP reply"));
    }
    let mode = b[0] & 0x7;
    let stratum = b[1];
    if mode != 4 || stratum == 0 || stratum > 15 {
        bail!("NTP: mode {mode}, stratum {stratum}");
    }
    let secs = u32::from_be_bytes([b[40], b[41], b[42], b[43]]) as i64;
    let frac = u32::from_be_bytes([b[44], b[45], b[46], b[47]]) as i64;
    // Эра 1 (после 2036): старший бит 0 значит следующий цикл.
    let secs = if secs & 0x8000_0000 == 0 {
        secs + (1 << 32)
    } else {
        secs
    };
    Ok((secs - NTP_EPOCH_OFFSET) * 1000 + ((frac * 1000) >> 32))
}

/// Один запрос SNTP, мс Unix с поправкой на половину задержки.
pub async fn sntp(server: &str) -> Result<i64> {
    let sock = tokio::net::UdpSocket::bind("0.0.0.0:0").await?;
    sock.connect(server)
        .await
        .with_context(|| format!("NTP {server}"))?;
    let mut req = [0u8; 48];
    req[0] = 0x23; // LI 0, версия 4, клиент
    // Случайный transmit timestamp: сервер обязан вернуть его в originate,
    // так чужой UDP-ответ не пройдёт.
    let nonce: [u8; 8] = rand::random();
    req[40..48].copy_from_slice(&nonce);
    let t0 = std::time::Instant::now();
    sock.send(&req).await?;
    let mut buf = [0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(3), sock.recv(&mut buf))
        .await
        .map_err(|_| {
            anyhow!(crate::tr!(
                "NTP {server}: нет ответа",
                "NTP {server}: no reply"
            ))
        })??;
    let half = t0.elapsed().as_millis() as i64 / 2;
    if n < 48 || buf[24..32] != nonce {
        bail!(crate::tr!(
            "NTP {server}: ответ не на наш запрос",
            "NTP {server}: the reply is not for our request"
        ));
    }
    Ok(parse_sntp(&buf[..n])? + half)
}

/// Запасной путь: заголовок Date простого HTTP (без TLS — ему часы не нужны).
pub async fn http_date(url: &str) -> Result<i64> {
    let r = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .head(url)
        .send()
        .await?;
    let d = r
        .headers()
        .get(reqwest::header::DATE)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| anyhow!(crate::tr!("нет Date", "no Date header")))?;
    let ts = jiff::fmt::rfc2822::parse(d).context("Date")?.timestamp();
    Ok(ts.as_millisecond())
}

fn step(ms: i64) -> std::result::Result<(), std::io::Error> {
    let ts = libc::timespec {
        tv_sec: (ms / 1000) as _, // 32-бит time_t на armv7 musl: до 2038 г.
        tv_nsec: ((ms.rem_euclid(1000)) * 1_000_000) as _,
    };
    // SAFETY: указатель на локальную структуру, вызов без побочных эффектов в памяти.
    let rc = unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &ts) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Узнать точное время с одного из NTP-серверов или по HTTP Date.
pub async fn query(servers: &[String]) -> Result<(i64, String)> {
    let mut last = anyhow!(crate::tr!("нет серверов", "no servers"));
    for s in servers {
        match sntp(s).await {
            Ok(ms) if plausible(ms) => return Ok((ms, s.clone())),
            Ok(ms) => {
                last = anyhow!(crate::tr!(
                    "NTP {s}: странное время {ms}",
                    "NTP {s}: odd time {ms}"
                ))
            }
            Err(e) => last = e,
        }
    }
    for url in HTTP_DATE_FALLBACKS {
        match http_date(url).await {
            Ok(ms) if plausible(ms) => {
                let host = url
                    .strip_prefix("http://")
                    .and_then(|s| s.split('/').next())
                    .unwrap_or(url);
                return Ok((ms, format!("http:{host}")));
            }
            Ok(ms) => {
                last = anyhow!(crate::tr!(
                    "HTTP {url}: странное время {ms}",
                    "HTTP {url}: odd time {ms}"
                ))
            }
            Err(e) => last = e.context(last.to_string()),
        }
    }
    Err(last)
}

/// Узнать время и при необходимости перевести часы. true = переведены.
pub async fn sync(servers: &[String]) -> Result<bool> {
    let (ms, source) = query(servers).await?;
    let before = now_ms();
    if !should_step(before, ms) {
        return Ok(false);
    }
    step(ms).map_err(|e| anyhow!("clock_settime: {e}"))?;
    tracing::info!(
        source = %source,
        drift_ms = ms - before,
        "{}", crate::tr!("часы переведены", "clock set"));
    Ok(true)
}

/// При старте edge: несколько попыток (сеть может подняться позже), потом раз в час.
pub async fn keep_synced(servers: Vec<String>) {
    if servers.is_empty() {
        return;
    }
    let clock = Arc::new(Clock::new(servers, true, true));
    clock.run().await;
}

/// Снимок состояния синхронизации времени для `/api/clock` и `/api/status`.
#[derive(Debug, Clone, Serialize)]
pub struct SyncStatus {
    pub auto_sync: bool,
    pub can_step: bool,
    pub synced: bool,
    pub last_sync_at: Option<i64>,
    pub last_step_at: Option<i64>,
    pub source: Option<String>,
    pub offset_ms: Option<i64>,
    pub last_step_ms: Option<i64>,
    pub stepped: bool,
    pub error: Option<String>,
    pub servers: Vec<String>,
}

#[derive(Default)]
struct Inner {
    synced: bool,
    last_sync_at: Option<i64>,
    last_step_at: Option<i64>,
    source: Option<String>,
    offset_ms: Option<i64>,
    last_step_ms: Option<i64>,
    stepped: bool,
    error: Option<String>,
}

type StepHook = Arc<dyn Fn(i64) + Send + Sync>;

/// Управляемая синхронизация часов с отслеживанием состояния и фоновым циклом.
pub struct Clock {
    servers: Vec<String>,
    can_step: bool,
    auto_sync: AtomicBool,
    inner: Mutex<Inner>,
    on_step: Mutex<Option<StepHook>>,
    wake: Notify,
}

impl Clock {
    pub fn new(servers: Vec<String>, can_step: bool, auto_sync: bool) -> Self {
        Self {
            servers,
            can_step,
            auto_sync: AtomicBool::new(auto_sync),
            inner: Mutex::new(Inner::default()),
            on_step: Mutex::new(None),
            wake: Notify::new(),
        }
    }

    pub fn set_on_step(&self, hook: StepHook) {
        *self.on_step.lock().unwrap() = Some(hook);
    }

    pub fn auto_sync(&self) -> bool {
        self.auto_sync.load(Ordering::Relaxed)
    }

    pub fn set_auto_sync(&self, on: bool) {
        let prev = self.auto_sync.swap(on, Ordering::Relaxed);
        if on && !prev {
            self.wake.notify_one();
        }
    }

    pub fn status(&self) -> SyncStatus {
        let s = self.inner.lock().unwrap();
        SyncStatus {
            auto_sync: self.auto_sync(),
            can_step: self.can_step,
            synced: s.synced,
            last_sync_at: s.last_sync_at,
            last_step_at: s.last_step_at,
            source: s.source.clone(),
            offset_ms: s.offset_ms,
            last_step_ms: s.last_step_ms,
            stepped: s.stepped,
            error: s.error.clone(),
            servers: self.servers.clone(),
        }
    }

    /// Выполнить одну проверку/синхронизацию часов.
    /// `manual = true` использует более чувствительный порог перевода (500 мс).
    pub async fn sync_now(&self, manual: bool) -> Result<SyncStatus> {
        let res = query(&self.servers).await;
        match res {
            Ok((server_ms, source)) => {
                let before = now_ms();
                let delta = server_ms - before;
                let threshold = if manual {
                    MANUAL_STEP_THRESHOLD
                } else {
                    STEP_THRESHOLD
                };
                let mut stepped = false;
                let mut step_err: Option<String> = None;

                if self.can_step && should_step_with(before, server_ms, threshold) {
                    match step(server_ms) {
                        Ok(()) => {
                            stepped = true;
                            tracing::info!(
                                source = %source,
                                drift_ms = delta,
                                manual,
                                "{}", crate::tr!("часы переведены", "clock set"));
                            let hook = self.on_step.lock().unwrap().clone();
                            if let Some(h) = hook {
                                h(delta);
                            }
                        }
                        Err(e) => {
                            let msg = if e.kind() == std::io::ErrorKind::PermissionDenied {
                                crate::tr!(
                                    "время проверено, но нет прав переводить системные часы (нужен root)",
                                    "time checked, but no permission to set the system clock (root needed)"
                                )
                            } else {
                                format!("clock_settime: {e}")
                            };
                            tracing::warn!(
                                source = %source,
                                drift_ms = delta,
                                "{}",
                                crate::tr!("часы: {msg}", "clock: {msg}")
                            );
                            step_err = Some(msg);
                        }
                    }
                } else {
                    tracing::debug!(
                        source = %source,
                        drift_ms = delta,
                        can_step = self.can_step,
                        "{}", crate::tr!("часы проверены", "clock checked"));
                }

                let now_s = now_ms() / 1000;
                {
                    let mut s = self.inner.lock().unwrap();
                    s.synced = true;
                    s.last_sync_at = Some(now_s);
                    s.source = Some(source);
                    s.offset_ms = Some(if stepped { 0 } else { delta });
                    s.stepped = stepped;
                    if stepped {
                        s.last_step_at = Some(now_s);
                        s.last_step_ms = Some(delta);
                    }
                    s.error = step_err;
                }
                Ok(self.status())
            }
            Err(e) => {
                let msg = format!("{e:#}");
                self.inner.lock().unwrap().error = Some(msg);
                Err(e)
            }
        }
    }

    /// Фоновая автосинхронизация: если включена, проверяет при старте и затем раз в час.
    pub async fn run(self: Arc<Self>) {
        if self.servers.is_empty() {
            return;
        }
        let mut pause = Duration::from_secs(5);
        // Если уже успешно синхронизировались до запуска Runtime (при старте edge),
        // первый фоновый тик через SYNC_INTERVAL.
        if self.inner.lock().unwrap().synced {
            tokio::select! {
                _ = tokio::time::sleep(SYNC_INTERVAL) => {}
                _ = self.wake.notified() => {}
            }
        }
        loop {
            if !self.auto_sync() {
                self.wake.notified().await;
                continue;
            }
            match self.sync_now(false).await {
                Ok(st) => {
                    if st.stepped {
                        tracing::info!(
                            source = ?st.source,
                            step_ms = ?st.last_step_ms,
                            "{}", crate::tr!("часы Echo выставлены", "Echo clock set"));
                    }
                    pause = SYNC_INTERVAL;
                }
                Err(e) => {
                    tracing::warn!("{}", crate::tr!("часы: {e:#}", "clock: {e:#}"));
                    pause = (pause * 2).min(Duration::from_secs(300));
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(pause) => {}
                _ = self.wake.notified() => {
                    pause = Duration::from_secs(5);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_step_past_2037() {
        let now = 1_800_000_000_000;
        assert!(should_step(now, now + 3_600_000));
        // 2040 г. на 32-битном time_t стал бы 1904-м.
        assert!(!should_step(now, 2_200_000_000_000));
    }

    #[tokio::test]
    async fn sntp_ignores_answer_to_someone_else() {
        let srv = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = srv.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            let mut b = [0u8; 64];
            for good in [false, true] {
                let (_, peer) = srv.recv_from(&mut b).await.unwrap();
                let mut r = [0u8; 48];
                r[0] = 0x24;
                r[1] = 2;
                if good {
                    r[24..32].copy_from_slice(&b[40..48]);
                }
                let secs = (1_800_000_000i64 + NTP_EPOCH_OFFSET) as u32;
                r[40..44].copy_from_slice(&secs.to_be_bytes());
                srv.send_to(&r, peer).await.unwrap();
            }
        });
        assert!(sntp(&addr).await.is_err());
        let ms = sntp(&addr).await.unwrap();
        assert_eq!(ms / 1000, 1_800_000_000);
    }

    #[test]
    fn step_rule() {
        let now = FLOOR_UNIX * 1000 + 5_000_000;
        assert!(!should_step(now, now + 500));
        assert!(!should_step(now, now + 1_500));
        assert!(should_step(now, now + 2_500));
        assert!(should_step_with(now, now + 600, MANUAL_STEP_THRESHOLD));
        assert!(!should_step_with(now, now + 200, MANUAL_STEP_THRESHOLD));
        assert!(should_step(1_262_304_000_000, now)); // Echo в 2010-м
        assert!(!should_step(now, 0));
        assert!(!should_step(now, 1_262_304_000_000)); // сервер в 2010-м — мусор
    }

    #[test]
    fn sntp_parse() {
        let mut b = [0u8; 48];
        b[0] = 0x24; // версия 4, сервер
        b[1] = 2;
        // 2026-12-02 00:00:00 UTC = 1796169600 Unix.
        let ntp = (1_796_169_600i64 + NTP_EPOCH_OFFSET) as u32;
        b[40..44].copy_from_slice(&ntp.to_be_bytes());
        b[44..48].copy_from_slice(&0x8000_0000u32.to_be_bytes());
        assert_eq!(parse_sntp(&b).unwrap(), 1_796_169_600_500);
        b[1] = 0; // kiss-o'-death
        assert!(parse_sntp(&b).is_err());
    }

    #[tokio::test]
    async fn clock_manager_tracks_local_sntp_status() {
        let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = sock.local_addr().unwrap();
        tokio::spawn(async move {
            let mut b = [0u8; 48];
            let (_, from) = sock.recv_from(&mut b).await.unwrap();
            let mut r = [0u8; 48];
            r[0] = 0x24;
            r[1] = 2;
            r[24..32].copy_from_slice(&b[40..48]); // originate = наш transmit
            let now_s = (now_ms() / 1000).max(FLOOR_UNIX + 100);
            let ntp = (now_s + NTP_EPOCH_OFFSET) as u32;
            r[40..44].copy_from_slice(&ntp.to_be_bytes());
            sock.send_to(&r, from).await.unwrap();
        });
        let c = Clock::new(vec![addr.to_string()], false, true);
        let st = c.sync_now(true).await.unwrap();
        assert!(st.synced);
        assert!(st.auto_sync);
        assert_eq!(st.source.as_deref(), Some(addr.to_string().as_str()));
        assert!(st.last_sync_at.is_some());
        assert!(st.offset_ms.is_some());
        assert!(st.error.is_none());
    }
}
