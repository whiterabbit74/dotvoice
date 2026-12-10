//! Радио, подкасты и звуки для сна.
//!
//! dotvoice сам качает поток, декодирует (MP3, AAC-LC в ADTS/MP4, Ogg
//! Vorbis), приводит к 48 kHz mono и отдаёт кадры 0x04 на музыкальную
//! плоскость Echo (её приглушает голос, `duck`).
//!
//! Звуки для сна генерируются на лету: на флеше 0 байт.

use crate::config::{MediaSection, Station};
use crate::runtime::DeviceEvent;
use crate::state::StateDir;
use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use serde::Serialize;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};

pub const RATE: u32 = 48_000;
/// Кусок, который производитель отдаёт потребителю: 100 мс.
pub const CHUNK: usize = 4_800;
/// Запас между производителем и колонкой: 20 кусков = 2 с.
const QUEUE: usize = 20;

// ---------------------------------------------------------------- звуки

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundKind {
    White,
    Pink,
    Brown,
    Rain,
    Ocean,
    Fan,
}

impl SoundKind {
    pub const ALL: [SoundKind; 6] = [
        SoundKind::White,
        SoundKind::Pink,
        SoundKind::Brown,
        SoundKind::Rain,
        SoundKind::Ocean,
        SoundKind::Fan,
    ];

    pub fn id(self) -> &'static str {
        match self {
            SoundKind::White => "white",
            SoundKind::Pink => "pink",
            SoundKind::Brown => "brown",
            SoundKind::Rain => "rain",
            SoundKind::Ocean => "ocean",
            SoundKind::Fan => "fan",
        }
    }

    pub fn title(self, en: bool) -> &'static str {
        match (self, en) {
            (SoundKind::White, false) => "белый шум",
            (SoundKind::Pink, false) => "розовый шум",
            (SoundKind::Brown, false) => "коричневый шум",
            (SoundKind::Rain, false) => "дождь",
            (SoundKind::Ocean, false) => "шум моря",
            (SoundKind::Fan, false) => "вентилятор",
            (SoundKind::White, true) => "white noise",
            (SoundKind::Pink, true) => "pink noise",
            (SoundKind::Brown, true) => "brown noise",
            (SoundKind::Rain, true) => "rain",
            (SoundKind::Ocean, true) => "ocean waves",
            (SoundKind::Fan, true) => "fan",
        }
    }

    /// Id или слово из фразы («дождь», «шум моря», «white noise»).
    pub fn parse(s: &str) -> Option<Self> {
        let t = s.to_lowercase().replace('ё', "е");
        let pairs: [(&[&str], SoundKind); 6] = [
            (&["розов", "pink"], SoundKind::Pink),
            (&["коричнев", "бурый", "brown"], SoundKind::Brown),
            (&["белый шум", "белого шума", "white"], SoundKind::White),
            (&["дожд", "rain"], SoundKind::Rain),
            (
                &["море", "моря", "морск", "океан", "прибо", "волн", "ocean", "sea", "wave"],
                SoundKind::Ocean,
            ),
            (&["вентилятор", "fan"], SoundKind::Fan),
        ];
        // По началу слова, а не подстрокой: «Моргенштерн» — не море, «fantasy» — не fan.
        let words: Vec<&str> = t
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let hit = |k: &str| {
            if k.contains(' ') {
                t.contains(k)
            } else if k.chars().count() <= 4 && k.is_ascii() {
                words.iter().any(|w| *w == k || w.strip_suffix('s') == Some(k))
            } else {
                words.iter().any(|w| w.starts_with(k))
            }
        };
        pairs
            .iter()
            .find(|(keys, _)| keys.iter().any(|k| hit(k)))
            .map(|(_, k)| *k)
    }
}

/// Генератор шума. Своя xorshift-последовательность: без зависимостей и
/// одинаковый звук на всех платформах.
pub struct Noise {
    kind: SoundKind,
    seed: u32,
    b: [f32; 7],
    lp: f32,
    lp2: f32,
    drop: f32,
    t: u64,
}

impl Noise {
    pub fn new(kind: SoundKind) -> Self {
        Self {
            kind,
            seed: 0x9E37_79B9,
            b: [0.0; 7],
            lp: 0.0,
            lp2: 0.0,
            drop: 0.0,
            t: 0,
        }
    }

    fn white(&mut self) -> f32 {
        let mut x = self.seed;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.seed = x;
        (x as f32 / u32::MAX as f32) * 2.0 - 1.0
    }

    /// Розовый шум, фильтр Пола Келлета.
    fn pink(&mut self) -> f32 {
        let w = self.white();
        let b = &mut self.b;
        b[0] = 0.99886 * b[0] + w * 0.0555179;
        b[1] = 0.99332 * b[1] + w * 0.0750759;
        b[2] = 0.96900 * b[2] + w * 0.153_852;
        b[3] = 0.86650 * b[3] + w * 0.3104856;
        b[4] = 0.55000 * b[4] + w * 0.5329522;
        b[5] = -0.7616 * b[5] - w * 0.0168980;
        let p = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
        b[6] = w * 0.115926;
        p * 0.11
    }

    fn brown(&mut self) -> f32 {
        let w = self.white();
        self.lp = (self.lp + 0.02 * w) / 1.02;
        self.lp * 3.5
    }

    fn sample(&mut self) -> f32 {
        self.t += 1;
        let secs = self.t as f32 / RATE as f32;
        match self.kind {
            SoundKind::White => self.white() * 0.5,
            SoundKind::Pink => self.pink(),
            SoundKind::Brown => self.brown(),
            SoundKind::Rain => {
                // Шипение (розовый шум с подрезанным низом) + редкие капли.
                let p = self.pink();
                self.lp2 += 0.05 * (p - self.lp2);
                let hiss = (p - self.lp2) * 1.6;
                if self.white() > 0.9993 {
                    self.drop = 0.6 * self.white().abs() + 0.2;
                }
                self.drop *= 0.996;
                hiss + self.drop * self.white()
            }
            SoundKind::Ocean => {
                // Коричневый шум под медленной волной ~10 с.
                let w = (std::f32::consts::TAU * secs / 10.0).sin() * 0.5 + 0.5;
                let swell = 0.25 + 0.75 * w * w;
                (self.brown() * 0.7 + self.pink() * 0.3) * swell
            }
            SoundKind::Fan => {
                let b = self.brown();
                let hum = (std::f32::consts::TAU * 98.0 * secs).sin() * 0.04;
                b * 0.8 + self.pink() * 0.15 + hum
            }
        }
    }

    /// Заполнить `out` с усилением `gain` (0..1).
    pub fn fill(&mut self, out: &mut [i16], gain: f32) {
        for s in out.iter_mut() {
            let v = (self.sample() * gain).clamp(-1.0, 1.0);
            *s = (v * i16::MAX as f32) as i16;
        }
    }
}

/// Огибающая: вступление 2 с по уже отданному звуку (`played`, не по часам:
/// начало буферизуется быстрее реального времени), затухание за `fade` до `until`.
pub fn envelope(played: Duration, now: Instant, until: Option<Instant>, fade: Duration) -> f32 {
    let fade_in = (played.as_secs_f32() / 2.0).min(1.0);
    let fade_out = match until {
        Some(u) if now >= u => 0.0,
        Some(u) if !fade.is_zero() => {
            (u.duration_since(now).as_secs_f32() / fade.as_secs_f32()).min(1.0)
        }
        _ => 1.0,
    };
    fade_in * fade_out
}

// ---------------------------------------------------------------- поиск

pub fn norm(s: &str) -> String {
    s.to_lowercase()
        .replace('ё', "е")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `part` идёт подряд внутри `whole` (по словам).
fn has_seq(whole: &[String], part: &[String]) -> bool {
    !part.is_empty() && whole.windows(part.len()).any(|w| w == part)
}

/// Станция по имени или синониму. Слова-связки («радио», «какое-нибудь»)
/// не считаются. Точное совпадение; иначе имя или синоним целиком внутри
/// запроса (побеждает самый длинный: «рекорд транс» раньше «рекорд»);
/// иначе запрос внутри имени.
pub fn find_station<'a>(list: &'a [Station], query: &str) -> Option<&'a Station> {
    let q = crate::radio::words(query);
    if q.is_empty() {
        return None;
    }
    let mut best: Option<((u8, usize), &Station)> = None;
    for s in list {
        for n in std::iter::once(&s.name).chain(&s.aliases) {
            let a = crate::radio::words(n);
            let score = if a.is_empty() {
                continue;
            } else if a == q {
                return Some(s);
            } else if has_seq(&q, &a) {
                (2, a.len())
            } else if has_seq(&a, &q) {
                (1, q.len())
            } else {
                continue;
            };
            if best.is_none_or(|(b, _)| score > b) {
                best = Some((score, s));
            }
        }
    }
    best.map(|(_, s)| s)
}

/// Выпуск подкаста из RSS.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Episode {
    pub title: String,
    pub url: String,
}

fn xml_unescape(s: &str) -> String {
    let s = s.trim();
    let s = s
        .strip_prefix("<![CDATA[")
        .and_then(|x| x.strip_suffix("]]>"))
        .unwrap_or(s);
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

fn attr(tag: &str, name: &str) -> Option<String> {
    for q in ['"', '\''] {
        let key = format!("{name}={q}");
        if let Some(i) = tag.find(&key) {
            let rest = &tag[i + key.len()..];
            return rest.find(q).map(|j| xml_unescape(&rest[..j]));
        }
    }
    None
}

/// Выпуски по порядку ленты (обычно новые первыми). Простой разбор без
/// XML-библиотеки: <item>…<title>…</title>…<enclosure url="…"/>.
pub fn parse_feed(xml: &str) -> Vec<Episode> {
    let mut out = vec![];
    for item in xml.split("<item").skip(1) {
        let item = item.split("</item>").next().unwrap_or(item);
        let title = item
            .find("<title")
            .and_then(|i| {
                let r = &item[i..];
                let start = r.find('>')? + 1;
                let end = r.find("</title>")?;
                (end > start).then(|| xml_unescape(&r[start..end]))
            })
            .unwrap_or_default();
        let Some(enc) = item.find("<enclosure").map(|i| &item[i..]) else {
            continue;
        };
        let tag = &enc[..enc.find('>').unwrap_or(enc.len())];
        if let Some(url) = attr(tag, "url").filter(|u| {
            crate::radio::check_url(u).is_ok() && !crate::radio::host_blocked(u, false)
        }) {
            out.push(Episode { title, url });
        }
    }
    out
}

/// Первая ссылка из .m3u/.pls. HLS (#EXT-X-) не поддерживается на колонке.
pub fn parse_playlist(text: &str) -> Result<Option<String>> {
    if text.contains("#EXT-X-") {
        bail!(crate::tr!(
            "HLS (m3u8) не поддерживается на колонке",
            "HLS (m3u8) is not supported on the speaker"
        ));
    }
    if !(text.trim_start().starts_with("#EXTM3U")
        || text.contains("[playlist]")
        || text.lines().any(|l| l.trim().starts_with("http")))
    {
        return Ok(None);
    }
    Ok(text
        .lines()
        .map(|l| l.trim())
        .map(|l| {
            l.split_once('=')
                .filter(|(k, _)| k.to_lowercase().starts_with("file"))
                .map(|(_, v)| v.trim())
                .unwrap_or(l)
        })
        .find(|l| l.starts_with("http://") || l.starts_with("https://"))
        .map(str::to_string))
}

// ---------------------------------------------------------------- плеер

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NowPlaying {
    /// radio | podcast | sound
    pub kind: String,
    pub title: String,
    /// Unix-время выключения по таймеру сна.
    pub until: Option<i64>,
    /// Что звучит внутри: «Исполнитель - Песня» из ICY-метаданных радио
    /// или трек Spotify. None — источник не сообщает.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
}

enum Source {
    Url(String),
    Sound(SoundKind),
    /// Готовый PCM 48 кГц моно (AirPlay).
    Live(mpsc::Receiver<Vec<i16>>),
}

#[derive(Default)]
struct Inner {
    now: Option<NowPlaying>,
    run_id: u64,
    rx: Option<(u64, mpsc::Receiver<Vec<i16>>)>,
    task: Option<tokio::task::JoinHandle<()>>,
}

/// Список станций со страницы (state_dir/radio.json). None = встроенный.
#[derive(Default, serde::Deserialize, Serialize)]
struct RadioFile {
    stations: Option<Vec<Station>>,
}

pub const RADIO_FILE: &str = "radio.json";

pub struct Media {
    pub cfg: MediaSection,
    http: reqwest::Client,
    state: StateDir,
    /// Список со страницы; None = встроенный (или пустой при builtin_radio = false).
    saved: Mutex<Option<Vec<Station>>>,
    events: broadcast::Sender<DeviceEvent>,
    inner: Mutex<Inner>,
    /// Таймер сна: когда выключить всё, что играет (общий для потоков).
    sleep_at: Arc<Mutex<Option<Instant>>>,
    /// Unix-время срабатывания и задача таймера сна.
    sleep: Mutex<Option<(i64, tokio::task::JoinHandle<()>)>>,
}

/// Что сделать в момент срабатывания таймера сна (например, пауза Spotify).
pub type OnSleep = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// Громкость по таймеру сна: 1 — до затухания, 0 — после срабатывания.
/// Как часто запоминать поправку громкости источника (loudness.json).
const LOUDNESS_SAVE_EVERY: Duration = Duration::from_secs(300);

/// Выравниватель громкости источника, который запоминает поправку и при
/// выходе, и при аборте задачи (Drop).
struct LevelSave {
    lev: Option<crate::loudness::Leveler>,
    key: Option<String>,
    state: StateDir,
}

impl LevelSave {
    fn save(&self) {
        if let (Some(k), Some(l)) = (&self.key, &self.lev)
            && let Some(input) = l.input_db()
        {
            crate::loudness::remember(&self.state, k, l.gain_db());
            tracing::debug!(
                key = %k,
                input_db = input,
                gain_db = l.gain_db(),
                "{}",
                crate::tr!("громкость источника", "source volume")
            );
        }
    }
}

impl Drop for LevelSave {
    fn drop(&mut self) {
        self.save();
    }
}

pub fn sleep_gain(at: Option<Instant>, now: Instant, fade: Duration) -> f32 {
    match at {
        None => 1.0,
        Some(a) if now >= a => 0.0,
        Some(_) if fade.is_zero() => 1.0,
        Some(a) => (a.duration_since(now).as_secs_f32() / fade.as_secs_f32()).min(1.0),
    }
}

impl Media {
    pub fn new(cfg: MediaSection, events: broadcast::Sender<DeviceEvent>, state: StateDir) -> Self {
        let file: RadioFile = state.load(RADIO_FILE);
        Self {
            cfg,
            state,
            saved: Mutex::new(file.stations),
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                // Поток встал (нет байт 30 с) -> ошибка и конец, а не вечное «играет».
                .read_timeout(Duration::from_secs(30))
                .user_agent("dotvoice/0.1")
                // Редирект потока на служебный адрес (localhost, 169.254.x.x) — стоп.
                .redirect(reqwest::redirect::Policy::custom(|a| {
                    if a.previous().len() >= 10 {
                        a.error(crate::tr!("слишком много редиректов", "too many redirects"))
                    } else if crate::radio::host_blocked(a.url().as_str(), false) {
                        a.error(crate::tr!(
                            "редирект на служебный адрес",
                            "redirect to a private address"
                        ))
                    } else {
                        a.follow()
                    }
                }))
                .build()
                .expect("http client"),
            events,
            inner: Mutex::new(Inner::default()),
            sleep_at: Arc::new(Mutex::new(None)),
            sleep: Mutex::new(None),
        }
    }

    pub fn now(&self) -> Option<NowPlaying> {
        let mut n = self.inner.lock().unwrap().now.clone();
        if let Some(n) = n.as_mut() {
            n.until = self.sleep_until();
        }
        n
    }

    /// Таймер сна: через `minutes` плавно затихнуть и выключить всё, что
    /// играет. `on_fire` — перед выключением (пауза Spotify). Возвращает
    /// минуты после ограничения 1..=720.
    pub fn set_sleep(
        self: &Arc<Self>,
        minutes: u32,
        device_id: &str,
        on_fire: Option<OnSleep>,
    ) -> u32 {
        let minutes = minutes.clamp(1, 12 * 60);
        let secs = minutes as u64 * 60;
        let at = Instant::now() + Duration::from_secs(secs);
        let me = Arc::clone(self);
        let dev = device_id.to_string();
        let task = tokio::spawn(async move {
            tokio::time::sleep_until(at.into()).await;
            tracing::info!(
                "{}",
                crate::tr!("таймер сна: выключаю", "sleep timer: turning off")
            );
            if let Some(f) = on_fire {
                f.await;
            }
            me.sleep.lock().unwrap().take();
            me.stop(&dev);
            me.sleep_at.lock().unwrap().take();
        });
        if let Some((_, old)) = self
            .sleep
            .lock()
            .unwrap()
            .replace((crate::timers::now() + secs as i64, task))
        {
            old.abort();
        }
        *self.sleep_at.lock().unwrap() = Some(at);
        tracing::info!(minutes, "{}", crate::tr!("таймер сна", "sleep timer"));
        minutes
    }

    /// Отменить таймер сна. true = был.
    pub fn cancel_sleep(&self) -> bool {
        self.sleep_at.lock().unwrap().take();
        match self.sleep.lock().unwrap().take() {
            Some((_, t)) => {
                t.abort();
                true
            }
            None => false,
        }
    }

    /// Unix-время срабатывания таймера сна.
    pub fn sleep_until(&self) -> Option<i64> {
        self.sleep.lock().unwrap().as_ref().map(|s| s.0)
    }

    /// Поток PCM для колонки (edge). Отдаётся один раз на запуск `run_id`.
    pub fn take_stream(&self, run_id: u64) -> Option<mpsc::Receiver<Vec<i16>>> {
        let mut i = self.inner.lock().unwrap();
        match i.rx.take() {
            Some((g, rx)) if g == run_id => Some(rx),
            other => {
                i.rx = other;
                None
            }
        }
    }

    /// Остановить. true = что-то играло.
    pub fn stop(&self, device_id: &str) -> bool {
        let mut i = self.inner.lock().unwrap();
        let was = i.now.take().is_some();
        i.run_id += 1;
        i.rx = None;
        if let Some(t) = i.task.take() {
            t.abort();
        }
        let run_id = i.run_id;
        drop(i);
        if was {
            let _ = self.events.send(DeviceEvent::Media {
                device_id: device_id.to_string(),
                play: false,
                run_id,
            });
        }
        was
    }

    /// Конец потока по своей причине (таймер сна, обрыв). Только свой run_id.
    /// Название трека внутри потока (только для текущего run_id).
    pub fn set_track(&self, run_id: u64, track: Option<String>) {
        let mut i = self.inner.lock().unwrap();
        if i.run_id != run_id {
            return;
        }
        if let Some(n) = i.now.as_mut()
            && n.track != track
        {
            tracing::debug!(?track, "{}", crate::tr!("медиа: трек", "media: track"));
            n.track = track;
        }
    }

    fn finished(&self, run_id: u64, device_id: &str) {
        let mine = self.inner.lock().unwrap().run_id == run_id;
        if mine {
            // Поток кончился сам: таймер сна был для него. Оставшись, он
            // через N минут выключил бы то, что включат потом.
            // Сработавший таймер не трогаем: он сам доделывает выключение
            // (пауза Spotify), а поток кончается от его затухания.
            let pending = self
                .sleep_at
                .lock()
                .unwrap()
                .is_some_and(|a| Instant::now() < a);
            if pending && self.cancel_sleep() {
                tracing::info!(
                    "{}",
                    crate::tr!(
                        "таймер сна снят: поток кончился сам",
                        "sleep timer cleared: the stream ended by itself"
                    )
                );
            }
            self.stop(device_id);
        }
    }

    /// Список, который правится на странице: сохранённый или встроенный.
    /// true = это список по умолчанию.
    pub fn radio_list(&self) -> (Vec<Station>, bool) {
        match self.saved.lock().unwrap().clone() {
            Some(l) => (l, false),
            None if self.cfg.builtin_radio => (crate::radio::builtin(), true),
            None => (vec![], true),
        }
    }

    /// Сохранить список со страницы. None = вернуть список по умолчанию.
    pub fn set_radio_list(&self, list: Option<Vec<Station>>) -> Result<()> {
        let list = list.map(|l| {
            l.into_iter()
                .map(|s| {
                    let mut tags = Vec::new();
                    for t in &s.tags {
                        let t = t.trim().to_lowercase();
                        if !t.is_empty() && !tags.contains(&t) {
                            tags.push(t);
                        }
                    }
                    Station {
                        name: s.name.trim().to_string(),
                        url: s.url.trim().to_string(),
                        aliases: s
                            .aliases
                            .iter()
                            .map(|a| a.trim().to_string())
                            .filter(|a| !a.is_empty())
                            .collect(),
                        tags,
                    }
                })
                .collect::<Vec<_>>()
        });
        if let Some(l) = &list {
            crate::radio::check_list(l)?;
        }
        self.state.save(
            RADIO_FILE,
            &RadioFile {
                stations: list.clone(),
            },
        );
        *self.saved.lock().unwrap() = list;
        Ok(())
    }

    /// Все станции: из dotvoice.toml, затем со страницы (или встроенные).
    pub fn stations(&self) -> Vec<Station> {
        let mut v = self.cfg.radio.clone();
        v.extend(self.radio_list().0);
        v
    }

    /// Поиск в каталоге radio-browser.info.
    pub async fn catalog(&self, query: &str, limit: usize) -> Result<Vec<crate::radio::Found>> {
        if !self.cfg.radio_catalog {
            bail!(crate::tr!(
                "поиск в каталоге выключен ([media] radio_catalog)",
                "catalog search is off ([media] radio_catalog)"
            ));
        }
        crate::radio::search(&self.http, &self.cfg.radio_catalog_servers, query, limit).await
    }

    /// Станция по запросу: свой список, затем каталог. None = не нашлась.
    pub async fn lookup_radio(&self, query: &str) -> Option<Station> {
        if query.trim().is_empty() {
            return self.stations().into_iter().next();
        }
        if let Some(s) = find_station(&self.stations(), query) {
            return Some(s.clone());
        }
        if !self.cfg.radio_catalog {
            return None;
        }
        match self.catalog(query, 1).await {
            Ok(v) => v.into_iter().next().map(|f| {
                crate::radio::click(&self.http, &f);
                Station {
                    name: f.name,
                    url: f.url,
                    aliases: vec![],
                    tags: vec![],
                }
            }),
            Err(e) => {
                tracing::warn!(
                    "{}",
                    crate::tr!("каталог радио: {e:#}", "radio catalog: {e:#}")
                );
                None
            }
        }
    }

    pub async fn play_radio(
        self: &std::sync::Arc<Self>,
        query: &str,
        device_id: &str,
        minutes: Option<u32>,
    ) -> Result<String> {
        let st = self
            .lookup_radio(query)
            .await
            .ok_or_else(|| anyhow!(crate::tr!("нет станции «{query}»", "no station “{query}”")))?;
        self.play_station(&st, device_id, minutes).await
    }

    /// Включить известную станцию (из списка, каталога или со страницы).
    pub async fn play_station(
        self: &std::sync::Arc<Self>,
        st: &Station,
        device_id: &str,
        minutes: Option<u32>,
    ) -> Result<String> {
        crate::radio::check_url(&st.url)?;
        let url = self.resolve(&st.url).await?;
        self.start(Source::Url(url), "radio", &st.name, device_id, minutes);
        Ok(st.name.clone())
    }

    /// Последний выпуск (index 0) или выпуск по номеру.
    pub async fn play_podcast(
        self: &std::sync::Arc<Self>,
        query: &str,
        index: usize,
        device_id: &str,
    ) -> Result<String> {
        let st = find_station(&self.cfg.podcasts, query)
            .ok_or_else(|| anyhow!(crate::tr!("нет подкаста «{query}»", "no podcast “{query}”")))?
            .clone();
        let eps = self.episodes(&st.url).await?;
        let ep = eps.get(index).ok_or_else(|| {
            anyhow!(crate::tr!(
                "в ленте {} нет выпуска {index}",
                "feed {} has no episode {index}",
                st.name
            ))
        })?;
        let title = if ep.title.is_empty() {
            st.name.clone()
        } else {
            format!("{}: {}", st.name, ep.title)
        };
        self.start(
            Source::Url(ep.url.clone()),
            "podcast",
            &title,
            device_id,
            None,
        );
        Ok(title)
    }

    pub fn play_sound(
        self: &std::sync::Arc<Self>,
        kind: SoundKind,
        minutes: Option<u32>,
        device_id: &str,
        en: bool,
    ) -> Result<String> {
        let minutes = minutes.unwrap_or(self.cfg.sleep_minutes).clamp(1, 12 * 60);
        self.start(
            Source::Sound(kind),
            "sound",
            kind.title(en),
            device_id,
            Some(minutes),
        );
        Ok(kind.title(en).to_string())
    }

    /// Живой поток (AirPlay): вернуть отправителя PCM 48 кГц моно.
    /// Закрыть отправителя = конец.
    pub fn play_live(
        self: &std::sync::Arc<Self>,
        kind: &str,
        title: &str,
        device_id: &str,
    ) -> Result<mpsc::Sender<Vec<i16>>> {
        let (tx, rx) = mpsc::channel(QUEUE);
        self.start(Source::Live(rx), kind, title, device_id, None);
        Ok(tx)
    }

    /// Номер текущего запуска (для проверки, что поток ещё наш).
    pub fn run_id(&self) -> u64 {
        self.inner.lock().unwrap().run_id
    }

    pub async fn episodes(&self, feed: &str) -> Result<Vec<Episode>> {
        let r = self
            .http
            .get(feed)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .context("RSS")?
            .error_for_status()
            .context("RSS")?;
        let mut body = Vec::new();
        let mut st = r.bytes_stream();
        while let Some(c) = st.next().await {
            body.extend_from_slice(&c.context("RSS")?);
            if body.len() > self.cfg.max_feed_bytes {
                bail!(crate::tr!(
                    "RSS больше {} байт",
                    "RSS is larger than {} bytes",
                    self.cfg.max_feed_bytes
                ));
            }
        }
        let eps = parse_feed(&String::from_utf8_lossy(&body));
        if eps.is_empty() {
            bail!(crate::tr!(
                "в RSS нет выпусков с аудио",
                "RSS has no episodes with audio"
            ));
        }
        Ok(eps)
    }

    /// Плейлист .m3u/.pls -> адрес потока. Обычный поток — как есть.
    async fn resolve(&self, url: &str) -> Result<String> {
        let lower = url.to_lowercase();
        let path = lower.split(['?', '#']).next().unwrap_or("");
        if !(path.ends_with(".m3u") || path.ends_with(".pls") || path.ends_with(".m3u8")) {
            return Ok(url.to_string());
        }
        let mut r = self
            .http
            .get(url)
            .timeout(Duration::from_secs(15))
            .send()
            .await?
            .error_for_status()?;
        // Плейлист — пара строк. Не читать в память что попало (64 КБ хватит с запасом).
        const MAX: usize = 64 * 1024;
        let mut body = Vec::new();
        while let Some(chunk) = r.chunk().await? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX {
                bail!(crate::tr!(
                    "плейлист больше 64 КБ",
                    "the playlist is larger than 64 KB"
                ));
            }
        }
        let text = String::from_utf8_lossy(&body);
        let inner = parse_playlist(&text)?.ok_or_else(|| {
            anyhow!(crate::tr!(
                "в плейлисте нет ссылки",
                "the playlist has no link"
            ))
        })?;
        crate::radio::check_url(&inner)
            .context(crate::trs!("ссылка из плейлиста", "link from the playlist"))?;
        if crate::radio::host_blocked(&inner, false) {
            bail!(crate::tr!(
                "плейлист ведёт на служебный адрес",
                "the playlist points to a private address"
            ));
        }
        Ok(inner)
    }

    fn start(
        self: &std::sync::Arc<Self>,
        src: Source,
        kind: &str,
        title: &str,
        device_id: &str,
        minutes: Option<u32>,
    ) {
        // Своё время у потока — это таймер сна (общий, его видно и можно отменить).
        if let Some(m) = minutes {
            self.set_sleep(m, device_id, None);
        }
        let mut i = self.inner.lock().unwrap();
        if let Some(t) = i.task.take() {
            t.abort();
        }
        i.run_id += 1;
        let run_id = i.run_id;
        i.now = Some(NowPlaying {
            kind: kind.into(),
            title: title.into(),
            until: None,
            track: None,
        });
        let radio = kind == "radio";
        {
            let (tx, rx) = mpsc::channel(QUEUE);
            i.rx = Some((run_id, rx));
            let fade = Duration::from_secs(self.cfg.fade_s as u64);
            let gain = self.cfg.sound_gain;
            // Выравнивание громкости: всё, кроме синтетических звуков для сна
            // (у них своя тихая громкость sound_gain) и AirPlay (громкость
            // задаёт телефон, AGC перебивал бы его ползунок).
            let level_key = (!matches!(src, Source::Sound(_)) && kind != "airplay")
                .then(|| format!("{kind}:{title}"));
            let state = self.state.clone();
            let http = self.http.clone();
            let sleep_at = Arc::clone(&self.sleep_at);
            let me = Arc::clone(self);
            let dev = device_id.to_string();
            i.task = Some(tokio::spawn(async move {
                // Производитель -> затухание по таймеру сна -> колонка.
                let out = tx;
                let (tx, mut prx) = mpsc::channel::<Vec<i16>>(4);
                let fader = async move {
                    // Поправка запоминается и когда задачу абортят (stop, смена
                    // станции): иначе прослушивание короче 5 мин не сохранялось.
                    let mut guard = LevelSave {
                        lev: level_key.as_ref().map(|k| {
                            crate::loudness::Leveler::new(
                                crate::loudness::MUSIC,
                                crate::loudness::remembered(&state, k),
                            )
                        }),
                        key: level_key,
                        state,
                    };
                    let mut saved_at = Instant::now();
                    while let Some(mut b) = prx.recv().await {
                        if let Some(l) = guard.lev.as_mut() {
                            l.process(&mut b);
                        }
                        // Поправка меняется медленно: раз в 5 минут хватает,
                        // а запись с fsync раз в 30 с — это ~1000 записей на
                        // eMMC за ночь радио.
                        if saved_at.elapsed() > LOUDNESS_SAVE_EVERY {
                            saved_at = Instant::now();
                            guard.save();
                        }
                        let at = *sleep_at.lock().unwrap();
                        let now = Instant::now();
                        // После срабатывания — тишина ещё пару секунд: таймер
                        // успевает поставить Spotify на паузу до конца потока.
                        if at.is_some_and(|a| now >= a + Duration::from_secs(3)) {
                            break;
                        }
                        let g = sleep_gain(at, now, fade);
                        if g < 1.0 {
                            b.iter_mut().for_each(|s| *s = (*s as f32 * g) as i16);
                        }
                        if out.send(b).await.is_err() {
                            break;
                        }
                    }
                    drop(guard);
                };
                // Своего конца у потоков нет: выключает таймер сна.
                let deadline = None;
                let me2 = Arc::clone(&me);
                let on_track: OnTrack = Arc::new(move |t| me2.set_track(run_id, t));
                let produce = async move {
                    match src {
                        Source::Sound(k) => produce_noise(k, gain, deadline, fade, tx).await,
                        Source::Url(u) if radio => {
                            produce_radio(http, u, deadline, fade, tx, on_track).await
                        }
                        Source::Url(u) => produce_url(http, u, deadline, fade, tx, None).await,
                        Source::Live(mut rx) => {
                            while let Some(b) = rx.recv().await {
                                if tx.send(b).await.is_err() {
                                    break;
                                }
                            }
                            Ok(())
                        }
                    }
                };
                let (r, ()) = tokio::join!(produce, fader);
                if let Err(e) = r {
                    tracing::warn!("{}", crate::tr!("медиа: {e:#}", "media: {e:#}"));
                }
                me.finished(run_id, &dev);
            }));
        }
        drop(i);
        tracing::info!(
            kind,
            title,
            "{}",
            crate::tr!("медиа: играю", "media: playing")
        );
        let _ = self.events.send(DeviceEvent::Media {
            device_id: device_id.to_string(),
            play: true,
            run_id,
        });
    }
}

async fn produce_noise(
    kind: SoundKind,
    gain: f32,
    deadline: Option<Instant>,
    fade: Duration,
    tx: mpsc::Sender<Vec<i16>>,
) -> Result<()> {
    let mut n = Noise::new(kind);
    let mut sent = 0u64;
    loop {
        let now = Instant::now();
        let env = envelope(audio_time(sent), now, deadline, fade);
        sent += CHUNK as u64;
        if deadline.is_some_and(|d| now >= d) {
            return Ok(());
        }
        let mut buf = vec![0i16; CHUNK];
        n.fill(&mut buf, gain * env);
        if tx.send(buf).await.is_err() {
            return Ok(());
        }
    }
}

/// Читатель для декодера: байты из сети через канал.
struct ChanReader {
    rx: mpsc::Receiver<bytes::Bytes>,
    cur: bytes::Bytes,
}

impl Read for ChanReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.cur.is_empty() {
            match self.rx.blocking_recv() {
                Some(b) => self.cur = b,
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.cur.len());
        buf[..n].copy_from_slice(&self.cur[..n]);
        self.cur = self.cur.slice(n..);
        Ok(n)
    }
}

async fn produce_url(
    http: reqwest::Client,
    url: String,
    deadline: Option<Instant>,
    fade: Duration,
    tx: mpsc::Sender<Vec<i16>>,
    on_track: Option<OnTrack>,
) -> Result<()> {
    let r = http
        .get(&url)
        .header("Icy-MetaData", if on_track.is_some() { "1" } else { "0" })
        .send()
        .await
        .context(crate::trs!("поток", "stream"))?
        .error_for_status()
        .context(crate::trs!("поток", "stream"))?;
    let ctype = r
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    // Сервер вставляет метаданные каждые metaint байт; без заголовка их нет.
    let mut icy = r
        .headers()
        .get("icy-metaint")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|n| *n > 0)
        .zip(on_track)
        .map(|(n, f)| (IcyStrip::new(n), f));
    let ext = hint_ext(&ctype, &url);
    let (btx, brx) = mpsc::channel::<bytes::Bytes>(32);
    let dec = tokio::task::spawn_blocking(move || {
        decode(
            ChanReader {
                rx: brx,
                cur: bytes::Bytes::new(),
            },
            ext,
            deadline,
            fade,
            tx,
        )
    });
    let mut st = r.bytes_stream();
    let net = async {
        while let Some(c) = st.next().await {
            let mut c = c.context(crate::trs!("поток", "stream"))?;
            if let Some((strip, f)) = icy.as_mut() {
                let (audio, meta) = strip.feed(&c);
                for m in meta {
                    if let Some(t) = icy_title(&m) {
                        f(Some(t).filter(|t| !t.is_empty()));
                    }
                }
                c = bytes::Bytes::from(audio);
            }
            if c.is_empty() {
                continue;
            }
            if btx.send(c).await.is_err() {
                break;
            }
        }
        drop(btx);
        anyhow::Ok(())
    };
    let (n, d) = tokio::join!(net, dec);
    d.map_err(|e| anyhow!(crate::tr!("декодер: {e}", "decoder: {e}")))??;
    n
}

/// Сообщить название трека из потока.
pub type OnTrack = Arc<dyn Fn(Option<String>) + Send + Sync>;

/// Вырезает ICY-метаданные из потока: после каждых `metaint` байт звука
/// идёт байт длины L и L*16 байт текста `StreamTitle='…';`.
pub struct IcyStrip {
    metaint: usize,
    /// Сколько байт звука осталось до блока метаданных.
    left: usize,
    /// Длина текущего блока (None — ждём байт длины), уже набранное.
    meta: Option<(usize, Vec<u8>)>,
}

impl IcyStrip {
    pub fn new(metaint: usize) -> Self {
        Self {
            metaint,
            left: metaint,
            meta: None,
        }
    }

    /// Вернуть звук без метаданных и законченные блоки метаданных.
    pub fn feed(&mut self, mut b: &[u8]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let mut audio = Vec::with_capacity(b.len());
        let mut out = vec![];
        while !b.is_empty() {
            if self.left > 0 {
                let n = self.left.min(b.len());
                audio.extend_from_slice(&b[..n]);
                self.left -= n;
                b = &b[n..];
                continue;
            }
            match self.meta.as_mut() {
                None => {
                    let len = b[0] as usize * 16;
                    b = &b[1..];
                    if len == 0 {
                        self.left = self.metaint;
                    } else {
                        self.meta = Some((len, Vec::with_capacity(len)));
                    }
                }
                Some((len, buf)) => {
                    let n = (*len - buf.len()).min(b.len());
                    buf.extend_from_slice(&b[..n]);
                    b = &b[n..];
                    if buf.len() == *len {
                        out.push(std::mem::take(buf));
                        self.meta = None;
                        self.left = self.metaint;
                    }
                }
            }
        }
        (audio, out)
    }
}

/// `StreamTitle='Artist - Song';StreamUrl='';` -> «Artist - Song».
/// None — в блоке нет StreamTitle.
pub fn icy_title(meta: &[u8]) -> Option<String> {
    let end = meta.iter().position(|&c| c == 0).unwrap_or(meta.len());
    let text = String::from_utf8(meta[..end].to_vec())
        .unwrap_or_else(|_| meta[..end].iter().map(|&c| c as char).collect());
    let start = text.find("StreamTitle='")? + "StreamTitle='".len();
    let rest = &text[start..];
    let stop = rest.find("';").unwrap_or_else(|| rest.rfind('\'').unwrap_or(rest.len()));
    let t: String = rest[..stop].trim().chars().take(200).collect();
    Some(t.trim_matches(|c: char| c == '-' || c.is_whitespace()).to_string())
}

/// Радио бесконечно: обрыв сети -> переподключиться (до 5 раз подряд,
/// пауза 2, 4, 6... с). Поиграло дольше минуты -> счётчик заново.
async fn produce_radio(
    http: reqwest::Client,
    url: String,
    deadline: Option<Instant>,
    fade: Duration,
    tx: mpsc::Sender<Vec<i16>>,
    on_track: OnTrack,
) -> Result<()> {
    let mut fails = 0u32;
    let mut failing_since: Option<Instant> = None;
    // Станция уже играла в этом запуске (иначе мёртвая ссылка: сдаться быстро).
    let mut played = false;
    loop {
        let t0 = Instant::now();
        let r = produce_url(
            http.clone(),
            url.clone(),
            deadline,
            fade,
            tx.clone(),
            Some(Arc::clone(&on_track)),
        )
        .await;
        if tx.is_closed() || deadline.is_some_and(|d| Instant::now() >= d) {
            return r;
        }
        if t0.elapsed() > Duration::from_secs(60) {
            fails = 0;
            failing_since = None;
            played = true;
        }
        fails += 1;
        let since = *failing_since.get_or_insert(t0);
        let Some(pause) = radio_retry(fails, since.elapsed(), played) else {
            return r.and_then(|_| {
                Err(anyhow!(crate::tr!(
                    "радио обрывается",
                    "the radio keeps breaking off"
                )))
            });
        };
        match &r {
            Err(e) => tracing::warn!(
                fails,
                "{}",
                crate::tr!(
                    "радио: {e:#}, переподключаюсь",
                    "radio: {e:#}, reconnecting"
                )
            ),
            Ok(()) => tracing::warn!(
                fails,
                "{}",
                crate::tr!(
                    "радио: поток кончился, переподключаюсь",
                    "radio: the stream ended, reconnecting"
                )
            ),
        }
        tokio::time::sleep(pause).await;
    }
}

/// Сколько ждать перед новой попыткой радио; None — сдаться. Обрыв Wi-Fi на
/// минуту-две (роутер перезагрузился) не должен выключать радио на ночь
/// насовсем: пробуем до RADIO_GIVE_UP подряд, пауза растёт до 30 с.
/// Станция, которая ещё ни разу не играла, — 5 попыток, как раньше.
const RADIO_GIVE_UP: Duration = Duration::from_secs(10 * 60);

fn radio_retry(fails: u32, failing_for: Duration, played: bool) -> Option<Duration> {
    let more = if played {
        failing_for < RADIO_GIVE_UP
    } else {
        fails <= 5
    };
    more.then(|| Duration::from_secs((2 * fails as u64).min(30)))
}

fn hint_ext(ctype: &str, url: &str) -> Option<&'static str> {
    let path = url.to_lowercase();
    let path = path.split(['?', '#']).next().unwrap_or("").to_string();
    if ctype.contains("mpeg") || ctype.contains("mp3") || path.ends_with(".mp3") {
        Some("mp3")
    } else if ctype.contains("aac") || path.ends_with(".aac") {
        Some("aac")
    } else if ctype.contains("mp4")
        || ctype.contains("m4a")
        || path.ends_with(".m4a")
        || path.ends_with(".mp4")
    {
        Some("m4a")
    } else if ctype.contains("ogg") || path.ends_with(".ogg") || path.ends_with(".oga") {
        Some("ogg")
    } else {
        None
    }
}

/// Длительность `samples` сэмплов при 48 кГц.
pub fn audio_time(samples: u64) -> Duration {
    Duration::from_micros(samples * 1_000_000 / RATE as u64)
}

/// Декодировать поток в 48 kHz mono и отдать кусками. Блокирующий.
pub fn decode<R: Read + Send + Sync + 'static>(
    reader: R,
    ext: Option<&str>,
    deadline: Option<Instant>,
    fade: Duration,
    tx: mpsc::Sender<Vec<i16>>,
) -> Result<()> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::errors::Error;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::{MediaSourceStream, ReadOnlySource};
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let mss = MediaSourceStream::new(Box::new(ReadOnlySource::new(reader)), Default::default());
    let mut hint = Hint::new();
    if let Some(e) = ext {
        hint.with_extension(e);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .context(crate::trs!(
            "формат потока не распознан",
            "stream format not recognized"
        ))?;
    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| anyhow!(crate::tr!("в потоке нет звука", "the stream has no audio")))?
        .clone();
    let mut dec = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .context(crate::trs!(
            "кодек не поддерживается",
            "codec not supported"
        ))?;
    let mut rs: Option<(u32, crate::dsp::Resampler)> = None;
    let mut out: Vec<i16> = Vec::with_capacity(CHUNK * 2);
    let mut sent = 0u64;
    let mut bad = 0u32;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(_)) => break,
            Err(Error::ResetRequired) => break,
            Err(e) => return Err(anyhow!(crate::tr!("поток: {e}", "stream: {e}"))),
        };
        if packet.track_id() != track.id {
            continue;
        }
        let buf = match dec.decode(&packet) {
            Ok(b) => {
                bad = 0;
                b
            }
            Err(Error::DecodeError(_)) => {
                bad += 1;
                if bad > 50 {
                    bail!(crate::tr!(
                        "слишком много битых кадров",
                        "too many broken frames"
                    ));
                }
                continue;
            }
            Err(e) => return Err(anyhow!(crate::tr!("декодер: {e}", "decoder: {e}"))),
        };
        let spec = *buf.spec();
        if !crate::dsp::valid_rate(spec.rate) {
            bail!(crate::tr!(
                "странная частота потока: {} Гц",
                "odd stream sample rate: {} Hz",
                spec.rate
            ));
        }
        let mut sb = SampleBuffer::<i16>::new(buf.capacity() as u64, spec);
        sb.copy_interleaved_ref(buf);
        let mono = crate::dsp::downmix(sb.samples(), spec.channels.count() as u16);
        let r = match &mut rs {
            Some((rate, r)) if *rate == spec.rate => r,
            _ => {
                &mut rs
                    .insert((spec.rate, crate::dsp::Resampler::new(spec.rate, RATE)))
                    .1
            }
        };
        out.extend(r.process(&mono));
        while out.len() >= CHUNK {
            let now = Instant::now();
            if deadline.is_some_and(|d| now >= d) {
                return Ok(());
            }
            let env = envelope(audio_time(sent), now, deadline, fade);
            sent += CHUNK as u64;
            let mut chunk: Vec<i16> = out.drain(..CHUNK).collect();
            if env < 1.0 {
                for s in chunk.iter_mut() {
                    *s = (*s as f32 * env) as i16;
                }
            }
            if tx.blocking_send(chunk).is_err() {
                return Ok(());
            }
        }
    }
    if !out.is_empty() {
        let _ = tx.blocking_send(out);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radio_retries_through_short_outage() {
        // Первая пауза 2 с, растёт до 30 с, через 10 минут обрывов — конец.
        let s = Duration::from_secs;
        assert_eq!(radio_retry(1, Duration::ZERO, true), Some(s(2)));
        assert_eq!(radio_retry(6, s(40), true), Some(s(12)));
        assert_eq!(radio_retry(30, s(300), true), Some(s(30)));
        assert_eq!(radio_retry(40, s(601), true), None);
        // Мёртвая ссылка: не мучаем 10 минут.
        assert_eq!(radio_retry(5, s(20), false), Some(s(10)));
        assert_eq!(radio_retry(6, s(30), false), None);
    }

    #[test]
    fn icy_metadata_is_stripped_and_parsed() {
        let title = b"StreamTitle='Daft Punk - Around the World';StreamUrl='';";
        let blocks = title.len().div_ceil(16);
        let mut meta = vec![blocks as u8];
        meta.extend_from_slice(title);
        meta.resize(1 + blocks * 16, 0);
        let mut stream = vec![1u8; 5];
        stream.extend(&meta);
        stream.extend([2u8; 5]);
        stream.push(0); // пустой блок
        stream.extend([3u8; 2]);
        // По байту за раз: границы кусков где угодно.
        let mut s = IcyStrip::new(5);
        let (mut audio, mut got) = (vec![], vec![]);
        for b in &stream {
            let (a, m) = s.feed(std::slice::from_ref(b));
            audio.extend(a);
            got.extend(m);
        }
        assert_eq!(audio, [[1u8; 5].as_slice(), &[2; 5], &[3; 2]].concat());
        assert_eq!(got.len(), 1);
        assert_eq!(icy_title(&got[0]).as_deref(), Some("Daft Punk - Around the World"));
        assert_eq!(icy_title(b"StreamTitle='';\0\0").as_deref(), Some(""));
        assert_eq!(icy_title(b"StreamUrl='x';"), None);
    }

    fn st(name: &str, aliases: &[&str]) -> Station {
        Station {
            name: name.into(),
            url: "http://x".into(),
            aliases: aliases.iter().map(|s| s.to_string()).collect(),
            tags: vec![],
        }
    }

    #[test]
    fn station_lookup() {
        let l = vec![
            st("Радио Джаз", &["джаз", "jazz"]),
            st("Relax FM", &["релакс"]),
        ];
        assert_eq!(find_station(&l, "джаз").unwrap().name, "Радио Джаз");
        assert_eq!(find_station(&l, "relax fm").unwrap().name, "Relax FM");
        assert_eq!(find_station(&l, "радио релакс").unwrap().name, "Relax FM");
        assert!(find_station(&l, "рок").is_none());
        assert!(find_station(&l, "радио").is_none());

        let b = crate::radio::builtin();
        let f = |q: &str| find_station(&b, q).map(|s| s.name.as_str());
        assert_eq!(f("рекорд"), Some("Радио Рекорд"));
        assert_eq!(f("радио рекорд"), Some("Радио Рекорд"));
        assert_eq!(f("рекорд транс"), Some("Рекорд Трансмиссия"));
        assert_eq!(f("радио рекорд транс"), Some("Рекорд Трансмиссия"));
        assert_eq!(f("рекорд техно"), Some("Рекорд Техно"));
        assert_eq!(f("какое-нибудь техно"), Some("Рекорд Техно"));
        assert_eq!(f("рекорд дип хаус"), Some("Рекорд Дип"));
        assert_eq!(f("хаус"), Some("Рекорд Вип Хаус"));
        assert_eq!(f("транс хиты"), Some("Рекорд Транс Хитс"));
        assert_eq!(f("русское радио"), Some("Русское Радио"));
        assert_eq!(f("маяк"), Some("Маяк"));
        assert_eq!(f("drum and bass"), Some("Пиратская станция"));
        assert_eq!(f("джаз"), Some("KJazz 88.1 FM"));
        assert_eq!(f("рекорд ремикс"), Some("Рекорд Ремикс"));
        assert_eq!(f("включи радио рекорд ремикс"), Some("Рекорд Ремикс"));
        assert_eq!(f("record remix"), Some("Рекорд Ремикс"));
        assert_eq!(f("ремиксы"), Some("Рекорд Ремикс"));
        assert_eq!(f("рекорд мегамикс"), Some("Рекорд Мегамикс"));
        assert_eq!(f("хаус хиты"), Some("Рекорд Хаус Хитс"));
        assert_eq!(f("рекорд дабстеп"), Some("Рекорд Дабстеп"));
        assert_eq!(f("медляки"), Some("Медляк FM"));
        assert_eq!(f("рок"), Some("Рекорд Рок"));
        assert_eq!(f("опера в ла скала"), None);
    }

    #[test]
    fn sound_words() {
        assert_eq!(SoundKind::parse("шум дождя"), Some(SoundKind::Rain));
        assert_eq!(SoundKind::parse("включи белый шум"), Some(SoundKind::White));
        assert_eq!(SoundKind::parse("розовый шум"), Some(SoundKind::Pink));
        assert_eq!(SoundKind::parse("ocean waves"), Some(SoundKind::Ocean));
        assert_eq!(SoundKind::parse("rain"), Some(SoundKind::Rain));
        assert_eq!(SoundKind::parse("свет"), None);
        assert_eq!(SoundKind::parse("включи моргенштерна"), None);
        assert_eq!(SoundKind::parse("шум моря"), Some(SoundKind::Ocean));
        assert_eq!(SoundKind::parse("fantasy"), None);
        assert_eq!(SoundKind::parse("fan"), Some(SoundKind::Fan));
        assert_eq!(SoundKind::parse("sea"), Some(SoundKind::Ocean));
        assert_eq!(SoundKind::parse("season"), None);
    }

    #[test]
    fn noise_levels_sane() {
        for k in SoundKind::ALL {
            let mut n = Noise::new(k);
            let mut b = vec![0i16; RATE as usize];
            n.fill(&mut b, 0.25);
            let r = crate::dsp::rms(&b);
            assert!(r > 0.01 && r < 0.3, "{k:?} rms {r}");
        }
    }

    #[test]
    fn feed_and_playlist() {
        let xml = r#"<rss><channel><title>Шоу</title>
            <item><title><![CDATA[Выпуск 2 & итоги]]></title><enclosure url="https://cdn/e2.mp3?a=1&amp;b=2" type="audio/mpeg"/></item>
            <item><title>Выпуск 1</title><enclosure type='audio/mpeg' url='https://cdn/e1.mp3'/></item>
            <item><title>Без аудио</title></item></channel></rss>"#;
        let e = parse_feed(xml);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].title, "Выпуск 2 & итоги");
        assert_eq!(e[0].url, "https://cdn/e2.mp3?a=1&b=2");
        assert_eq!(e[1].url, "https://cdn/e1.mp3");
        assert_eq!(
            parse_playlist("[playlist]\nNumberOfEntries=1\nFile1=http://s/stream\n").unwrap(),
            Some("http://s/stream".into())
        );
        assert_eq!(
            parse_playlist("#EXTM3U\n#EXTINF:-1,X\nhttps://s/a.mp3\n").unwrap(),
            Some("https://s/a.mp3".into())
        );
        assert!(parse_playlist("#EXTM3U\n#EXT-X-VERSION:3\n").is_err());
    }

    #[test]
    fn sleep_gain_fades_out() {
        let t0 = Instant::now();
        let s = Duration::from_secs;
        assert_eq!(sleep_gain(None, t0, s(20)), 1.0);
        assert_eq!(sleep_gain(Some(t0 + s(100)), t0, s(20)), 1.0);
        let g = sleep_gain(Some(t0 + s(10)), t0, s(20));
        assert!((g - 0.5).abs() < 0.01, "{g}");
        assert_eq!(sleep_gain(Some(t0), t0 + s(1), s(20)), 0.0);
        assert_eq!(sleep_gain(Some(t0 + s(5)), t0, Duration::ZERO), 1.0);
    }

    #[tokio::test]
    async fn sleep_timer_set_replace_cancel() {
        let (ev, _) = broadcast::channel(8);
        let m = Arc::new(Media::new(
            crate::config::MediaSection::default(),
            ev,
            crate::state::StateDir::memory(),
        ));
        assert_eq!(m.sleep_until(), None);
        assert_eq!(m.set_sleep(30, "d", None), 30);
        let first = m.sleep_until().unwrap();
        assert!((first - crate::timers::now() - 1800).abs() <= 1);
        assert_eq!(m.set_sleep(100_000, "d", None), 720);
        assert!(m.sleep_until().unwrap() > first);
        assert!(m.cancel_sleep());
        assert_eq!(m.sleep_until(), None);
        assert!(!m.cancel_sleep());
    }

    /// Поток кончился сам: таймер сна снят, поправка громкости запомнена,
    /// даже если слушали меньше 5 минут.
    #[tokio::test]
    async fn stream_end_clears_sleep_and_saves_level() {
        let dir = std::env::temp_dir().join(format!("dv-media-end-{}", std::process::id()));
        let st = crate::state::StateDir::new(&dir).unwrap();
        let (ev, _) = broadcast::channel(8);
        let m = Arc::new(Media::new(
            crate::config::MediaSection::default(),
            ev,
            st.clone(),
        ));
        let tx = m.play_live("radio", "Тест", "d").unwrap();
        m.set_sleep(30, "d", None);
        let mut rx = m.take_stream(m.run_id()).unwrap();
        let loud: Vec<i16> = (0..4800).map(|i| if i % 2 == 0 { 8000 } else { -8000 }).collect();
        for _ in 0..20 {
            tx.send(loud.clone()).await.unwrap();
            rx.recv().await.unwrap();
        }
        drop(tx);
        for _ in 0..50 {
            if m.now().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(m.now().is_none());
        assert_eq!(m.sleep_until(), None, "таймер сна остался");
        assert!(crate::loudness::remembered(&st, "radio:Тест").is_some());
        // Аборт (stop) тоже запоминает.
        let tx = m.play_live("radio", "Другая", "d").unwrap();
        let mut rx = m.take_stream(m.run_id()).unwrap();
        for _ in 0..20 {
            tx.send(loud.clone()).await.unwrap();
            rx.recv().await.unwrap();
        }
        m.stop("d");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(crate::loudness::remembered(&st, "radio:Другая").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn envelope_fades() {
        let t0 = Instant::now();
        let end = t0 + Duration::from_secs(100);
        let f = Duration::from_secs(20);
        let s = Duration::from_secs;
        // Начало: тихо по отданному звуку, даже если часы ушли вперёд.
        assert!(envelope(s(0), t0 + s(1), Some(end), f) < 0.01);
        assert!((envelope(s(1), t0, Some(end), f) - 0.5).abs() < 0.01);
        assert_eq!(envelope(s(50), t0 + s(50), Some(end), f), 1.0);
        let e = envelope(s(90), t0 + s(90), Some(end), f);
        assert!((e - 0.5).abs() < 0.01, "{e}");
        assert_eq!(envelope(s(100), end, Some(end), f), 0.0);
    }

    #[test]
    fn decode_wav_like_mp3_missing_is_error() {
        let (tx, _rx) = mpsc::channel(4);
        let r = decode(
            std::io::Cursor::new(vec![0u8; 1000]),
            Some("mp3"),
            None,
            Duration::ZERO,
            tx,
        );
        assert!(r.is_err());
    }
}
