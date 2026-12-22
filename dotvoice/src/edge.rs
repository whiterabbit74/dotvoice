//! Режим «только колонка»: dotvoice сам играет роль контроллера EchoMuse.
//!
//! Прошивка Echo (EchoMuse device) подключается к контроллеру по трём
//! WebSocket: /control (JSON), /data (звук), /shell (не нужен). Адрес берётся из
//! /data/local/etc/echomuse/controller.json — туда кладётся 127.0.0.1 и порт
//! edge (docs/ON-DEVICE.md). Тогда весь ассистент работает на самой Echo, без
//! домашнего сервера. Wake word слушает сама Echo (owwOnDevice = on).
//!
//! Реализовано минимальное подмножество протокола
//! (EchoMuse docs/device-controller-interface.md, docs/listening.md):
//! register -> ack{features:[listen_session]} + config; ping каждые 20 с;
//! oww_wake{session} -> listen_ack -> звонок; 0x07/0x01 -> микрофон движка;
//! 0x02/0x03 -> динамик; button -> положить трубку или начать звонок.
//! Плюс: таймеры/будильники звенят сами (сигналы + красный свет), громкость
//! голосом, режим вкл/выкл (mode_file), выбор движка по [routes].
//! Ещё: радио/подкасты/звуки для сна на музыкальной плоскости 0x04 (голос
//! её приглушает, `duck`), ночной режим, продолжение разговора, кольцо как
//! индикатор (пропущенный будильник, ночь, ошибки).
//! Не реализовано: TLS/токены (Echo без CA ходит по ws://), BLE,
//! OTA, Wi-Fi, Home Assistant ESPHome. Для них нужен полный контроллер.

use crate::call_window::CallWindow;
use crate::config::{EdgeSection, EngineKind};
use crate::echo::{self, EchoMeter};
use crate::engine::{self, CallParams, Command};
use crate::pacer::{self, Pacer};
use crate::proto::ServerMsg;
use crate::ring::{self, Ring};
use crate::runtime::{DeviceEvent, Runtime};
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

const MIC_HEADER: usize = 3; // [0x01][seq u16]
const SESSION_HEADER: usize = 7; // [0x07][session u32][seq u16]
/// Клип прошивки dot2: [0x40][u32 BE длина заголовка][JSON][S16LE моно].
const WAKE_CLIP: u8 = 0x40;
const PING_EVERY: Duration = Duration::from_secs(20);
/// Echo шлёт WS ping/pong каждые 20 с: тишина дольше = мёртвый сокет.
const READ_IDLE: Duration = Duration::from_secs(60);
/// Предел на одну запись в сокет (полный буфер ядра не держит нас вечно).
const WRITE_WAIT: Duration = Duration::from_secs(10);
/// Команд к Echo в очереди, не больше (свет, звук, микрофон — десятки в секунду максимум).
const CONTROL_QUEUE: usize = 256;
/// Запас музыки в Echo, периодов (~1.3 с; em_player держит ~1.5 с).
const MUSIC_LEAD: usize = 30;
/// После конца звука микрофон ещё столько слышит эхо комнаты (aecTailMs 300 + запас).
const ECHO_TAIL: Duration = Duration::from_millis(500);
/// Приглушение ответа, пока проверяется, не человек ли заговорил (−15 дБ).
const DUCK_GAIN: f32 = 0.178;

/// Что сейчас происходит с Echo.
impl DeviceState {
    fn music_run_active(&self) -> bool {
        self.audio_mix && self.music_run != 0
    }

    /// Обе плоскости Echo подключены: звук и свет дойдут.
    fn linked(&self) -> bool {
        self.control_tx.is_some() && self.data_tx.is_some()
    }
}

/// Самая тихая громкость звонка будильника/таймера (шкала 0..1, ≈ −29 дБ),
/// если своя громкость будильника не задана.
const RING_FLOOR: f32 = 0.4;

/// Сколько будильник ждёт переподключения Echo, прежде чем звонить как есть.
const RING_WAIT_LINK: Duration = Duration::from_secs(120);
/// Сколько будильник ждёт конца разговора с ассистентом, прежде чем его прервать.
const RING_WAIT_CALL: Duration = Duration::from_secs(30);

/// Кольцо «пропущенный звонок».
fn missed_led() -> Value {
    json!({"type": "led_anim", "anim": {
        "pattern": "pulse", "colors": [[255, 140, 0]], "periodMs": 3000, "ttlSec": 0}})
}

/// Дольше — долгое нажатие (разговор даже при музыке).
const LONG_PRESS: Duration = Duration::from_millis(600);

/// Окно, в котором считаются ночные зовы ([night] wake_insist).
const NIGHT_INSIST_WINDOW: Duration = Duration::from_secs(30);

/// Ночью при ignore_wake: ещё один зов в `calls`. true = позвали `need` раз за
/// NIGHT_INSIST_WINDOW, пора ответить (счёт начинается заново). `need` 0 = никогда.
fn night_insist(calls: &mut Vec<Instant>, now: Instant, need: u8) -> bool {
    calls.retain(|t| now.duration_since(*t) < NIGHT_INSIST_WINDOW);
    calls.push(now);
    if need > 0 && calls.len() >= need as usize {
        calls.clear();
        return true;
    }
    false
}

/// Короткий тусклый знак кольцом: слово услышано, но колонка не отвечает
/// (ночь — фиолетовый, ассистент выключен — красный). Гаснет сам.
fn ignored_wake_led(why: &str) -> Value {
    let c = if why == "night" { [40, 0, 110] } else { [90, 0, 0] };
    json!({"type": "led_anim", "anim": {
        "pattern": "pulse", "colors": [c], "periodMs": 1200, "ttlSec": 2}})
}

/// Echo слушает слово несколькими микрофонами: одно «Хей Джарвис» приходит до
/// трёх раз. Повтор после отбоя словом — не просьба начать новый разговор.
const SAME_WORD: Duration = Duration::from_secs(2);

#[derive(Default)]
struct DeviceState {
    device_id: String,
    control_tx: Option<mpsc::Sender<Message>>,
    data_tx: Option<mpsc::Sender<Vec<u8>>>,
    call: Option<ActiveCall>,
    /// Идёт звонок будильника/таймера: true в канал = замолчать.
    ring: Option<watch::Sender<bool>>,
    /// Громкость до первого звонка с громкостью будильника: вернуть её после
    /// последнего из идущих подряд звонков.
    ring_restore: Option<f32>,
    /// Громкость по шкале 0..1 (crate::volume) — единственный источник правды.
    volume: f32,
    /// Уровни Echo, которые мы послали сами: их эхо volume_state не считается кнопкой.
    sent_levels: Vec<(u8, Instant)>,
    /// Последний уровень, который сообщила Echo.
    device_level: Option<u8>,
    /// Кнопки корпуса ниже порога Echo.
    buttons: crate::volume::ButtonTracker,
    /// Прошивка с volume_low: кнопки сами ходят ниже порога, догадки не нужны.
    volume_low: bool,
    /// Echo объявила audio_mix: музыка на своей плоскости 0x04.
    audio_mix: bool,
    /// Текущий запуск медиа (Media run_id). Другой run_id = цикл музыки выходит.
    music_run: u64,
    /// Горит «пропущенный звонок».
    missed: bool,
    /// Когда слово положило трубку Dots (SAME_WORD).
    word_hangup: Option<Instant>,
    /// Связь «динамик → микрофон» после эхоподавления (crate::echo), между звонками.
    echo_coupling: Option<f32>,
    /// Echo работает в приватном режиме (listen_state="local"): нужен mic_start
    /// без lock_mic для локального openWakeWord (звук наружу не шлётся).
    local_wake: bool,
    /// Плоскость /data прислала identify и готова к mic_start.
    data_identified: bool,
    /// Когда нажали кнопку (down=true); по отпусканию считаем длительность.
    button_down: Option<Instant>,
    /// Ночные зовы, которые колонка пропустила ([night] wake_insist).
    night_calls: Vec<Instant>,
}

struct ActiveCall {
    /// Сессия приватного прослушивания, с которой начался звонок.
    session: Option<u32>,
    /// Закрыта ли сессия (после перехода на непрерывный поток 0x01).
    session_closed: bool,
    mic_tx: mpsc::Sender<Vec<i16>>,
    cmd_tx: mpsc::Sender<Command>,
    stop_tx: watch::Sender<bool>,
    last_voice: Arc<std::sync::Mutex<Instant>>,
    echo: Arc<std::sync::Mutex<EchoMeter>>,
    /// Послали ли `beam_lock` на текущий поток микрофона. Каждый mic_start
    /// возвращает Echo на центральный микрофон, тогда флаг сбрасываем.
    beam_locked: bool,
    /// Начало сессии 0x07 ещё копится, чтобы срезать хвост слова (WakeTrim).
    trim: Option<WakeTrim>,
    /// На линии Dots: слово кладёт трубку, а не просит замолчать.
    dots: bool,
}

struct Edge {
    cfg: Arc<EdgeSection>,
    rt: Arc<Runtime>,
    dev: Mutex<DeviceState>,
}

fn load_volume(rt: &Runtime) -> Option<f32> {
    crate::volume::load(&rt.state)
}

fn save_volume(rt: &Runtime, v: f32) {
    crate::volume::save(&rt.state, v);
}

/// Шкала 0..1 → уровень Echo 0..127 по закону crate::volume.
pub fn ha_volume_to_device(v: f32) -> u8 {
    crate::volume::scale_to_level(v)
}

/// Уровень Echo 0..127 → шкала 0..1.
pub fn device_volume_to_ha(level: u8) -> f32 {
    crate::volume::level_to_scale(level)
}

pub async fn serve(cfg: Arc<EdgeSection>, rt: Arc<Runtime>) -> Result<()> {
    let listener = TcpListener::bind(&cfg.listen)
        .await
        .with_context(|| format!("bind {}", cfg.listen))?;
    tracing::info!(
        engine = rt.cfg.engine.as_str(),
        "{}",
        crate::tr!(
            "edge: жду Echo на ws://{}",
            "edge: waiting for the Echo on ws://{}",
            cfg.listen
        )
    );
    let edge = Arc::new(Edge {
        cfg,
        rt: Arc::clone(&rt),
        dev: Mutex::new(DeviceState {
            // Последняя известная громкость переживает перезапуск: ночь и утро
            // сравнивают с ней, а не с серединой шкалы.
            volume: load_volume(&rt).unwrap_or(0.5),
            ..Default::default()
        }),
    });
    {
        let edge = Arc::clone(&edge);
        let mut rx = rt.events.subscribe();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => Arc::clone(&edge).on_event(ev).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(
                            lost = n,
                            "{}",
                            crate::tr!(
                                "edge: пропущены события (очередь переполнена)",
                                "edge: events dropped (queue full)"
                            )
                        );
                    }
                    Err(_) => break,
                }
            }
        });
    }
    loop {
        let Some((stream, peer)) = crate::control::accept_lan(&listener).await else {
            continue;
        };
        let edge = Arc::clone(&edge);
        tokio::spawn(async move {
            if let Err(e) = edge.accept(stream).await {
                tracing::warn!(
                    %peer,
                    "{}",
                    crate::tr!("edge: соединение закрыто: {e:#}", "edge: connection closed: {e:#}")
                );
            }
        });
    }
}

/// Следующее сообщение Echo; ошибка, если она молчит дольше READ_IDLE.
async fn read_idle<S>(src: &mut S) -> Result<Option<Message>>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    match tokio::time::timeout(READ_IDLE, src.next()).await {
        Err(_) => anyhow::bail!(crate::tr!(
            "Echo молчит {} с, сокет мёртв",
            "the Echo has been silent for {} s, the socket is dead",
            READ_IDLE.as_secs()
        )),
        Ok(None) => Ok(None),
        Ok(Some(m)) => Ok(Some(m?)),
    }
}

/// Заголовок клипа прошивки dot2 (device/internal/client/wakeclip.go).
#[derive(Debug, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct WakeClip {
    kind: String,
    score: f64,
    threshold: f64,
    #[serde(default)]
    barge: bool,
    rate: u32,
    #[serde(default)]
    offset_ms: i64,
    #[serde(default)]
    age_ms: i64,
}

/// Кадр WAKE_CLIP: заголовок и звук; None, если кадр битый.
fn parse_wake_clip(b: &[u8]) -> Option<(WakeClip, &[u8])> {
    let n = u32::from_be_bytes(b.get(1..5)?.try_into().ok()?) as usize;
    let hdr = b.get(5..5usize.checked_add(n)?)?;
    let pcm = &b[5 + n..];
    let clip: WakeClip = serde_json::from_slice(hdr).ok()?;
    (clip.rate > 0 && !pcm.is_empty() && pcm.len() % 2 == 0).then_some((clip, pcm))
}

fn level(pcm: &[i16]) -> f32 {
    crate::dsp::rms(pcm)
}

/// Уровень кадра, на котором поворачиваем луч к говорящему (`beam_lock`):
/// порог речи из цикла данных и втрое выше ожидаемого эха колонки, как в
/// EchoMuse #1302 (там 3× шумового пола). Без луча команда идёт с
/// центрального микрофона, по замерам EchoMuse примерно на 14 дБ тише.
const BEAM_LOCK_RMS: f32 = 0.006;

fn beam_lock_due(l: f32, echo_expected: f32) -> bool {
    l >= BEAM_LOCK_RMS && l > 3.0 * echo_expected
}

/// Хвост слова активации в начале сессии 0x07 (EchoMuse #1173, #1278):
/// Echo отдаёт 260 мс до срабатывания, чтобы не потерять первое слово
/// слитной команды, и при паузе после слова в STT попадает его конец.
/// Копим начало сессии; если в первых TRIM_MAX_MS после громкого куска
/// есть пауза TRIM_GAP_WINS окон, всё до паузы отбрасываем. Паузы нет
/// (команда сразу за словом) — не режем ничего.
struct WakeTrim {
    buf: Vec<i16>,
}

const TRIM_WIN: usize = 320; // 20 мс при 16 кГц
const TRIM_MAX_MS: usize = 450;
const TRIM_GAP_WINS: usize = 3; // 60 мс тишины
const TRIM_QUIET_RMS: f32 = 0.004;
const TRIM_LOUD_RMS: f32 = 0.006;

impl WakeTrim {
    fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// None — ещё копим; Some((что отдать в STT, сколько сэмплов срезано)).
    fn push(&mut self, pcm: &[i16]) -> Option<(Vec<i16>, usize)> {
        self.buf.extend_from_slice(pcm);
        let cut = find_wake_cut(&self.buf)?;
        Some((self.buf.split_off(cut), cut))
    }

    fn flush(self) -> Vec<i16> {
        self.buf
    }
}

/// Где резать: Some(n) — решено (n = 0, если резать нечего), None — мало звука.
fn find_wake_cut(buf: &[i16]) -> Option<usize> {
    let wins: Vec<f32> = buf.as_chunks::<TRIM_WIN>().0.iter().map(|w| level(w)).collect();
    let last_start = TRIM_MAX_MS / 20;
    let mut loud = false;
    for i in 0..=last_start {
        if i + TRIM_GAP_WINS > wins.len() {
            return None;
        }
        if loud && wins[i..i + TRIM_GAP_WINS].iter().all(|&r| r < TRIM_QUIET_RMS) {
            return Some(i * TRIM_WIN);
        }
        loud |= wins[i] >= TRIM_LOUD_RMS;
    }
    Some(0)
}

impl Edge {
    async fn accept(self: Arc<Self>, stream: TcpStream) -> Result<()> {
        let _ = stream.set_nodelay(true);
        let mut path = String::new();
        let ws = tokio_tungstenite::accept_hdr_async(stream, |req: &Request, resp: Response| {
            path = req.uri().path().to_string();
            Ok(resp)
        })
        .await?;
        match path.as_str() {
            "/control" => self.control(ws).await,
            "/data" => self.data(ws).await,
            other => {
                tracing::info!(
                    "{}",
                    crate::tr!(
                        "edge: плоскость {other} не поддерживается",
                        "edge: plane {other} is not supported"
                    )
                );
                Ok(())
            }
        }
    }

    async fn send_control(&self, v: Value) {
        if let Some(tx) = &self.dev.lock().await.control_tx
            && let Err(mpsc::error::TrySendError::Full(_)) = tx.try_send(Message::text(v.to_string()))
        {
            // Echo не читает (запись висит до WRITE_WAIT): не копим без конца.
            tracing::warn!(
                "{}",
                crate::tr!(
                    "edge: очередь команд к Echo полна, команда пропущена",
                    "edge: the command queue to the Echo is full, command dropped"
                )
            );
        }
    }

    async fn control(
        self: Arc<Self>,
        ws: tokio_tungstenite::WebSocketStream<TcpStream>,
    ) -> Result<()> {
        let (mut sink, mut src) = ws.split();
        let (tx, mut rx) = mpsc::channel::<Message>(CONTROL_QUEUE);
        self.dev.lock().await.control_tx = Some(tx.clone());
        let writer = tokio::spawn(async move {
            // Первый ping только через PING_EVERY: EchoMuse ждёт ack первым сообщением.
            let mut ping =
                tokio::time::interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY);
            loop {
                tokio::select! {
                    m = rx.recv() => match m {
                        Some(m) => if !matches!(tokio::time::timeout(WRITE_WAIT, sink.send(m)).await, Ok(Ok(()))) { break },
                        None => break,
                    },
                    _ = ping.tick() => {
                        let m = Message::text(json!({"type": "ping"}).to_string());
                        if !matches!(tokio::time::timeout(WRITE_WAIT, sink.send(m)).await, Ok(Ok(()))) { break }
                    }
                }
            }
        });
        let mut failed = None;
        loop {
            let msg = match read_idle(&mut src).await {
                Ok(Some(m)) => m,
                Ok(None) => break,
                Err(e) => {
                    // Обрыв без закрытия: сначала прибраться, потом вернуть ошибку.
                    failed = Some(e);
                    break;
                }
            };
            let Message::Text(t) = msg else { continue };
            let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else {
                continue;
            };
            let kind = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
            match kind {
                "register" => self.on_register(&v).await,
                "oww_wake" => {
                    let session = v.get("session").and_then(|s| s.as_u64()).map(|s| s as u32);
                    let in_turn = v.get("in_turn").and_then(|x| x.as_bool()).unwrap_or(false);
                    // Оценка слова, порог, шум и «играла ли колонка»: по ним
                    // подбирают порог (ложные срабатывания, docs/listening.md EchoMuse).
                    let num = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(-1.0);
                    let wake = crate::journal::Wake {
                        at: jiff::Timestamp::now().as_millisecond(),
                        score: num("score"),
                        threshold: num("threshold"),
                        floor: num("floor"),
                        barge: v.get("barge").and_then(|x| x.as_bool()).unwrap_or(false),
                        action: String::new(),
                        model: self.cfg.wake_model.clone(),
                        ..Default::default()
                    };
                    tracing::info!(
                        score = wake.score,
                        threshold = wake.threshold,
                        floor = wake.floor,
                        barge = wake.barge,
                        ?session,
                        in_turn,
                        "edge: wake"
                    );
                    self.clone().on_wake(session, in_turn, wake).await;
                }
                "button" => self.clone().on_button(&v).await,
                "listen_state" => {
                    let st = v.get("state").and_then(|s| s.as_str()).unwrap_or("?");
                    tracing::info!(
                        state = st,
                        reason = v.get("reason").and_then(|s| s.as_str()).unwrap_or(""),
                        "edge: listen_state"
                    );
                    let arm = {
                        let mut d = self.dev.lock().await;
                        d.local_wake = st == "local";
                        d.local_wake && d.data_identified && d.call.is_none()
                    };
                    if arm {
                        self.send_control(json!({"type": "mic_start"})).await;
                    }
                }
                "listen_end" => {
                    tracing::debug!("edge: listen_end {v}");
                    let ended = v.get("session").and_then(|s| s.as_u64()).map(|s| s as u32);
                    let need_stream = {
                        let mut d = self.dev.lock().await;
                        match d.call.as_mut() {
                            Some(c)
                                if !c.session_closed && (ended.is_none() || c.session == ended) =>
                            {
                                c.session_closed = true;
                                true
                            }
                            _ => false,
                        }
                    };
                    if need_stream {
                        // Предел приватной сессии 0x07 (30 с) кончился во время разговора:
                        // переключаемся на поток 0x01, чтобы разговор продолжался.
                        self.beam_reset().await;
                        self.send_control(json!({"type": "mic_stop"})).await;
                        self.send_control(json!({"type": "mic_start", "lock_mic": true}))
                            .await;
                    }
                }
                "volume_state" => {
                    if let Some(l) = v.get("level").and_then(|l| l.as_u64()) {
                        self.on_volume_state(l.min(127) as u8).await;
                    }
                }
                "log" => tracing::debug!(
                    "echo: {}",
                    v.get("message").and_then(|m| m.as_str()).unwrap_or("")
                ),
                _ => {}
            }
        }
        writer.abort();
        // Старый сокет мог отвалиться уже после переподключения Echo:
        // тогда звонок идёт по новому, класть трубку нельзя.
        let current = {
            let mut d = self.dev.lock().await;
            let cur = d.control_tx.as_ref().is_some_and(|c| c.same_channel(&tx));
            if cur {
                d.control_tx = None;
            }
            cur
        };
        if current {
            self.hangup("control_closed").await;
        }
        failed.map_or(Ok(()), Err)
    }

    async fn on_register(&self, v: &Value) {
        let id = v
            .get("device_id")
            .and_then(|s| s.as_str())
            .unwrap_or("echo")
            .to_string();
        let caps: Vec<&str> = v
            .get("capabilities")
            .and_then(|c| c.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        if !caps.contains(&"oww_local_only") {
            tracing::warn!(
                "{}",
                crate::tr!(
                    "edge: прошивка без oww_local_only — wake word на Echo не заработает",
                    "edge: firmware without oww_local_only — the wake word on the Echo will not work"
                )
            );
        }
        tracing::info!(
            device = %id,
            "{}",
            crate::tr!("edge: Echo зарегистрировалась", "edge: the Echo registered")
        );
        *self.rt.edge_device.lock().unwrap() = Some(id.clone());
        {
            let mut d = self.dev.lock().await;
            d.device_id = id.clone();
            d.audio_mix = caps.contains(&"audio_mix");
            d.volume_low = caps.contains(&"volume_low");
            d.local_wake = false;
        }
        let clips = self.cfg.wake_clips > 0;
        if clips && !caps.contains(&"wake_clip") {
            tracing::warn!(
                "{}",
                crate::tr!(
                    "edge: прошивка без wake_clip — звук срабатываний не записывается",
                    "edge: firmware without wake_clip — wake audio is not recorded"
                )
            );
        }
        if !caps.contains(&"audio_mix") {
            tracing::warn!(
                "{}",
                crate::tr!(
                    "edge: прошивка без audio_mix — радио остановится на время разговора",
                    "edge: firmware without audio_mix — the radio will stop during a conversation"
                )
            );
        }
        self.send_control(json!({
            "type": "ack",
            "device_id": id,
            "features": if clips {
                json!(["listen_session", "output_chain", "wake_in_turn", "wake_clip"])
            } else {
                json!(["listen_session", "output_chain", "wake_in_turn"])
            }
        }))
        .await;
        let mut cfg = serde_json::to_value(&self.cfg.device_config).unwrap_or(json!({}));
        cfg["type"] = json!("config");
        // Громкость после перезагрузки Echo — наша, а не startupVolume из конфига.
        let level = ha_volume_to_device(self.dev.lock().await.volume);
        if level > 0 {
            cfg["startupVolume"] = json!(level);
        }
        cfg["owwOnDevice"] = json!("on");
        cfg["owwModel"] = json!(self.cfg.wake_model);
        cfg["wakeWordEnabled"] = json!(true);
        if let Some(t) = self.cfg.wake_threshold {
            cfg["owwThreshold"] = json!(t);
        }
        self.send_control(cfg).await;
        if level == 0 {
            self.set_level(
                0,
                &crate::tr!("тишина после переподключения", "silence after reconnect"),
            ).await;
        }
        // Прошивка после перезапуска гасит кольцо: «пропущенный» вернуть.
        // Будильник прозвенел бы, пока колонка была выключена: «пропущенный».
        if self.rt.timers.take_missed() && self.rt.cfg.led.enabled && self.rt.cfg.led.missed {
            tracing::info!(
                "{}",
                crate::tr!(
                    "edge: будильник пропущен, пока колонка была выключена",
                    "edge: alarm missed while the speaker was off"
                )
            );
            self.dev.lock().await.missed = true;
        }
        if self.dev.lock().await.missed {
            self.send_control(missed_led()).await;
        }
    }

    async fn on_button(self: Arc<Self>, v: &Value) {
        // Действие по отпусканию (down=false или событие без down), длительность
        // считаем от down=true. Короткое нажатие при музыке — стоп,
        // долгое — разговор поверх музыки.
        let down = v.get("down").and_then(|d| d.as_bool()).unwrap_or(false);
        if down {
            self.dev.lock().await.button_down = Some(Instant::now());
            return;
        }
        let held = self
            .dev
            .lock()
            .await
            .button_down
            .take()
            .map(|t| t.elapsed())
            .unwrap_or_default();
        tracing::info!(
            held_ms = held.as_millis() as u64,
            "{}",
            crate::tr!("edge: кнопка", "edge: button")
        );
        if self.stop_ring().await || self.clear_missed().await {
            return;
        }
        let in_call = self.dev.lock().await.call.is_some();
        if in_call {
            self.hangup("button").await;
            return;
        }
        if held < LONG_PRESS && self.rt.media.now().is_some() {
            let id = self.dev.lock().await.device_id.clone();
            self.rt.stop_playback(&id);
            tracing::info!(
                "{}",
                crate::tr!("edge: кнопка — музыка остановлена", "edge: button — music stopped")
            );
            return;
        }
        if self.rt.mode_on() {
            self.clone().start_call(None, "button").await;
        }
    }

    /// Срабатывание слова. `wake` (оценка от Echo) пишется в wakes.jsonl
    /// вместе с тем, что колонка сделала: см. crate::journal::Wake.
    /// `in_turn` — слово услышано внутри идущего разговора, сессии у него нет:
    /// нового звонка оно не начинает.
    async fn on_wake(
        self: Arc<Self>,
        session: Option<u32>,
        in_turn: bool,
        mut wake: crate::journal::Wake,
    ) {
        // На линии Dots слово кладёт трубку, ночью и при выключенном ассистенте тоже.
        let (dots, repeat) = {
            let mut d = self.dev.lock().await;
            let repeat = d.word_hangup.is_some_and(|t| t.elapsed() < SAME_WORD);
            let dots = matches!(&d.call, Some(c) if c.dots);
            if dots && !repeat {
                d.word_hangup = Some(Instant::now());
            }
            (dots, repeat)
        };
        if dots || repeat {
            if !repeat {
                self.hangup("wake").await;
                wake.action = "hangup".into();
                self.rt.journal.wake(&wake);
            }
            if let Some(s) = session {
                self.send_control(json!({"type": "listen_close", "session": s, "reason": "hangup"}))
                    .await;
                // Открывая сессию, Echo сама зажгла кольцо.
                self.send_control(json!({"type": "led_anim", "anim": {"pattern": "off"}}))
                    .await;
            }
            return;
        }
        if in_turn {
            // Замолчи — движку; трубка уже кладётся или звонка нет — ничего.
            let live = match &self.dev.lock().await.call {
                Some(c) if !*c.stop_tx.borrow() => {
                    let _ = c.cmd_tx.try_send(Command::Interrupt);
                    true
                }
                _ => false,
            };
            if live {
                wake.action = "in_call".into();
                self.rt.journal.wake(&wake);
            }
            return;
        }
        // Звенит будильник или ассистент выключен: слово только гасит/игнорируется.
        let ringing = self.stop_ring().await;
        self.clear_missed().await;
        let mut night_off = self.rt.cfg.night.ignore_wake && self.rt.is_night();
        if night_off && !ringing && self.rt.mode_on() {
            let need = self.rt.cfg.night.wake_insist;
            let now = Instant::now();
            if night_insist(&mut self.dev.lock().await.night_calls, now, need) {
                night_off = false;
                tracing::info!(
                    "{}",
                    crate::tr!(
                        "edge: ночь, но позвали {} раза подряд — отвечаю",
                        "edge: night, but called {} times in a row — answering",
                        need
                    )
                );
            }
        }
        if ringing || !self.rt.mode_on() || night_off {
            let why = if ringing {
                "ring_dismissed"
            } else if night_off {
                "night"
            } else {
                "assistant_off"
            };
            wake.action = why.into();
            self.rt.journal.wake(&wake);
            if let Some(s) = session {
                self.send_control(json!({"type": "listen_close", "session": s, "reason": why}))
                    .await;
            }
            if why != "ring_dismissed" && self.rt.cfg.led.enabled {
                self.send_control(ignored_wake_led(why)).await;
            } else {
                self.send_control(json!({"type": "led_anim", "anim": {"pattern": "off"}}))
                    .await;
            }
            return;
        }
        // Звонок как раз кладётся (кнопка, конец): дождаться и начать новый.
        for _ in 0..40 {
            let stopping = matches!(&self.dev.lock().await.call, Some(c) if *c.stop_tx.borrow());
            if !stopping {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let in_call = self.dev.lock().await.call.is_some();
        wake.action = (if in_call { "in_call" } else { "call" }).into();
        self.rt.journal.wake(&wake);
        if in_call {
            // Wake во время звонка = «замолчи». Сессию сразу закрываем.
            if let Some(s) = session {
                self.send_control(
                    json!({"type": "listen_close", "session": s, "reason": "in_call"}),
                )
                .await;
            }
            if let Some(c) = &self.dev.lock().await.call {
                let _ = c.cmd_tx.try_send(Command::Interrupt);
            }
            return;
        }
        self.start_call(session, "wake").await;
    }

    /// Погасить «пропущенный звонок». true = горел.
    async fn clear_missed(&self) -> bool {
        let was = std::mem::take(&mut self.dev.lock().await.missed);
        if was {
            self.send_control(json!({"type": "led_anim", "anim": {"pattern": "off"}}))
                .await;
        }
        was
    }

    async fn duck(&self, on: bool) {
        if self.dev.lock().await.music_run_active() {
            self.send_control(json!({"type": "duck", "on": on})).await;
        }
    }

    /// Echo сообщила уровень громкости: эхо нашей команды или нажатие кнопки на корпусе.
    async fn on_volume_state(&self, level: u8) {
        let fix = {
            let mut d = self.dev.lock().await;
            let prev = d.device_level.replace(level);
            let now = Instant::now();
            if let Some(i) = d
                .sent_levels
                .iter()
                .position(|(l, t)| *l == level && now.duration_since(*t) < Duration::from_secs(3))
            {
                d.sent_levels.remove(i);
                return;
            }
            let ours = ha_volume_to_device(d.volume);
            if level == ours || d.ring.is_some() {
                // Совпадает с нашей громкостью (переподключение) или звенит будильник.
                return;
            }
            let prev = prev.unwrap_or(ours);
            let verdict = if d.volume_low {
                crate::volume::ButtonVerdict::Accept
            } else {
                d.buttons.on_press(prev, level, now)
            };
            let target = match verdict {
                crate::volume::ButtonVerdict::Accept => level,
                crate::volume::ButtonVerdict::Set(l) => l,
            };
            d.volume = device_volume_to_ha(target);
            tracing::info!(
                from = prev,
                to = level,
                set = target,
                scale = d.volume * 10.0,
                "{}",
                crate::tr!("громкость: кнопка на корпусе", "volume: button on the case")
            );
            save_volume(&self.rt, d.volume);
            (target != level).then_some(target)
        };
        if let Some(l) = fix {
            self.set_level(
                l,
                &crate::tr!("кнопка ниже порога Echo", "button below the Echo floor"),
            ).await;
        }
    }

    /// Послать уровень громкости на Echo и запомнить его: эхо volume_state от этой
    /// команды не принимается за нажатие кнопки.
    async fn set_level(&self, level: u8, reason: &str) {
        {
            let mut d = self.dev.lock().await;
            let now = Instant::now();
            d.sent_levels
                .retain(|(_, t)| now.duration_since(*t) < Duration::from_secs(3));
            d.sent_levels.push((level, now));
        }
        tracing::info!(
            level,
            db = crate::volume::level_to_db(level).unwrap_or(f32::NEG_INFINITY),
            reason,
            "{}",
            crate::tr!("громкость: ставлю", "volume: setting")
        );
        self.send_control(json!({"type": "volume_set", "level": level}))
            .await;
    }

    /// Погасить звонок будильника. true = он звенел.
    async fn stop_ring(&self) -> bool {
        match self.dev.lock().await.ring.take() {
            Some(tx) => {
                let _ = tx.send(true);
                true
            }
            None => false,
        }
    }

    async fn on_event(self: Arc<Self>, ev: DeviceEvent) {
        let my_id = self.dev.lock().await.device_id.clone();
        match ev {
            DeviceEvent::VolumeLimit { min, max } => {
                let v = {
                    let mut d = self.dev.lock().await;
                    let was = d.volume;
                    let v = d
                        .volume
                        .max(min.unwrap_or(0.0))
                        .min(max.unwrap_or(1.0))
                        .clamp(0.0, 1.0);
                    if (v - was).abs() < 0.001 {
                        tracing::info!(
                            now = was,
                            ?min,
                            ?max,
                            "{}",
                            crate::tr!(
                                "громкость: уже в границах, не трогаю",
                                "volume: already within limits, leaving it"
                            )
                        );
                        return;
                    }
                    d.volume = v;
                    tracing::info!(
                        from = was,
                        to = v,
                        "{}",
                        crate::tr!(
                            "громкость: подвожу к границе ночи/утра",
                            "volume: moving to the night/morning limit"
                        )
                    );
                    if d.ring_restore.is_some() {
                        // Звенит будильник: его громкость не трогаем, новая
                        // граница применится, когда он смолкнет.
                        d.ring_restore = Some(v);
                        drop(d);
                        save_volume(&self.rt, v);
                        return;
                    }
                    v
                };
                save_volume(&self.rt, v);
                self.set_level(ha_volume_to_device(v), &crate::tr!("ночь/утро", "night/morning"))
                    .await;
            }
            DeviceEvent::Volume {
                device_id,
                level,
                step,
            } => {
                if !device_id.is_empty() && device_id != my_id {
                    return;
                }
                let v = {
                    let mut d = self.dev.lock().await;
                    d.volume = match level {
                        Some(l) => l.clamp(0.0, 1.0),
                        None => (d.volume + 0.1 * step as f32).clamp(0.0, 1.0),
                    };
                    // Громкость поставили во время звонка будильника: это выбор
                    // человека, после звонка прежнюю не возвращаем.
                    d.ring_restore = None;
                    d.volume
                };
                save_volume(&self.rt, v);
                self.set_level(ha_volume_to_device(v), &crate::tr!("команда", "command"))
                    .await;
            }
            DeviceEvent::Ring {
                device_id,
                kind,
                label,
                volume,
                tone,
            } => {
                if !device_id.is_empty() && device_id != my_id {
                    return;
                }
                let preview = kind == "preview";
                tracing::info!(
                    %label,
                    %tone,
                    preview,
                    "{}",
                    crate::tr!("edge: звенит", "edge: ringing")
                );
                tokio::spawn(self.ring_loop(volume, tone, preview));
            }
            DeviceEvent::Led { device_id, anim } => {
                if !device_id.is_empty() && device_id != my_id {
                    return;
                }
                let busy = {
                    let d = self.dev.lock().await;
                    d.call.is_some() || d.ring.is_some()
                };
                if !busy {
                    self.send_control(json!({"type": "led_anim", "anim": anim}))
                        .await;
                }
            }
            DeviceEvent::Media {
                device_id,
                play,
                run_id,
            } => {
                if !device_id.is_empty() && !my_id.is_empty() && device_id != my_id {
                    return;
                }
                let (had, in_call) = {
                    let mut d = self.dev.lock().await;
                    let had = d.music_run != 0;
                    d.music_run = if play { run_id } else { 0 };
                    (had, d.call.is_some())
                };
                if had {
                    // Старый поток: сбросить буфер Echo (EOS пошлёт его цикл).
                    self.send_control(json!({"type": "music_flush"})).await;
                }
                if play && in_call {
                    // Музыку включили посреди звонка: сразу под голос,
                    // снимет finish_call.
                    self.duck(true).await;
                }
                if play && let Some(rx) = self.rt.media.take_stream(run_id) {
                    tokio::spawn(Arc::clone(&self).music_loop(run_id, rx));
                }
            }
        }
    }

    /// Музыка/радио/шум в Echo кадрами 0x04 в реальном времени.
    async fn music_loop(self: Arc<Self>, run_id: u64, mut rx: mpsc::Receiver<Vec<i16>>) {
        let audio_mix = self.dev.lock().await.audio_mix;
        let (kind, eos) = if audio_mix {
            (pacer::MUSIC_FRAME, pacer::MUSIC_EOS)
        } else {
            (pacer::SPEAKER_FRAME, pacer::SPEAKER_EOS)
        };
        let mut pacer = Pacer::new(250);
        let started = Instant::now();
        let mut sent = 0usize;
        let mut ended = false;
        let mut tick = tokio::time::interval(pacer::PERIOD / 2);
        loop {
            tick.tick().await;
            {
                let d = self.dev.lock().await;
                if d.music_run != run_id {
                    break;
                }
                if !audio_mix && (d.call.is_some() || d.ring.is_some()) {
                    drop(d);
                    // Старая прошивка: одна плоскость, разговор важнее.
                    self.rt.media.stop("");
                    break;
                }
            }
            while !ended && pacer.buffered() < 2 * pacer::PERIOD_SAMPLES * MUSIC_LEAD {
                match rx.try_recv() {
                    Ok(c) => pacer.feed(&c),
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => ended = true,
                }
            }
            if ended && !pacer.is_playing() {
                break;
            }
            let n = pacer::due(started, Instant::now(), sent, MUSIC_LEAD);
            pacer::note_due(n, sent, MUSIC_LEAD, crate::trs!("музыка", "music"));
            for _ in 0..n {
                self.send_data(pacer::frame(kind, &pacer.next_period()))
                    .await;
                sent += 1;
            }
        }
        self.send_data(vec![eos]).await;
        tracing::info!(
            run_id,
            periods = sent,
            "{}",
            crate::tr!("edge: музыка окончена", "edge: music ended")
        );
    }

    /// Сигналы + красный свет до кнопки/слова, максимум 60 с.
    /// preview — прослушать мелодию со страницы: 6 с, без света и «пропущенного».
    async fn ring_loop(self: Arc<Self>, volume: Option<f32>, tone_id: String, preview: bool) {
        let limit = Duration::from_secs(if preview { 6 } else { 60 });
        // Идёт разговор с ассистентом: даём договорить до RING_WAIT_CALL, потом
        // кладём трубку — будильник важнее (как в телефонах). Раньше ждали до
        // 10 мин, и каждое новое «Джарвис» откладывало звонок дальше.
        let wait_call = Instant::now();
        while self.dev.lock().await.call.is_some() {
            if wait_call.elapsed() >= RING_WAIT_CALL {
                self.hangup(&crate::tr!("будильник", "alarm")).await;
                for _ in 0..50 {
                    if self.dev.lock().await.call.is_none() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        // Echo переподключается (перезапуск прошивки, Wi-Fi): звонить в пустоту
        // нельзя, будильник пропал бы молча. Ждём обе плоскости до RING_WAIT_LINK.
        for i in 0..RING_WAIT_LINK.as_secs() {
            if self.dev.lock().await.linked() {
                break;
            }
            if i == 0 {
                tracing::warn!(
                    "{}",
                    crate::tr!(
                        "edge: будильник ждёт подключения Echo",
                        "edge: the alarm is waiting for the Echo to connect"
                    )
                );
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let (tx, mut rx) = watch::channel(false);
        let mine = tx.clone();
        if let Some(old) = self.dev.lock().await.ring.replace(tx) {
            let _ = old.send(true);
        }
        self.duck(true).await;
        // Без громкости будильника из [night] звонок шёл бы на текущей, а она
        // бывает почти тишиной («громкость 1» на ночь = −48 дБ): будильник не
        // слышен. Ниже RING_FLOOR не звеним; прослушивание со страницы — как есть.
        let cur = self.dev.lock().await.volume;
        let volume = volume.or((!preview && cur < RING_FLOOR).then_some(RING_FLOOR));
        if let Some(v) = volume {
            {
                let mut d = self.dev.lock().await;
                if d.ring_restore.is_none() {
                    d.ring_restore = Some(d.volume);
                }
            }
            self.set_level(ha_volume_to_device(v), &crate::tr!("будильник", "alarm"))
                .await;
        }
        let mut dismissed = false;
        if !preview {
            self.send_control(json!({"type": "led_anim", "anim": {
                "pattern": "pulse", "colors": [[255, 40, 0]], "ttlSec": 70}}))
                .await;
        }
        let tone = crate::notice::alarm_tone(&tone_id);
        let mut pacer = Pacer::new(self.cfg.jitter_ms);
        let started = Instant::now();
        let mut last_feed: Option<Instant> = None;
        let mut sent = 0usize;
        let mut tick = tokio::time::interval(pacer::PERIOD / 2);
        loop {
            tokio::select! {
                _ = rx.changed() => { dismissed = true; break }
                _ = tick.tick() => {
                    if started.elapsed() > limit { break; }
                    if !pacer.is_playing() && last_feed.is_none_or(|t| t.elapsed() > Duration::from_millis(1200)) {
                        pacer.feed(&tone);
                        last_feed = Some(Instant::now());
                    }
                    let n = pacer::due(started, Instant::now(), sent, self.cfg.lead_periods);
                    pacer::note_due(n, sent, self.cfg.lead_periods, crate::trs!("звонок", "ring"));
                    for _ in 0..n {
                        self.send_data(pacer::speaker_frame(&pacer.next_period())).await;
                        sent += 1;
                    }
                }
            }
        }
        {
            let mut d = self.dev.lock().await;
            // Кнопка/слово забирают ring (None); чужой Some — нас сменили.
            if d.ring.as_ref().is_some_and(|r| !r.same_channel(&mine)) {
                // Нас сменил новый звонок: звук, свет, громкость и ducking теперь
                // его, их не трогать (иначе его не погасить и свет гаснет).
                drop(d);
                tracing::info!(
                    "{}",
                    crate::tr!("edge: звонок сменён новым", "edge: ring replaced by a new one")
                );
                return;
            }
            d.ring = None;
        }
        self.send_data(vec![pacer::SPEAKER_EOS]).await;
        let restore = self.dev.lock().await.ring_restore.take();
        if let Some(v) = restore {
            self.set_level(
                ha_volume_to_device(v),
                &crate::tr!("после будильника", "after the alarm"),
            )
                .await;
        }
        self.duck(false).await;
        if preview {
            return;
        }
        if !dismissed && self.rt.cfg.led.enabled && self.rt.cfg.led.missed {
            // Никто не погасил: «пропущенный» горит до кнопки или слова.
            self.dev.lock().await.missed = true;
            self.send_control(missed_led()).await;
        } else {
            self.send_control(json!({"type": "led_anim", "anim": {"pattern": "off"}}))
                .await;
        }
    }

    async fn start_call(self: Arc<Self>, session: Option<u32>, trigger: &str) {
        let device_id = self.dev.lock().await.device_id.clone();
        let (io, ch) = engine::channels();
        let engine::CallChannels {
            mic_tx,
            mut spk_rx,
            mut evt_rx,
            cmd_tx,
            stop_tx,
            ..
        } = ch;
        // До d.call: кнопка сразу после начала звонка иначе теряется.
        let mut stop_rx = stop_tx.subscribe();
        let last_voice = Arc::new(std::sync::Mutex::new(Instant::now()));
        let speaker_cmd = cmd_tx.clone();
        let echo = {
            let d = self.dev.lock().await;
            Arc::new(std::sync::Mutex::new(
                d.echo_coupling
                    .map(EchoMeter::with_coupling)
                    .unwrap_or_default(),
            ))
        };
        let echo_loop = Arc::clone(&echo);
        {
            let mut d = self.dev.lock().await;
            d.call = Some(ActiveCall {
                session,
                session_closed: session.is_none(),
                mic_tx,
                cmd_tx,
                stop_tx: stop_tx.clone(),
                last_voice: Arc::clone(&last_voice),
                echo,
                beam_locked: false,
                trim: session.map(|_| WakeTrim::new()),
                dots: false,
            });
        }
        self.duck(true).await;
        // При oww_wake с session подтверждаем сессию уже после создания d.call,
        // чтобы ранние кадры 0x07 не пропали в гонке; EchoMuse шлёт чистый поток
        // 0x07 без VAD-порога, поэтому mic_stop не шлём. Поток 0x01 с
        // lock_mic=true нужен только для кнопки (session=None) или после listen_end.
        if let Some(s) = session {
            self.send_control(json!({"type": "listen_ack", "session": s}))
                .await;
        } else {
            self.send_control(json!({"type": "mic_stop"})).await;
            self.send_control(json!({"type": "mic_start", "lock_mic": true}))
                .await;
        }
        self.send_control(Ring::START.anim()).await;
        let mut params = CallParams::new(Arc::clone(&self.rt), &device_id);
        params.trigger = trigger.to_string();
        params.wake_model = Some(self.cfg.wake_model.clone());
        tracing::info!(
            trigger,
            ?session,
            "{}",
            crate::tr!("edge: звонок начат", "edge: call started")
        );
        let task = engine::spawn(params, io);

        let edge = Arc::clone(&self);
        tokio::spawn(async move {
            let cfg = &edge.cfg;
            let mut pacer = Pacer::new(cfg.jitter_ms);
            // Голос ассистента к одному уровню: первый ответ движка меряется,
            // поправка запоминается по движку и дальше постоянная.
            let voice_key = format!("voice:{}", edge.rt.cfg.engine.as_str());
            let mut voice_lev = crate::loudness::Leveler::new(
                crate::loudness::VOICE,
                crate::loudness::start(&edge.rt.state, &voice_key),
            );
            let started = Instant::now();
            let mut sent = 0usize;
            let mut tick = tokio::time::interval(pacer::PERIOD / 2);
            let mut led_refresh = tokio::time::interval(Duration::from_secs(20));
            let echo_lead = pacer::PERIOD * cfg.lead_periods as u32;
            // Когда закрывать звонок: окно продолжения, простой, конец от движка.
            let mut window = CallWindow::new(
                started,
                Duration::from_secs(cfg.max_call_s as u64),
                Duration::from_secs(cfg.idle_s as u64),
                echo_lead,
            );
            // Сообщили движку, что динамик занят (Command::Speaker), и какой
            // уровень эха; когда последний раз звучал громкий кадр.
            let mut speaker_busy = false;
            let mut echo_sent = (0.0f32, Instant::now());
            let mut last_audible: Option<Instant> = None;
            // Движок проверяет, не человек ли заговорил: ответ тише.
            let mut ducked = false;
            // Что показывает кольцо, и когда последний раз звучал голос (свой
            // сигнал соединения голосом не считается).
            let mut ring = Ring::START;
            let mut last_speech: Option<Instant> = None;
            let mut tone_until = started;
            let mut dots = false;
            let reason: String = loop {
                tokio::select! {
                    _ = stop_rx.changed() => break "stopped".into(),
                    Some(mut pcm) = spk_rx.recv() => {
                        voice_lev.process(&mut pcm);
                        pacer.feed(&pcm);
                        window.on_audio();
                    }
                    Some(ev) = evt_rx.recv() => match ev {
                        ServerMsg::Interrupt => {
                            // Перебили: выбросить и свой буфер, и то, что уже ушло
                            // в Echo, иначе оно доигрывает поверх нового вопроса.
                            pacer.clear();
                            last_speech = None;
                            edge.send_control(json!({"type": "speaker_flush"})).await;
                        }
                        ServerMsg::SpeakerDuck { on } => ducked = on,
                        ServerMsg::End { reason: r } => window.on_end(r, Instant::now()),
                        ServerMsg::Error { message } => tracing::warn!(
                            "{}",
                            crate::tr!("edge: движок: {message}", "edge: engine: {message}")
                        ),
                        ServerMsg::State { state } => {
                            tracing::debug!(
                                %state,
                                "{}",
                                crate::tr!("edge: состояние", "edge: state")
                            );
                            if state != "listening" { *last_voice.lock().unwrap() = Instant::now(); }
                            window.on_state(&state);
                        }
                        ServerMsg::Ready { engine } => {
                            tracing::info!(
                                %engine,
                                "{}",
                                crate::tr!("edge: движок готов", "edge: engine ready")
                            );
                            if engine == EngineKind::ChatgptDot.as_str() {
                                let max = Duration::from_secs(cfg.max_dot_call_s as u64);
                                window.restart_limit(Instant::now(), max);
                                dots = true;
                                if let Some(c) = &mut edge.dev.lock().await.call {
                                    c.dots = true;
                                }
                                let tone = ring::dots_tone(true);
                                tone_until = Instant::now()
                                    + Duration::from_millis(tone.len() as u64 / 48)
                                    + echo_lead
                                    + pacer::PERIOD * 2;
                                pacer.feed(&tone);
                            }
                        }
                        ServerMsg::FollowUp { seconds, question: q } => {
                            window.on_follow_up(Duration::from_secs(seconds as u64), Duration::from_secs(q as u64));
                        }
                        ServerMsg::Turn { question: q } => window.on_turn(q),
                    },
                    _ = tick.tick() => {
                        let n = pacer::due(started, Instant::now(), sent, cfg.lead_periods);
                        pacer::note_due(n, sent, cfg.lead_periods, crate::trs!("голос", "voice"));
                        for _ in 0..n {
                            let mut period = pacer.next_period();
                            if ducked {
                                for s in period.iter_mut() {
                                    *s = (*s as f32 * DUCK_GAIN) as i16;
                                }
                            }
                            let rms = crate::dsp::rms(&period);
                            echo_loop.lock().unwrap().on_speaker(rms);
                            if rms > echo::AUDIBLE_RMS {
                                last_audible = Some(Instant::now());
                                if Instant::now() >= tone_until {
                                    last_speech = last_audible;
                                }
                            }
                            edge.send_data(pacer::speaker_frame(&period)).await;
                            sent += 1;
                        }
                        let playing = pacer.is_playing();
                        // Микрофон слышит колонку, пока звук слышен (не тишина в хвосте
                        // ответа), плюс запас Echo и хвост эха в комнате.
                        let busy = last_audible
                            .is_some_and(|t| Instant::now() < t + echo_lead + ECHO_TAIL);
                        let echo_rms = echo_loop.lock().unwrap().expected();
                        let changed = (echo_rms - echo_sent.0).abs() > echo_sent.0 * 0.2 + 0.0005;
                        if busy != speaker_busy
                            || (busy && changed && echo_sent.1.elapsed() > Duration::from_millis(100))
                        {
                            speaker_busy = busy;
                            echo_sent = (echo_rms, Instant::now());
                            let _ = speaker_cmd.try_send(Command::Speaker { playing: busy, echo_rms });
                        }
                        let now = Instant::now();
                        let step = window.tick(now, playing, *last_voice.lock().unwrap());
                        let speaking = last_speech
                            .is_some_and(|t| now < t + echo_lead + ring::SPEECH_HOLD);
                        let want = Ring::new(speaking, window.thinking(), window.dimmed(), dots);
                        if want != ring {
                            ring = want;
                            edge.send_control(ring.anim()).await;
                        }
                        if let Some(r) = step.close {
                            if r == "follow_up_end" {
                                let after = window.speech_end().map(|e| now.saturating_duration_since(e).as_secs_f32());
                                tracing::info!(
                                    window_s = window.window().as_secs_f32(),
                                    question = window.question(),
                                    after_speech_s = ?after,
                                    "{}",
                                    crate::tr!(
                                        "edge: окно продолжения закрыто",
                                        "edge: follow-up window closed"
                                    )
                                );
                            }
                            break r;
                        }
                    }
                    _ = led_refresh.tick() => {
                        edge.send_control(ring.anim()).await;
                    }
                }
            };
            // Свет гаснет сразу, движок может останавливаться ещё до 3 с.
            edge.send_control(json!({"type": "led_anim", "anim": {"pattern": "off"}}))
                .await;
            if dots {
                for f in ring::dots_tone_frames(false) {
                    edge.send_data(pacer::speaker_frame(&f)).await;
                }
            }
            edge.send_data(vec![pacer::SPEAKER_EOS]).await;
            if let Some(g) = voice_lev.take_fixed() {
                crate::loudness::remember(&edge.rt.state, &voice_key, g);
                tracing::info!(
                    input_db = voice_lev.input_db(),
                    gain_db = g,
                    "{}",
                    crate::tr!("edge: уровень голоса замерен", "edge: voice level measured")
                );
            }
            let _ = stop_tx.send(true);
            let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
            let coupling = echo_loop.lock().unwrap().coupling;
            tracing::info!(
                coupling,
                "{}",
                crate::tr!("edge: связь динамик→микрофон", "edge: speaker→microphone coupling")
            );
            edge.dev.lock().await.echo_coupling = Some(coupling);
            edge.finish_call(&reason).await;
        });
    }

    /// Перед mic_start посреди звонка: Echo вернётся на центральный микрофон,
    /// луч надо будет поставить снова.
    async fn beam_reset(&self) {
        if let Some(c) = self.dev.lock().await.call.as_mut() {
            c.beam_locked = false;
        }
    }

    /// Клип от прошивки dot2: звук вокруг срабатывания (строка clip после
    /// записанного срабатывания) или почти-срабатывания (near).
    fn on_wake_clip(&self, b: &[u8]) {
        let keep = self.cfg.wake_clips;
        let Some((clip, pcm)) = parse_wake_clip(b).filter(|_| keep > 0) else {
            return;
        };
        let at = jiff::Timestamp::now().as_millisecond() - clip.age_ms.max(0);
        tracing::debug!(
            kind = clip.kind,
            score = clip.score,
            ms = pcm.len() as u64 * 500 / clip.rate as u64,
            "edge: wake clip"
        );
        let wav = crate::dsp::wav_encode(&crate::proto::pcm_from_le(pcm), clip.rate);
        let w = crate::journal::Wake {
            at,
            score: clip.score,
            threshold: clip.threshold,
            barge: clip.barge,
            action: if clip.kind == "near" { "near" } else { "clip" }.into(),
            model: self.cfg.wake_model.clone(),
            offset_ms: clip.offset_ms,
            ..Default::default()
        };
        self.rt.journal.wake_clip(w, wav, keep);
    }

    async fn send_data(&self, frame: Vec<u8>) {
        let tx = self.dev.lock().await.data_tx.clone();
        if let Some(tx) = tx {
            let _ = tx.send(frame).await;
        }
    }

    /// Положить трубку снаружи (кнопка, обрыв). Завершение доделает задача звонка.
    async fn hangup(&self, why: &str) {
        if let Some(c) = &self.dev.lock().await.call {
            tracing::info!(why, "{}", crate::tr!("edge: кладу трубку", "edge: hanging up"));
            let _ = c.stop_tx.send(true);
        }
    }

    async fn finish_call(&self, reason: &str) {
        let call = self.dev.lock().await.call.take();
        let (close_session, used_lock_mic) = match call {
            Some(c) => (c.session.filter(|_| !c.session_closed), c.session_closed),
            None => (None, true),
        };
        if let Some(s) = close_session {
            self.send_control(json!({"type": "listen_close", "session": s, "reason": "call_end"}))
                .await;
        }
        // Луч обратно на центральный микрофон: v2.20.0 снимает его сам с концом
        // сессии, а поток lock_mic и v2.19.0 — только по команде.
        self.send_control(json!({"type": "beam_unlock"})).await;
        if used_lock_mic {
            self.send_control(json!({"type": "mic_stop"})).await;
        }
        if self.dev.lock().await.local_wake {
            // Убедиться, что локальный поток микрофона для openWakeWord активен.
            self.send_control(json!({"type": "mic_start"})).await;
        }
        self.send_control(json!({"type": "led_anim", "anim": {"pattern": "off"}}))
            .await;
        self.duck(false).await;
        tracing::info!(reason, "{}", crate::tr!("edge: звонок окончен", "edge: call ended"));
    }

    async fn data(
        self: Arc<Self>,
        ws: tokio_tungstenite::WebSocketStream<TcpStream>,
    ) -> Result<()> {
        let (mut sink, mut src) = ws.split();
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(256);
        self.dev.lock().await.data_tx = Some(tx.clone());
        let writer = tokio::spawn(async move {
            // В режиме owwOnDevice Echo молчит на /data в покое: шлём WS Ping,
            // чтобы её Pong сбрасывал READ_IDLE и при этом ловил мёртвый сокет.
            let mut ping =
                tokio::time::interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY);
            loop {
                tokio::select! {
                    f = rx.recv() => match f {
                        Some(f) => {
                            let send = tokio::time::timeout(WRITE_WAIT, sink.send(Message::binary(f)));
                            if !matches!(send.await, Ok(Ok(()))) { break; }
                        }
                        None => break,
                    },
                    _ = ping.tick() => {
                        let send = tokio::time::timeout(WRITE_WAIT, sink.send(Message::Ping(Default::default())));
                        if !matches!(send.await, Ok(Ok(()))) { break; }
                    }
                }
            }
        });
        let mut failed = None;
        loop {
            let msg = match read_idle(&mut src).await {
                Ok(Some(m)) => m,
                Ok(None) => break,
                Err(e) => {
                    // Обрыв без закрытия: сначала прибраться, потом вернуть ошибку.
                    failed = Some(e);
                    break;
                }
            };
            let b = match msg {
                Message::Binary(b) => b,
                Message::Text(t) => {
                    if serde_json::from_str::<Value>(t.as_str())
                        .ok()
                        .and_then(|v| v.get("type").and_then(|x| x.as_str()).map(str::to_string))
                        .as_deref()
                        == Some("identify")
                    {
                        let arm = {
                            let mut d = self.dev.lock().await;
                            d.data_identified = true;
                            d.local_wake && d.call.is_none()
                        };
                        if arm {
                            self.send_control(json!({"type": "mic_start"})).await;
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            if b.is_empty() {
                continue;
            }
            if b[0] == WAKE_CLIP {
                self.on_wake_clip(&b);
                continue;
            }
            let session_audio = b[0] == 0x07;
            let pcm = match b[0] {
                0x01 if b.len() == MIC_HEADER + 1 && matches!(b[MIC_HEADER], 0x04 | 0x05) => {
                    // EchoMuse завершил одноразовый ход lock_mic (тишина VAD / 5 с без речи).
                    // Пока звонок активен (кнопка или продолжение после 30 с сессии 0x07),
                    // перезапускаем поток, чтобы микрофон не оглох на следующем вопросе.
                    let rearm = {
                        let d = self.dev.lock().await;
                        matches!(&d.call, Some(c) if c.session_closed && !*c.stop_tx.borrow())
                    };
                    if rearm {
                        tracing::debug!(
                            sentinel = b[MIC_HEADER],
                            "{}",
                            crate::tr!(
                                "edge: конец хода на Echo — перезапускаю микрофон",
                                "edge: end of turn on the Echo — restarting the microphone"
                            )
                        );
                        self.beam_reset().await;
                        self.send_control(json!({"type": "mic_stop"})).await;
                        self.send_control(json!({"type": "mic_start", "lock_mic": true}))
                            .await;
                    }
                    continue;
                }
                0x01 if b.len() > MIC_HEADER + 1 => {
                    // Пришёл непрерывный поток: сессия больше не нужна.
                    let close = {
                        let mut d = self.dev.lock().await;
                        match d.call.as_mut() {
                            Some(c) if !c.session_closed => {
                                c.session_closed = true;
                                c.session
                            }
                            _ => None,
                        }
                    };
                    if let Some(s) = close {
                        self.send_control(
                            json!({"type": "listen_close", "session": s, "reason": "stream"}),
                        )
                        .await;
                    }
                    crate::proto::pcm_from_le(&b[MIC_HEADER..])
                }
                0x07 if b.len() > SESSION_HEADER => {
                    let s = u32::from_be_bytes([b[1], b[2], b[3], b[4]]);
                    let d = self.dev.lock().await;
                    match d.call.as_ref() {
                        Some(c) if c.session == Some(s) && !c.session_closed => {}
                        _ => continue,
                    }
                    drop(d);
                    crate::proto::pcm_from_le(&b[SESSION_HEADER..])
                }
                _ => continue,
            };
            let mut d = self.dev.lock().await;
            let Some(c) = d.call.as_mut() else { continue };
            // Порог 0.006 (~196 в s16): пол тишины AEC на Echo ~0.001, обычная речь ~0.007..0.025.
            let l = level(&pcm);
            if l >= 0.006 {
                *c.last_voice.lock().unwrap() = Instant::now();
            }
            let lock_beam = {
                let mut echo = c.echo.lock().unwrap();
                echo.on_mic(l);
                !c.beam_locked && beam_lock_due(l, echo.expected())
            };
            if lock_beam {
                c.beam_locked = true;
            }
            let mut cut_ms = None;
            let out = match c.trim.as_mut() {
                Some(t) if session_audio => match t.push(&pcm) {
                    None => None,
                    Some((rest, cut)) => {
                        cut_ms = Some(cut / 16);
                        c.trim = None;
                        Some(rest)
                    }
                },
                Some(_) => {
                    // Сессия сменилась потоком 0x01: отдать накопленное как есть.
                    let mut head = c.trim.take().map(WakeTrim::flush).unwrap_or_default();
                    head.extend_from_slice(&pcm);
                    Some(head)
                }
                None => Some(pcm),
            };
            if let Some(p) = out.filter(|p| !p.is_empty()) {
                let _ = c.mic_tx.try_send(p);
            }
            drop(d);
            if let Some(ms) = cut_ms {
                tracing::info!(
                    cut_ms = ms,
                    "{}",
                    crate::tr!(
                        "edge: начало команды (хвост слова)",
                        "edge: command start (wake word tail)"
                    )
                );
            }
            if lock_beam {
                tracing::info!(rms = l, "edge: beam_lock");
                self.send_control(json!({"type": "beam_lock"})).await;
            }
        }
        writer.abort();
        let mut d = self.dev.lock().await;
        if d.data_tx.as_ref().is_some_and(|c| c.same_channel(&tx)) {
            d.data_tx = None;
            d.data_identified = false;
        }
        failed.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn night_insist_counts_calls_in_window() {
        let t0 = Instant::now();
        let mut c = Vec::new();
        assert!(!night_insist(&mut c, t0, 3));
        assert!(!night_insist(&mut c, t0 + Duration::from_secs(3), 3));
        assert!(night_insist(&mut c, t0 + Duration::from_secs(6), 3));
        // После ответа счёт заново.
        assert!(!night_insist(&mut c, t0 + Duration::from_secs(7), 3));
        // Старые зовы за окном не считаются.
        let mut c = Vec::new();
        assert!(!night_insist(&mut c, t0, 2));
        assert!(!night_insist(&mut c, t0 + Duration::from_secs(31), 2));
        assert!(night_insist(&mut c, t0 + Duration::from_secs(40), 2));
        // 0 = никогда.
        let mut c = Vec::new();
        for i in 0..10 {
            assert!(!night_insist(&mut c, t0 + Duration::from_secs(i), 0));
        }
    }

    fn tone(ms: usize, amp: i16) -> Vec<i16> {
        (0..ms * 16)
            .map(|i| if i % 2 == 0 { amp } else { -amp })
            .collect()
    }

    #[test]
    fn wake_tail_cut_at_pause() {
        // 200 мс хвоста слова, 150 мс паузы, потом команда.
        let mut a = tone(200, 1000);
        a.extend(tone(150, 10));
        a.extend(tone(300, 1000));
        assert_eq!(find_wake_cut(&a), Some(200 * 16));
    }

    #[test]
    fn run_on_command_is_not_cut() {
        assert_eq!(find_wake_cut(&tone(600, 1000)), Some(0));
    }

    #[test]
    fn silence_first_is_not_cut() {
        let mut a = tone(300, 10);
        a.extend(tone(300, 1000));
        assert_eq!(find_wake_cut(&a), Some(0));
    }

    #[test]
    fn short_buffer_waits() {
        assert_eq!(find_wake_cut(&tone(100, 1000)), None);
    }

    #[test]
    fn trim_returns_rest_after_cut() {
        let mut t = WakeTrim::new();
        assert!(t.push(&tone(200, 1000)).is_none());
        let mut tail = tone(150, 10);
        tail.extend(tone(200, 1000));
        let (rest, cut) = t.push(&tail).expect("решено");
        assert_eq!(cut, 200 * 16);
        assert_eq!(rest.len(), 350 * 16);
    }

    #[test]
    fn beam_lock_needs_speech_above_echo() {
        assert!(beam_lock_due(0.01, 0.0));
        assert!(!beam_lock_due(0.003, 0.0));
        assert!(!beam_lock_due(0.01, 0.005));
    }

    #[test]
    fn volume_scale_goes_below_button_floor() {
        assert_eq!(ha_volume_to_device(0.0), 0);
        assert_eq!(ha_volume_to_device(1.0), 127);
        assert!(ha_volume_to_device(0.1) < crate::volume::BUTTON_FLOOR);
        let back = device_volume_to_ha(ha_volume_to_device(0.5));
        assert!((back - 0.5).abs() < 0.03, "{back}");
    }

    #[test]
    fn wake_clip_frame_is_parsed() {
        let hdr = br#"{"kind":"near","score":0.42,"threshold":0.9,"rate":16000,"offsetMs":2000,"ageMs":900,"capturedMono":5}"#;
        let mut b = vec![WAKE_CLIP];
        b.extend_from_slice(&(hdr.len() as u32).to_be_bytes());
        b.extend_from_slice(hdr);
        b.extend_from_slice(&[1, 0, 2, 0]);
        let (clip, pcm) = parse_wake_clip(&b).unwrap();
        assert_eq!(clip.kind, "near");
        assert_eq!((clip.offset_ms, clip.age_ms, clip.rate), (2000, 900, 16000));
        assert_eq!(pcm, [1, 0, 2, 0]);
        // Длина заголовка больше кадра, нечётный звук, пустой звук — мимо.
        assert!(parse_wake_clip(&b[..20]).is_none());
        assert!(parse_wake_clip(&b[..b.len() - 1]).is_none());
        assert!(parse_wake_clip(&b[..b.len() - 4]).is_none());
        assert!(parse_wake_clip(&[WAKE_CLIP, 0xff, 0xff, 0xff, 0xff]).is_none());
    }
}
