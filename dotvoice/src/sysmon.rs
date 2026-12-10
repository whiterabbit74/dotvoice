//! Ресурсы колонки: процессор, память, диск, температура, сеть и память самого
//! dotvoice. Echo слабая, поэтому сбор дешёвый: раз в 10 с три коротких файла
//! из /proc (процессор и память процесса), раз в минуту — остальное и точка
//! истории. История: 24 ч поминутно и 14 дней по 15 минут, всего около 2,8 тыс.
//! точек (~100 КБ в памяти). На флеш — раз в час и при остановке, одним файлом
//! через временный (флеш не изнашиваем). Запуски процесса — отдельный маленький
//! файл: по нему видно падения, перезапуски и перезагрузки.
//!
//! Аномалии (рост памяти, долгая загрузка процессора, мало памяти или диска,
//! перегрев, падения) считаются по истории при запросе, а не хранятся.

use crate::state::StateDir;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const FILE: &str = "sysmon.json";
pub const STARTS_FILE: &str = "sysmon-starts.json";
/// Поминутных точек: сутки.
pub const MIN_CAP: usize = 1440;
/// Точек по 15 минут: две недели.
pub const Q_CAP: usize = 14 * 96;
pub const Q_STEP: u32 = 900;
const STARTS_CAP: usize = 100;
const SAMPLE: Duration = Duration::from_secs(10);
/// Раз в 15 мин: падение (не SIGTERM) теряет не больше четверти часа истории,
/// а файл ~40 КБ — это ~4 МБ записи на eMMC в сутки.
const SAVE_EVERY: Duration = Duration::from_secs(900);
/// Раньше 2024 года часы Echo ещё не сверены (после включения там 2010).
const SANE_UNIX: u64 = 1_704_067_200;
/// Нет датчика температуры.
pub const NO_TEMP: i32 = i32::MIN;

/// Точка истории за интервал (минута или 15 минут).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Pt {
    /// Начало интервала, unix.
    pub t: u32,
    /// Процессор всей колонки, % среднее и пик.
    pub cpu: u8,
    pub cpu_max: u8,
    /// Процессор dotvoice в % от всей колонки (100 = все ядра), среднее и пик.
    pub pcpu: u8,
    pub pcpu_max: u8,
    /// Память dotvoice (RSS), КБ, наибольшая за интервал.
    pub rss: u32,
    /// Доступная память колонки (MemAvailable), КБ, наименьшая за интервал.
    pub avail: u32,
    /// Температура процессора, десятые доли °C, наибольшая (NO_TEMP — нет).
    pub temp: i32,
    /// Сеть, байт/с в среднем.
    pub rx: u32,
    pub tx: u32,
    /// Свободно на диске с состоянием, МБ.
    pub disk: u32,
    /// Средняя нагрузка за 1 мин × 100.
    pub load: u32,
}

/// Порядок столбцов в файле и в /api/sysmon.
pub const COLS: [&str; 12] = [
    "t", "cpu", "cpu_max", "pcpu", "pcpu_max", "rss", "avail", "temp", "rx", "tx", "disk", "load",
];

impl Pt {
    fn row(&self) -> [i64; 12] {
        [
            self.t as i64,
            self.cpu as i64,
            self.cpu_max as i64,
            self.pcpu as i64,
            self.pcpu_max as i64,
            self.rss as i64,
            self.avail as i64,
            self.temp as i64,
            self.rx as i64,
            self.tx as i64,
            self.disk as i64,
            self.load as i64,
        ]
    }

    fn from_row(r: &[i64]) -> Option<Pt> {
        if r.len() < 12 {
            return None;
        }
        let u8c = |v: i64| v.clamp(0, 100) as u8;
        let u32c = |v: i64| v.clamp(0, u32::MAX as i64) as u32;
        Some(Pt {
            t: u32c(r[0]),
            cpu: u8c(r[1]),
            cpu_max: u8c(r[2]),
            pcpu: u8c(r[3]),
            pcpu_max: u8c(r[4]),
            rss: u32c(r[5]),
            avail: u32c(r[6]),
            temp: r[7].clamp(i32::MIN as i64, i32::MAX as i64) as i32,
            rx: u32c(r[8]),
            tx: u32c(r[9]),
            disk: u32c(r[10]),
            load: u32c(r[11]),
        })
    }

    /// Строка для страницы: температура без датчика — null.
    fn json(&self) -> Value {
        let r = self.row();
        let mut v: Vec<Value> = r.iter().map(|x| json!(x)).collect();
        if self.temp == NO_TEMP {
            v[7] = Value::Null;
        }
        Value::Array(v)
    }
}

/// Свести точки в одну (15 минут из минут).
pub fn merge(t: u32, pts: &[Pt]) -> Option<Pt> {
    if pts.is_empty() {
        return None;
    }
    let n = pts.len() as u64;
    let avg = |f: fn(&Pt) -> u64| (pts.iter().map(f).sum::<u64>() + n / 2) / n;
    let last = pts.last()?;
    Some(Pt {
        t,
        cpu: avg(|p| p.cpu as u64) as u8,
        cpu_max: pts.iter().map(|p| p.cpu_max).max()?,
        pcpu: avg(|p| p.pcpu as u64) as u8,
        pcpu_max: pts.iter().map(|p| p.pcpu_max).max()?,
        rss: pts.iter().map(|p| p.rss).max()?,
        avail: pts.iter().map(|p| p.avail).min()?,
        temp: pts.iter().map(|p| p.temp).max()?,
        rx: avg(|p| p.rx as u64) as u32,
        tx: avg(|p| p.tx as u64) as u32,
        disk: last.disk,
        load: avg(|p| p.load as u64) as u32,
    })
}

/// Запуск процесса.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Start {
    pub t: u32,
    /// first — первый запуск, restart — после штатной остановки,
    /// crash — прошлый процесс не остановился штатно, reboot — после перезагрузки колонки.
    pub kind: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Starts {
    /// Прошлый процесс сохранился при остановке.
    #[serde(default)]
    clean: bool,
    #[serde(default)]
    list: Vec<Start>,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    min: Vec<Vec<i64>>,
    #[serde(default)]
    q: Vec<Vec<i64>>,
}

/// Накопитель текущей минуты.
#[derive(Default)]
struct Acc {
    minute: u32,
    n: u32,
    cpu: u32,
    cpu_max: u8,
    pcpu: u32,
    pcpu_max: u8,
    rss: u32,
}

#[derive(Default)]
struct Inner {
    min: VecDeque<Pt>,
    q: VecDeque<Pt>,
    starts: Starts,
    /// Вид этого запуска (запишется, когда часы станут верными).
    start_kind: Option<String>,
    acc: Acc,
    /// Счётчики процессора: всего, простой, dotvoice.
    last_cpu: Option<(u64, u64, u64)>,
    /// Сеть: момент, приём, передача.
    last_net: Option<(Instant, u64, u64)>,
    last_save: Option<Instant>,
    dirty: bool,
    /// Последний 10-секундный замер: процессор колонки и dotvoice, RSS.
    now_cpu: Option<(u8, u8)>,
    now_rss: u32,
}

struct TopPrev {
    total: u64,
    ticks: HashMap<u32, u64>,
}

pub struct Sysmon {
    state: StateDir,
    inner: Mutex<Inner>,
    top_prev: Mutex<Option<TopPrev>>,
    started: Instant,
    temp_path: Option<PathBuf>,
    disk_path: PathBuf,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Sysmon {
    pub fn new(state: StateDir) -> Self {
        let stored: Stored = state.load(FILE);
        let mut starts: Starts = state.load(STARTS_FILE);
        let sys_up =
            read("/proc/uptime").and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok());
        let kind = if starts.list.is_empty() && !starts.clean {
            "first"
        } else if sys_up.is_some_and(|u| u < 600.0) {
            "reboot"
        } else if starts.clean {
            "restart"
        } else {
            "crash"
        };
        starts.clean = false;
        let mut min: VecDeque<Pt> = stored.min.iter().filter_map(|r| Pt::from_row(r)).collect();
        let mut q: VecDeque<Pt> = stored.q.iter().filter_map(|r| Pt::from_row(r)).collect();
        while min.len() > MIN_CAP {
            min.pop_front();
        }
        while q.len() > Q_CAP {
            q.pop_front();
        }
        let disk_path = state
            .path()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("/"));
        Self {
            inner: Mutex::new(Inner {
                min,
                q,
                starts,
                start_kind: Some(kind.into()),
                ..Default::default()
            }),
            state,
            top_prev: Mutex::new(None),
            started: Instant::now(),
            temp_path: find_temp_zone(),
            disk_path,
        }
    }

    /// Есть ли /proc (Linux). На Mac и в тестах сбор не идёт.
    pub fn supported() -> bool {
        std::path::Path::new("/proc/stat").exists()
            && std::path::Path::new("/proc/self/stat").exists()
    }

    /// Фоновый сбор, раз в 10 с.
    pub async fn run(self: Arc<Self>) {
        let mut tick = tokio::time::interval(SAMPLE);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            self.sample(unix_now());
        }
    }

    /// Один замер. now — unix-время.
    fn sample(&self, now: u64) {
        let cpu = read("/proc/stat").and_then(|s| parse_cpu_total(&s));
        let me = read("/proc/self/stat").and_then(|s| parse_pid_stat(&s));
        let rss = read("/proc/self/statm")
            .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
            .map(|pages| (pages * page_kb()) as u32)
            .unwrap_or(0);
        let mut g = self.inner.lock().unwrap();
        let mut now_cpu = None;
        if let (Some((total, idle)), Some(p)) = (cpu, &me) {
            let ticks = p.utime + p.stime;
            if let Some((t0, i0, p0)) = g.last_cpu {
                let dt = total.saturating_sub(t0);
                if dt > 0 {
                    let busy = dt.saturating_sub(idle.saturating_sub(i0));
                    let c = pct(busy, dt);
                    let pc = pct(ticks.saturating_sub(p0), dt);
                    now_cpu = Some((c, pc));
                }
            }
            g.last_cpu = Some((total, idle, ticks));
        }
        g.now_cpu = now_cpu.or(g.now_cpu);
        g.now_rss = rss;
        if now < SANE_UNIX {
            return;
        }
        if let Some(kind) = g.start_kind.take() {
            let t = now.saturating_sub(self.started.elapsed().as_secs()) as u32;
            g.starts.list.push(Start { t, kind });
            let over = g.starts.list.len().saturating_sub(STARTS_CAP);
            g.starts.list.drain(..over);
            let s = g.starts.clone();
            self.state.save(STARTS_FILE, &s);
        }
        let minute = (now / 60 * 60) as u32;
        // Часы ушли назад: всё, что «из будущего», выбрасываем.
        let back = g.acc.minute > minute
            || (g.acc.minute == 0 && g.min.back().is_some_and(|p| p.t >= minute));
        if back {
            g.acc = Acc::default();
            g.min.retain(|p| p.t < minute);
            g.q.retain(|p| p.t < minute);
        }
        if g.acc.minute != 0 && g.acc.minute != minute {
            let acc = std::mem::take(&mut g.acc);
            self.close_minute(&mut g, acc);
        }
        let a = &mut g.acc;
        a.minute = minute;
        if let Some((c, pc)) = now_cpu {
            a.n += 1;
            a.cpu += c as u32;
            a.cpu_max = a.cpu_max.max(c);
            a.pcpu += pc as u32;
            a.pcpu_max = a.pcpu_max.max(pc);
        }
        a.rss = a.rss.max(rss);
        let due = g.last_save.is_none_or(|t| t.elapsed() >= SAVE_EVERY);
        if g.dirty && due {
            self.save_locked(&mut g);
        } else if g.last_save.is_none() {
            g.last_save = Some(Instant::now());
        }
    }

    /// Закрыть минуту: остальные показатели и точка истории.
    fn close_minute(&self, g: &mut Inner, a: Acc) {
        if a.n == 0 {
            return;
        }
        if g.min.back().is_some_and(|p| p.t >= a.minute) {
            return;
        }
        let (_, avail) = read("/proc/meminfo")
            .map(|s| parse_meminfo(&s))
            .unwrap_or((0, 0));
        let temp = self
            .temp_path
            .as_ref()
            .and_then(|p| read(p.to_str()?))
            .and_then(|s| s.trim().parse::<i64>().ok())
            .map(|m| if m.abs() > 1000 { m / 100 } else { m * 10 } as i32)
            .unwrap_or(NO_TEMP);
        let (rx, tx) = match read("/proc/net/dev").map(|s| parse_net(&s)) {
            Some((rx, tx)) => {
                let now = Instant::now();
                let r = match g.last_net {
                    Some((t0, rx0, tx0)) => {
                        let s = now.duration_since(t0).as_secs_f64().max(1.0);
                        (
                            (rx.saturating_sub(rx0) as f64 / s) as u32,
                            (tx.saturating_sub(tx0) as f64 / s) as u32,
                        )
                    }
                    None => (0, 0),
                };
                g.last_net = Some((now, rx, tx));
                r
            }
            None => (0, 0),
        };
        let (_, disk_free) = disk_mb(&self.disk_path);
        let load = read("/proc/loadavg")
            .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
            .map(|l| (l * 100.0).round() as u32)
            .unwrap_or(0);
        let p = Pt {
            t: a.minute,
            cpu: ((a.cpu + a.n / 2) / a.n) as u8,
            cpu_max: a.cpu_max,
            pcpu: ((a.pcpu + a.n / 2) / a.n) as u8,
            pcpu_max: a.pcpu_max,
            rss: a.rss,
            avail: avail as u32,
            temp,
            rx,
            tx,
            disk: disk_free as u32,
            load,
        };
        push_minute(g, p);
        g.dirty = true;
    }

    fn save_locked(&self, g: &mut Inner) {
        let st = Stored {
            min: g.min.iter().map(|p| p.row().to_vec()).collect(),
            q: g.q.iter().map(|p| p.row().to_vec()).collect(),
        };
        self.state.save_compact(FILE, &st);
        g.dirty = false;
        g.last_save = Some(Instant::now());
    }

    /// Штатная остановка: история на диск и отметка «остановился сам».
    pub fn save_on_exit(&self) {
        let mut g = self.inner.lock().unwrap();
        self.save_locked(&mut g);
        g.starts.clean = true;
        let s = g.starts.clone();
        self.state.save(STARTS_FILE, &s);
    }

    /// Сводка для /api/status: есть ли сейчас что-то необычное.
    pub fn health(&self) -> Value {
        let now = unix_now() as u32;
        let list = self.anomalies_since(now.saturating_sub(86_400), now);
        let active: Vec<&Anomaly> = list
            .iter()
            .filter(|a| a.to.is_none() || (a.kind == "crash" && a.from + 3600 > now))
            .collect();
        let level = if active.iter().any(|a| a.level == "bad") {
            Some("bad")
        } else if active.iter().any(|a| a.level == "warn") {
            Some("warn")
        } else {
            None
        };
        let items: Vec<&str> = active.iter().take(3).map(|a| a.text.as_str()).collect();
        json!({"level": level, "active": active.len(), "items": items,
            "day": list.iter().filter(|a| a.level != "info").count()})
    }

    fn anomalies_since(&self, from: u32, now: u32) -> Vec<Anomaly> {
        let g = self.inner.lock().unwrap();
        let (mem_total, _) = read("/proc/meminfo")
            .map(|s| parse_meminfo(&s))
            .unwrap_or((0, 0));
        let (disk_total, _) = disk_mb(&self.disk_path);
        let series = joined(&g.min, &g.q);
        detect(
            &series,
            &g.starts.list,
            now,
            mem_total as u32,
            disk_total as u32,
        )
        .into_iter()
        .filter(|a| a.to.is_none_or(|t| t >= from) || a.from >= from)
        .collect()
    }

    /// Ответ /api/sysmon. range: 1h, 6h, 24h, 7d, 14d.
    pub fn report(&self, range: &str) -> Value {
        let now = unix_now() as u32;
        let (secs, fine) = match range {
            "1h" => (3600, true),
            "6h" => (6 * 3600, true),
            "7d" => (7 * 86_400, false),
            "14d" => (14 * 86_400, false),
            _ => (86_400, true),
        };
        let from = now.saturating_sub(secs);
        let anomalies = self.anomalies_since(from, now);
        let (mem_total, mem_avail) = read("/proc/meminfo")
            .map(|s| parse_meminfo(&s))
            .unwrap_or((0, 0));
        let (disk_total, disk_free) = disk_mb(&self.disk_path);
        let g = self.inner.lock().unwrap();
        let pts: Vec<Value> = if fine {
            g.min.iter().filter(|p| p.t >= from).map(Pt::json).collect()
        } else {
            g.q.iter().filter(|p| p.t >= from).map(Pt::json).collect()
        };
        let me = read("/proc/self/stat").and_then(|s| parse_pid_stat(&s));
        let fds = std::fs::read_dir("/proc/self/fd").map(|d| d.count()).ok();
        let load: Option<Vec<f64>> = read("/proc/loadavg").map(|s| {
            s.split_whitespace()
                .take(3)
                .filter_map(|x| x.parse().ok())
                .collect()
        });
        let sys_up =
            read("/proc/uptime").and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok());
        let temp = self
            .temp_path
            .as_ref()
            .and_then(|p| read(p.to_str()?))
            .and_then(|s| s.trim().parse::<f64>().ok())
            .map(|m| if m.abs() > 1000.0 { m / 1000.0 } else { m });
        let net = g.min.back().map(|p| (p.rx, p.tx));
        let starts: Vec<&Start> = g.starts.list.iter().filter(|s| s.t >= from).collect();
        let last_start = g.starts.list.last().cloned();
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        json!({
            "available": Self::supported(),
            "range": range,
            "step": if fine { 60 } else { Q_STEP },
            "from": from,
            "now_t": now,
            "cols": COLS,
            "points": pts,
            "starts": starts,
            "anomalies": anomalies,
            "now": {
                "cpu": g.now_cpu.map(|c| c.0),
                "pcpu": g.now_cpu.map(|c| c.1),
                "cores": cores,
                "rss_kb": g.now_rss,
                "threads": me.as_ref().map(|p| p.threads),
                "fds": fds,
                "mem_total_kb": mem_total,
                "mem_avail_kb": mem_avail,
                "disk_total_mb": disk_total,
                "disk_free_mb": disk_free,
                "temp_c": temp,
                "load": load,
                "rx": net.map(|n| n.0),
                "tx": net.map(|n| n.1),
                "uptime_s": self.started.elapsed().as_secs(),
                "sys_uptime_s": sys_up.map(|u| u as u64),
                "last_start": last_start,
                // Периоды звука, которых Echo не дождалась (crate::pacer).
                "audio_starved_periods": crate::pacer::starved_periods(),
            },
            "top": self.top(),
            "history": {"minutes": g.min.len(), "quarters": g.q.len(), "min_cap": MIN_CAP, "q_cap": Q_CAP},
        })
    }

    /// Процессы колонки по памяти; процессор — с прошлого запроса страницы.
    fn top(&self) -> Value {
        let Some(total) = read("/proc/stat")
            .and_then(|s| parse_cpu_total(&s))
            .map(|c| c.0)
        else {
            return json!([]);
        };
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return json!([]);
        };
        let pk = page_kb();
        let mut procs = Vec::new();
        let mut ticks = HashMap::new();
        for e in dir.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let Some(p) = read(&format!("/proc/{pid}/stat")).and_then(|s| parse_pid_stat(&s))
            else {
                continue;
            };
            ticks.insert(pid, p.utime + p.stime);
            procs.push((pid, p));
        }
        let mut prev = self.top_prev.lock().unwrap();
        let dt = prev
            .as_ref()
            .map(|p| total.saturating_sub(p.total))
            .unwrap_or(0);
        let mut rows: Vec<(u64, f64, Value)> = procs
            .into_iter()
            .filter_map(|(pid, p)| {
                let cpu = match prev.as_ref() {
                    Some(pr) if dt > 0 => pr.ticks.get(&pid).map(|t0| {
                        100.0 * (p.utime + p.stime).saturating_sub(*t0) as f64 / dt as f64
                    }),
                    _ => None,
                };
                let rss_kb = p.rss_pages * pk;
                if rss_kb == 0 && cpu.unwrap_or(0.0) < 0.5 {
                    return None;
                }
                let v = json!({"pid": pid, "name": p.comm, "rss_kb": rss_kb,
                    "cpu": cpu.map(|c| (c * 10.0).round() / 10.0), "threads": p.threads});
                Some((rss_kb, cpu.unwrap_or(0.0), v))
            })
            .collect();
        *prev = Some(TopPrev { total, ticks });
        rows.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
        let mut out: Vec<Value> = rows.iter().take(10).map(|r| r.2.clone()).collect();
        // Кто грузит процессор, но мало занимает памяти — тоже показать.
        let mut by_cpu: Vec<&(u64, f64, Value)> =
            rows.iter().skip(10).filter(|r| r.1 >= 2.0).collect();
        by_cpu.sort_by(|a, b| b.1.total_cmp(&a.1));
        out.extend(by_cpu.into_iter().take(3).map(|r| r.2.clone()));
        Value::Array(out)
    }

    /// Только для тестов: положить точку как будто от сборщика.
    pub fn push_for_test(&self, p: Pt) {
        let mut g = self.inner.lock().unwrap();
        push_minute(&mut g, p);
    }

    pub fn len_for_test(&self) -> (usize, usize) {
        let g = self.inner.lock().unwrap();
        (g.min.len(), g.q.len())
    }
}

/// Добавить минуту; когда началась новая четверть часа — свести прошлую.
fn push_minute(g: &mut Inner, p: Pt) {
    if let Some(prev) = g.min.back().copied() {
        let qb = prev.t / Q_STEP * Q_STEP;
        if p.t / Q_STEP * Q_STEP != qb && g.q.back().is_none_or(|x| x.t < qb) {
            let pts: Vec<Pt> = g
                .min
                .iter()
                .filter(|x| x.t >= qb && x.t < qb + Q_STEP)
                .copied()
                .collect();
            if let Some(m) = merge(qb, &pts) {
                g.q.push_back(m);
                while g.q.len() > Q_CAP {
                    g.q.pop_front();
                }
            }
        }
    }
    g.min.push_back(p);
    while g.min.len() > MIN_CAP {
        g.min.pop_front();
    }
}

/// Вся история одной лентой: четверти часа до начала минут, дальше минуты.
fn joined(min: &VecDeque<Pt>, q: &VecDeque<Pt>) -> Vec<(Pt, u32)> {
    let first_min = min.front().map(|p| p.t).unwrap_or(u32::MAX);
    q.iter()
        .filter(|p| p.t + Q_STEP <= first_min)
        .map(|p| (*p, Q_STEP))
        .chain(min.iter().map(|p| (*p, 60)))
        .collect()
}

/// Необычная ситуация.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Anomaly {
    /// rss_growth, rss_high, pcpu, cpu, mem_low, disk_low, temp, crash, crash_loop, reboot, restart.
    pub kind: &'static str,
    /// info, warn, bad.
    pub level: &'static str,
    pub from: u32,
    /// Конец; None — продолжается.
    pub to: Option<u32>,
    pub text: String,
}

/// Отрезки, где cond держится не меньше min_s секунд. Разрыв в данных рвёт отрезок.
fn ranges(
    s: &[(Pt, u32)],
    now: u32,
    min_s: u32,
    cond: impl Fn(&Pt) -> Option<&'static str>,
) -> Vec<(u32, Option<u32>, &'static str, Vec<Pt>)> {
    let mut out = Vec::new();
    let mut cur: Option<(u32, u32, &'static str, Vec<Pt>)> = None;
    let mut flush = |c: Option<(u32, u32, &'static str, Vec<Pt>)>, open: bool| {
        if let Some((a, b, lvl, pts)) = c
            && b - a >= min_s
        {
            out.push((a, if open { None } else { Some(b) }, lvl, pts));
        }
    };
    let mut prev_end = 0u32;
    for (p, step) in s {
        let gap = prev_end != 0 && p.t > prev_end + step;
        prev_end = p.t + step;
        match cond(p) {
            Some(lvl) if !gap && cur.is_some() => {
                let c = cur.as_mut().unwrap();
                c.1 = p.t + step;
                if lvl == "bad" {
                    c.2 = "bad";
                }
                c.3.push(*p);
            }
            Some(lvl) => {
                flush(cur.take(), false);
                cur = Some((p.t, p.t + step, lvl, vec![*p]));
            }
            None => flush(cur.take(), false),
        }
    }
    // Отрезок дошёл до последней точки, а она свежая — ещё идёт.
    let open = cur.as_ref().is_some_and(|c| c.1 + 180 >= now);
    flush(cur, open);
    out
}

fn mb(kb: u32) -> String {
    crate::tr!("{} МБ", "{} MB", (kb as f64 / 1024.0).round() as u64)
}

/// Найти аномалии в истории. mem_total — КБ, disk_total — МБ.
pub fn detect(
    s: &[(Pt, u32)],
    starts: &[Start],
    now: u32,
    mem_total: u32,
    disk_total: u32,
) -> Vec<Anomaly> {
    let mut out = Vec::new();
    let mut add = |kind,
                   v: Vec<(u32, Option<u32>, &'static str, Vec<Pt>)>,
                   text: &dyn Fn(&[Pt]) -> String| {
        for (from, to, level, pts) in v {
            out.push(Anomaly {
                kind,
                level,
                from,
                to,
                text: text(&pts),
            });
        }
    };
    // dotvoice держит ядро (50 % = одно из двух ядер) 5 минут и дольше.
    add(
        "pcpu",
        ranges(s, now, 300, |p| match p.pcpu {
            85.. => Some("bad"),
            50.. => Some("warn"),
            _ => None,
        }),
        &|p| {
            let m = p.iter().map(|x| x.pcpu_max).max().unwrap_or(0);
            crate::tr!(
                "dotvoice долго грузит процессор, до {m} %",
                "dotvoice keeps the CPU busy for a long time, up to {m} %"
            )
        },
    );
    add(
        "cpu",
        ranges(s, now, 600, |p| (p.cpu >= 90).then_some("warn")),
        &|_| {
            crate::tr!(
                "Процессор колонки загружен почти полностью",
                "The speaker's CPU is almost fully loaded"
            )
        },
    );
    if mem_total > 0 {
        add(
            "mem_low",
            ranges(s, now, 60, |p| {
                if p.avail == 0 {
                    None
                } else if p.avail < mem_total / 20 {
                    Some("bad")
                } else if p.avail < mem_total / 10 {
                    Some("warn")
                } else {
                    None
                }
            }),
            &|p| {
                let m = p.iter().map(|x| x.avail).min().unwrap_or(0);
                crate::tr!("Мало свободной памяти: {}", "Low free memory: {}", mb(m))
            },
        );
    }
    if disk_total > 0 {
        add(
            "disk_low",
            ranges(s, now, 60, |p| {
                if p.disk == 0 {
                    None
                } else if p.disk < 50 || p.disk < disk_total / 33 {
                    Some("bad")
                } else if p.disk < 200 || p.disk < disk_total / 10 {
                    Some("warn")
                } else {
                    None
                }
            }),
            &|p| {
                crate::tr!(
                    "Мало места на диске: {} МБ",
                    "Low disk space: {} MB",
                    p.last().map(|x| x.disk).unwrap_or(0)
                )
            },
        );
    }
    add(
        "temp",
        ranges(s, now, 60, |p| match p.temp {
            NO_TEMP => None,
            800.. => Some("bad"),
            700.. => Some("warn"),
            _ => None,
        }),
        &|p| {
            let m = p.iter().map(|x| x.temp).max().unwrap_or(0);
            crate::tr!(
                "Процессор горячий: до {:.0} °C",
                "The CPU is hot: up to {:.0} °C",
                m as f64 / 10.0
            )
        },
    );
    add(
        "rss_high",
        ranges(s, now, 60, |p| (p.rss >= 100 * 1024).then_some("warn")),
        &|p| {
            crate::tr!(
                "dotvoice занимает много памяти: до {}",
                "dotvoice uses a lot of memory: up to {}",
                mb(p.iter().map(|x| x.rss).max().unwrap_or(0))
            )
        },
    );
    // Рост памяти с последнего запуска: сравниваем нижние значения в начале и в
    // конце (так всплески и кэши не считаются ростом). Нужно хотя бы 3 ч данных.
    let since = starts.last().map(|x| x.t).unwrap_or(0);
    let run: Vec<&Pt> = s
        .iter()
        .map(|(p, _)| p)
        .filter(|p| p.t >= since && p.rss > 0)
        .collect();
    if let (Some(first), Some(last)) = (run.first(), run.last())
        && last.t - first.t >= 3 * 3600
    {
        let head = (run.len() / 5).max(1);
        let tail = (run.len() / 10).max(1);
        let a = run[..head].iter().map(|p| p.rss).min().unwrap_or(0);
        let b = run[run.len() - tail..]
            .iter()
            .map(|p| p.rss)
            .min()
            .unwrap_or(0);
        let grow = b.saturating_sub(a);
        if a > 0 && grow >= 8 * 1024 && grow * 10 >= a * 3 {
            let level = if grow >= 30 * 1024 && b >= 2 * a {
                "bad"
            } else {
                "warn"
            };
            let h = (last.t - first.t) as f64 / 3600.0;
            out.push(Anomaly {
                kind: "rss_growth",
                level,
                from: first.t,
                to: None,
                text: crate::tr!(
                    "Память dotvoice растёт: {} → {} за {:.0} ч (возможна утечка)",
                    "dotvoice memory is growing: {} → {} in {:.0} h (possible leak)",
                    mb(a),
                    mb(b),
                    h
                ),
            });
        }
    }
    // Запуски.
    for (i, st) in starts.iter().enumerate() {
        let (kind, level, text) = match st.kind.as_str() {
            "crash" => (
                "crash",
                "warn",
                crate::tr!(
                    "dotvoice упал и запущен заново",
                    "dotvoice crashed and was started again"
                ),
            ),
            "reboot" => (
                "reboot",
                "warn",
                crate::tr!("Колонка перезагрузилась", "The speaker rebooted"),
            ),
            "restart" => (
                "restart",
                "info",
                crate::tr!("dotvoice перезапущен", "dotvoice restarted"),
            ),
            _ => continue,
        };
        out.push(Anomaly {
            kind,
            level,
            from: st.t,
            to: Some(st.t),
            text: text.into(),
        });
        // Три падения за час — падает по кругу.
        if st.kind == "crash" {
            let n = starts[..=i]
                .iter()
                .filter(|x| x.kind == "crash" && x.t + 3600 > st.t)
                .count();
            if n == 3 {
                out.push(Anomaly {
                    kind: "crash_loop",
                    level: "bad",
                    from: st.t,
                    to: Some(st.t),
                    text: crate::tr!(
                        "dotvoice падает раз за разом: 3 падения за час",
                        "dotvoice keeps crashing: 3 crashes in an hour"
                    ),
                });
            }
        }
    }
    out.sort_by_key(|a| std::cmp::Reverse(a.from));
    out
}

fn pct(part: u64, whole: u64) -> u8 {
    if whole == 0 {
        0
    } else {
        ((part * 100 + whole / 2) / whole).min(100) as u8
    }
}

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn page_kb() -> u64 {
    #[cfg(unix)]
    {
        let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if p > 0 {
            return p as u64 / 1024;
        }
    }
    4
}

/// Всего и свободно на диске, МБ.
fn disk_mb(path: &std::path::Path) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return (0, 0);
        };
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0 {
            let f = s.f_frsize as u64;
            return (
                s.f_blocks as u64 * f / 1_048_576,
                s.f_bavail as u64 * f / 1_048_576,
            );
        }
    }
    let _ = path;
    (0, 0)
}

/// Датчик температуры процессора: зона с «cpu» в имени, иначе первая.
fn find_temp_zone() -> Option<PathBuf> {
    let mut zones: Vec<(String, PathBuf)> = std::fs::read_dir("/sys/class/thermal")
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("thermal_zone"))
        .filter_map(|e| {
            let ty = std::fs::read_to_string(e.path().join("type")).ok()?;
            let p = e.path().join("temp");
            std::fs::read_to_string(&p)
                .ok()?
                .trim()
                .parse::<i64>()
                .ok()?;
            Some((ty.trim().to_lowercase(), p))
        })
        .collect();
    zones.sort_by(|a, b| a.1.cmp(&b.1));
    zones
        .iter()
        .find(|(t, _)| t.contains("cpu"))
        .or(zones.first())
        .map(|z| z.1.clone())
}

/// Первая строка /proc/stat: (всего, простой+ожидание диска) в тиках.
pub fn parse_cpu_total(s: &str) -> Option<(u64, u64)> {
    let line = s.lines().find(|l| l.starts_with("cpu "))?;
    let v: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|x| x.parse().ok())
        .collect();
    if v.len() < 4 {
        return None;
    }
    // guest и guest_nice уже входят в user и nice.
    let total: u64 = v.iter().take(8).sum();
    Some((total, v[3] + v.get(4).copied().unwrap_or(0)))
}

#[derive(Debug, PartialEq)]
pub struct PidStat {
    pub comm: String,
    pub utime: u64,
    pub stime: u64,
    pub threads: u64,
    pub rss_pages: u64,
}

/// /proc/<pid>/stat. Имя в скобках может содержать пробелы и скобки.
pub fn parse_pid_stat(s: &str) -> Option<PidStat> {
    let open = s.find('(')?;
    let close = s.rfind(')')?;
    let comm = s.get(open + 1..close)?.to_string();
    let f: Vec<&str> = s.get(close + 1..)?.split_whitespace().collect();
    // f[0] — поле 3 (состояние), поле N — f[N-3].
    let n = |i: usize| f.get(i - 3).and_then(|x| x.parse::<u64>().ok());
    Some(PidStat {
        comm,
        utime: n(14)?,
        stime: n(15)?,
        threads: n(20)?,
        rss_pages: n(24).unwrap_or(0),
    })
}

/// /proc/meminfo: (MemTotal, MemAvailable) в КБ.
pub fn parse_meminfo(s: &str) -> (u64, u64) {
    let get = |k: &str| {
        s.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
    };
    let total = get("MemTotal:").unwrap_or(0);
    // Старые ядра без MemAvailable: свободная + кэш.
    let avail = get("MemAvailable:").unwrap_or_else(|| {
        get("MemFree:").unwrap_or(0) + get("Cached:").unwrap_or(0) + get("Buffers:").unwrap_or(0)
    });
    (total, avail)
}

/// /proc/net/dev: байты приёма и передачи по всем интерфейсам, кроме lo.
pub fn parse_net(s: &str) -> (u64, u64) {
    let mut rx = 0;
    let mut tx = 0;
    for l in s.lines().skip(2) {
        let Some((name, rest)) = l.split_once(':') else {
            continue;
        };
        if name.trim() == "lo" {
            continue;
        }
        let v: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|x| x.parse().ok())
            .collect();
        if v.len() >= 9 {
            rx += v[0];
            tx += v[8];
        }
    }
    (rx, tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(t: u32, pcpu: u8, rss_mb: u32) -> Pt {
        Pt {
            t,
            cpu: 20,
            cpu_max: 30,
            pcpu,
            pcpu_max: pcpu,
            rss: rss_mb * 1024,
            avail: 400 * 1024,
            temp: 300,
            rx: 100,
            tx: 50,
            disk: 1000,
            load: 500,
        }
    }

    #[test]
    fn parses_proc_files() {
        assert_eq!(
            parse_cpu_total("cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 2 3 4\n"),
            Some((1000, 850))
        );
        let st = "19823 (dot voice) S 506 0 0 0 -1 1077952768 5012 5608 0 0 136 22 14 2 20 0 6 0 2595576 47726592 3843 4294967295";
        let p = parse_pid_stat(st).unwrap();
        assert_eq!(
            (p.comm.as_str(), p.utime, p.stime, p.threads, p.rss_pages),
            ("dot voice", 136, 22, 6, 3843)
        );
        assert_eq!(
            parse_meminfo("MemTotal:  492848 kB\nMemFree: 1 kB\nMemAvailable:   409064 kB\n"),
            (492848, 409064)
        );
        let net = "Inter-|\n face |\n wlan0: 100 5 0 0 0 0 0 0 200 3 0 0 0 0 0 0\n    lo: 999 1 0 0 0 0 0 0 999 1 0 0 0 0 0 0\n";
        assert_eq!(parse_net(net), (100, 200));
    }

    /// Настоящий /proc (Linux, в том числе docker): замеры складываются в точку.
    #[cfg(target_os = "linux")]
    #[test]
    fn samples_real_proc() {
        let d = std::env::temp_dir().join(format!("dv-sysmon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let s = Sysmon::new(StateDir::new(&d).unwrap());
        let now = unix_now() / 60 * 60 - 120;
        s.sample(now);
        std::thread::sleep(Duration::from_millis(200));
        s.sample(now + 1);
        s.sample(now + 61);
        assert_eq!(s.len_for_test().0, 1);
        let r = s.report("1h");
        let p = &r["points"][0];
        assert!(p[5].as_i64().unwrap() > 0, "rss {r}");
        assert!(p[6].as_i64().unwrap() > 0, "avail {r}");
        assert!(r["now"]["mem_total_kb"].as_u64().unwrap() > 0);
        assert!(!r["top"].as_array().unwrap().is_empty());
        assert_eq!(r["starts"][0]["kind"], "first");
        s.save_on_exit();
        let again = Sysmon::new(StateDir::new(&d).unwrap());
        assert_eq!(again.len_for_test().0, 1);
        let st: Starts = StateDir::new(&d).unwrap().load(STARTS_FILE);
        assert!(st.clean);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn row_roundtrip_and_merge() {
        let p = pt(1_800_000_000, 12, 15);
        assert_eq!(Pt::from_row(&p.row()), Some(p));
        let m = merge(900, &[pt(900, 10, 15), pt(960, 30, 17)]).unwrap();
        assert_eq!((m.t, m.pcpu, m.pcpu_max, m.rss), (900, 20, 30, 17 * 1024));
    }

    #[test]
    fn minutes_roll_into_quarters_and_cap() {
        let s = Sysmon::new(StateDir::memory());
        let t0 = 1_800_000_000 / Q_STEP * Q_STEP;
        for i in 0..(MIN_CAP as u32 + 100) {
            s.push_for_test(pt(t0 + i * 60, 5, 15));
        }
        let (m, q) = s.len_for_test();
        assert_eq!(m, MIN_CAP);
        // 1540 минут = 102 полных четверти часа.
        assert_eq!(q, 102);
    }

    #[test]
    fn detects_cpu_growth_and_crash_loop() {
        let t0 = 1_800_000_000u32;
        let mut s: Vec<(Pt, u32)> = Vec::new();
        // 4 часа: память 15 → 40 МБ, на 30-й минуте 6 минут dotvoice грузит ядро.
        for i in 0..240u32 {
            let cpu = if (30..36).contains(&i) { 60 } else { 5 };
            s.push((pt(t0 + i * 60, cpu, 15 + i * 25 / 240), 60));
        }
        let now = t0 + 240 * 60;
        let starts = vec![
            Start {
                t: t0 - 7200,
                kind: "crash".into(),
            },
            Start {
                t: t0 - 3000,
                kind: "crash".into(),
            },
            Start {
                t: t0 - 10,
                kind: "crash".into(),
            },
        ];
        let a = detect(&s, &starts, now, 492_848, 1223);
        let kinds: Vec<&str> = a.iter().map(|x| x.kind).collect();
        assert!(kinds.contains(&"pcpu"), "{kinds:?}");
        let g = a
            .iter()
            .find(|x| x.kind == "rss_growth")
            .expect("рост памяти");
        assert_eq!(g.level, "warn");
        // Падения t0-7200 и t0-3000 в разные часы, третье — в одном часе со вторым: только два за час.
        assert!(!kinds.contains(&"crash_loop"));
        let starts2 = vec![
            Start {
                t: t0 - 3000,
                kind: "crash".into(),
            },
            Start {
                t: t0 - 2000,
                kind: "crash".into(),
            },
            Start {
                t: t0 - 10,
                kind: "crash".into(),
            },
        ];
        let a2 = detect(&s, &starts2, now, 492_848, 1223);
        assert!(
            a2.iter()
                .any(|x| x.kind == "crash_loop" && x.level == "bad")
        );
        // Спокойная история без запусков — ничего.
        let calm: Vec<(Pt, u32)> = (0..240u32).map(|i| (pt(t0 + i * 60, 5, 15), 60)).collect();
        assert!(detect(&calm, &[], now, 492_848, 1223).is_empty());
    }

    #[test]
    fn ongoing_range_is_open_and_gap_splits() {
        let t0 = 1_800_000_000u32;
        let mut s: Vec<(Pt, u32)> = (0..10u32).map(|i| (pt(t0 + i * 60, 90, 15), 60)).collect();
        let r = ranges(&s, t0 + 600, 300, |p| (p.pcpu >= 50).then_some("warn"));
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].1, None);
        // Разрыв в час: два отрезка по 5 минут.
        for (p, _) in s.iter_mut().skip(5) {
            p.t += 3600;
        }
        let r = ranges(&s, t0 + 9000, 300, |p| (p.pcpu >= 50).then_some("warn"));
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|x| x.1.is_some()));
    }
}
