//! Функции колонки на заглушках: шумы кадрами 0x04, приглушение, громкость
//! будильника, ночной режим, сценарии, кольцо, интенты.

use dotvoice::config::{Config, EdgeSection};
use dotvoice::intents::{self, Intent};
use dotvoice::media::SoundKind;
use dotvoice::runtime::{DeviceEvent, Runtime};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn cfg(name: &str, extra: &str) -> Arc<Runtime> {
    let d = std::env::temp_dir().join(format!("dotvoice-f-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let d = d.display();
    Runtime::in_memory(
        Config::parse(&format!(
            "engine = \"mock\"\n[assistant]\nstate_dir = \"{d}\"\ntimezone = \"America/Los_Angeles\"\n[control]\nmode_file = \"{d}/mode\"\n{extra}"
        ))
        .unwrap(),
    )
}

async fn recv(ws: &mut Ws, pred: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(Ok(Message::Text(t))) = ws.next().await {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if pred(&v) {
                    return v;
                }
            }
        }
    })
    .await
    .expect("не дождался сообщения")
}

/// Первый байт бинарного кадра на /data.
async fn recv_frame(ws: &mut Ws, kind: u8) -> usize {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(Ok(Message::Binary(b))) = ws.next().await
                && b.first() == Some(&kind)
            {
                return b.len();
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("нет кадра {kind:#x}"))
}

async fn edge(rt: &Arc<Runtime>, caps: &[&str]) -> (Ws, Ws) {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let section = EdgeSection {
        listen: format!("127.0.0.1:{port}"),
        ..Default::default()
    };
    tokio::spawn(dotvoice::edge::serve(Arc::new(section), Arc::clone(rt)));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (mut ctl, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/control"))
        .await
        .unwrap();
    ctl.send(Message::text(
        json!({"type": "register", "device_id": "echo5", "capabilities": caps}).to_string(),
    ))
    .await
    .unwrap();
    recv(&mut ctl, |v| v["type"] == "config").await;
    let (data, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/data"))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    (ctl, data)
}

#[tokio::test(flavor = "multi_thread")]
async fn edge_sleep_sound_duck_and_alarm_volume() {
    let rt = cfg("media", "");
    let (mut ctl, mut data) = edge(&rt, &["oww_local_only", "audio_mix"]).await;

    // Шум дождя идёт музыкальными кадрами 0x04 (1 + 2048*2 байт).
    rt.media
        .play_sound(SoundKind::Rain, Some(5), "", false)
        .unwrap();
    assert_eq!(recv_frame(&mut data, 0x04).await, 1 + 2048 * 2);
    assert_eq!(rt.media.now().unwrap().kind, "sound");

    // Будильник с громкостью: приглушить музыку, поставить 70%, звенеть.
    rt.events
        .send(DeviceEvent::Ring {
            device_id: String::new(),
            kind: "alarm".into(),
            label: String::new(),
            volume: Some(0.7),
            tone: String::new(),
        })
        .unwrap();
    let d = recv(&mut ctl, |v| v["type"] == "duck").await;
    assert_eq!(d["on"], true);
    let l = recv(&mut ctl, |v| v["type"] == "volume_set").await["level"]
        .as_u64()
        .unwrap();
    assert_eq!(l, dotvoice::edge::ha_volume_to_device(0.7) as u64);
    recv_frame(&mut data, 0x02).await;

    // Кнопка гасит будильник: громкость назад, приглушение снято.
    ctl.send(Message::text(
        json!({"type": "button", "action": "press"}).to_string(),
    ))
    .await
    .unwrap();
    recv(&mut ctl, |v| v["type"] == "volume_set").await;
    let d = recv(&mut ctl, |v| v["type"] == "duck").await;
    assert_eq!(d["on"], false);

    // Короткое нажатие кнопки при музыке: стоп (сброс буфера и EOS музыки)
    // и снятый таймер сна.
    rt.media.set_sleep(30, "", None);
    for down in [true, false] {
        ctl.send(Message::text(
            json!({"type": "button", "down": down}).to_string(),
        ))
        .await
        .unwrap();
    }
    recv_frame(&mut data, 0x05).await;
    assert!(rt.media.now().is_none());
    assert!(rt.media.sleep_until().is_none());

    // Кольцо: событие Led уходит как led_anim, пока нет звонка.
    rt.led("", json!({"pattern": "pulse", "colors": [[0, 0, 255]]}));
    recv(&mut ctl, |v| {
        v["type"] == "led_anim" && v["anim"]["colors"][0][2] == 255
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn edge_without_audio_mix_uses_voice_plane() {
    let rt = cfg("media2", "");
    let (_ctl, mut data) = edge(&rt, &["oww_local_only"]).await;
    rt.media
        .play_sound(SoundKind::White, Some(1), "", true)
        .unwrap();
    recv_frame(&mut data, 0x02).await;
    rt.media.stop("");
    recv_frame(&mut data, 0x03).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn night_ignores_wake_and_quiets() {
    // Ночь почти круглые сутки (кроме 11:59).
    let rt = cfg(
        "night",
        "[night]\nenabled = true\nstart = \"12:00\"\nend = \"11:59\"\nignore_wake = true\n",
    );
    let (mut ctl, _data) = edge(&rt, &["oww_local_only"]).await;
    if !rt.is_night() {
        return; // попали в ту самую минуту
    }
    ctl.send(Message::text(
        json!({"type": "oww_wake", "session": 9}).to_string(),
    ))
    .await
    .unwrap();
    let c = recv(&mut ctl, |v| v["type"] == "listen_close").await;
    assert_eq!(c["reason"], "night");
    // Ночью продолжение разговора по умолчанию выключено.
    assert_eq!(rt.follow_up_s(dotvoice::config::EngineKind::Mock), 0);
}

#[test]
fn night_windows() {
    let rt = cfg(
        "night2",
        "[night]\nenabled = true\nstart = \"23:00\"\nend = \"07:00\"\n",
    );
    let at = |h: i8, m: i8| {
        jiff::civil::date(2026, 12, 2)
            .at(h, m, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::get("America/Los_Angeles").unwrap())
            .unwrap()
            .timestamp()
    };
    assert!(rt.night_at(at(23, 30)));
    assert!(rt.night_at(at(3, 0)));
    assert!(!rt.night_at(at(7, 0)));
    assert!(!rt.night_at(at(12, 0)));
    let day = cfg(
        "night3",
        "[night]\nenabled = true\nstart = \"13:00\"\nend = \"15:00\"\n",
    );
    assert!(day.night_at(at(14, 0)));
    assert!(!day.night_at(at(16, 0)));
    let off = cfg("night4", "[night]\nstart = \"00:00\"\nend = \"23:59\"\n");
    assert!(!off.night_at(at(12, 0)));
}

#[test]
fn scenes_match_phrases() {
    let rt = cfg(
        "scene",
        "[[scenes]]\nname = \"morning\"\nphrases = [\"доброе утро\", \"good morning\"]\nvolume = 5\n",
    );
    assert_eq!(rt.scene_for("Доброе утро!").as_deref(), Some("morning"));
    assert_eq!(
        rt.scene_for("алекса, доброе утро").as_deref(),
        Some("morning")
    );
    assert_eq!(rt.scene_for("Good morning").as_deref(), Some("morning"));
    assert!(rt.scene_for("утро").is_none());
    assert!(
        rt.scene_for("расскажи что было доброе утро в фильме про войну")
            .is_none()
    );
}

#[test]
fn feature_intents() {
    let p = |s: &str| intents::parse(s);
    assert!(matches!(
        p("включи радио джаз"),
        Some(Intent::PlayRadio { .. })
    ));
    assert!(matches!(
        p("включи радио джаз на 30 минут"),
        Some(Intent::PlayRadio {
            minutes: Some(30),
            ..
        })
    ));
    assert!(matches!(
        p("включи радио рекорд транс"),
        Some(Intent::PlayRadio { ref query, .. }) if query == "рекорд транс"
    ));
    assert!(matches!(
        p("включи какое-нибудь техно"),
        Some(Intent::PlayRadio { ref query, .. }) if query == "какое нибудь техно"
    ));
    assert!(matches!(
        p("поставь какой-нибудь джаз на час"),
        Some(Intent::PlayRadio { minutes: Some(60), ref query }) if query == "какой нибудь джаз"
    ));
    assert!(!matches!(
        p("включи какую-нибудь песню"),
        Some(Intent::PlayRadio { .. })
    ));
    assert!(matches!(
        p("включи шум дождя на час"),
        Some(Intent::PlaySound {
            kind: SoundKind::Rain,
            minutes: Some(60)
        })
    ));
    assert!(matches!(
        p("включи белый шум"),
        Some(Intent::PlaySound {
            kind: SoundKind::White,
            ..
        })
    ));
    assert!(matches!(
        p("play rain sounds"),
        Some(Intent::PlaySound { .. })
    ));
    assert!(matches!(
        p("включи подкаст радио-т"),
        Some(Intent::PlayPodcast(_))
    ));
    assert!(matches!(p("где мой телефон"), Some(Intent::FindPhone)));
    assert!(matches!(p("найди телефон"), Some(Intent::FindPhone)));
    assert!(matches!(p("where is my phone"), Some(Intent::FindPhone)));
    assert!(matches!(p("какая погода"), Some(Intent::Weather)));
    // «Будет ли дождь» — вопрос о погоде, а не звук.
    assert!(!matches!(
        p("будет ли дождь"),
        Some(Intent::PlaySound { .. })
    ));
    assert!(!matches!(
        p("какая погода на завтра"),
        Some(Intent::Weather)
    ));
}

#[test]
fn example_features_uncommented_parse() {
    // Все закомментированные примеры функций в шаблоне конфига валидны.
    let text = include_str!("../../deploy/dotvoice.example.toml");
    let i = text.find("------ media").unwrap();
    let (head, tail) = text.split_at(i);
    let tail: Vec<String> = tail
        .lines()
        .map(|l| match l.strip_prefix("# ") {
            Some(r)
                if r.starts_with('[')
                    || (r.split(' ').nth(1) == Some("=")
                        && r.split(' ')
                            .next()
                            .unwrap()
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c == '_')) =>
            {
                r.to_string()
            }
            _ => l.to_string(),
        })
        .collect();
    let head = head.replacen(
        "[home_assistant]\nenabled = false",
        "[home_assistant]\nenabled = true",
        1,
    );
    let c = Config::parse(&format!("{head}{}", tail.join("\n"))).unwrap();
    assert_eq!(c.media.radio.len(), 1);
    assert_eq!(c.scenes.len(), 2);
    assert!(c.weather.enabled());
}

#[tokio::test]
async fn sntp_and_http_date_against_local_fakes() {
    // Поддельный NTP: отвечает 2026-12-02 00:00:00 UTC.
    let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    tokio::spawn(async move {
        let mut b = [0u8; 48];
        let (_, from) = sock.recv_from(&mut b).await.unwrap();
        assert_eq!(b[0] & 0x7, 3, "запрос клиента");
        let mut r = [0u8; 48];
        r[0] = 0x24;
        r[1] = 2;
        r[24..32].copy_from_slice(&b[40..48]); // originate = transmit клиента
        r[40..44].copy_from_slice(&((1_796_169_600u64 + 2_208_988_800) as u32).to_be_bytes());
        sock.send_to(&r, from).await.unwrap();
    });
    let ms = dotvoice::clock::sntp(&addr.to_string()).await.unwrap();
    assert!((1_796_169_600_000..1_796_169_601_000).contains(&ms), "{ms}");

    // HTTP Date.
    let app = axum::Router::new().route(
        "/",
        axum::routing::head(|| async { [("date", "Wed, 02 Dec 2026 00:00:00 GMT")] }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    assert_eq!(
        dotvoice::clock::http_date(&url).await.unwrap(),
        1_796_169_600_000
    );
}

#[test]
fn profiles_parse() {
    // Все профили из deploy/profiles читаются (deny_unknown_fields ловит опечатки).
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../deploy/profiles");
    let mut n = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "toml") {
            let text = std::fs::read_to_string(&p).unwrap();
            dotvoice::config::Config::parse(&text)
                .unwrap_or_else(|err| panic!("{}: {err:#}", p.display()));
            n += 1;
        }
    }
    assert!(n >= 12, "профилей {n}");
}

/// Длинный ответ приходит пачкой за доли секунды, а играет секунды.
/// Окно продолжения (здесь 2 с + запас 1,2 с) должно начаться после
/// конца воспроизведения, а не после прихода звука: раньше звонок
/// закрывался в ту же секунду, как речь доиграла (docs/plan-conversation-turns.md).
#[tokio::test(flavor = "multi_thread")]
async fn follow_up_window_counts_from_playback_end() {
    let rt = cfg("followup", "[assistant.follow_up]\nmock = 2\n");
    let (mut ctl, mut data) = edge(&rt, &["oww_local_only"]).await;
    // Короткое нажатие без музыки — звонок.
    for down in [true, false] {
        ctl.send(Message::text(
            json!({"type": "button", "down": down}).to_string(),
        ))
        .await
        .unwrap();
    }
    recv(&mut ctl, |v| v["type"] == "mic_start").await;
    // 5 с громкой фразы и 1 с тишины: mock вернёт ~6 с звука пачкой.
    let mut seq: u16 = 0;
    for i in 0..300 {
        let amp = if i < 250 { 8000.0 } else { 0.0 };
        let mut b = vec![0x01u8];
        b.extend_from_slice(&seq.to_be_bytes());
        for n in 0..320 {
            let v = (amp * ((n as f32) * 0.2).sin()) as i16;
            b.extend_from_slice(&v.to_le_bytes());
        }
        seq = seq.wrapping_add(1);
        data.send(Message::binary(b)).await.unwrap();
    }
    // Ждём конец звонка, отмечая последний кадр с речью.
    let (last_speech, eos) = tokio::time::timeout(Duration::from_secs(30), async {
        let mut last_speech = None;
        loop {
            if let Some(Ok(Message::Binary(b))) = data.next().await {
                match b.first() {
                    Some(0x02) if b[1..].iter().any(|&x| x != 0) => {
                        last_speech = Some(std::time::Instant::now())
                    }
                    Some(0x03) => return (last_speech, std::time::Instant::now()),
                    _ => {}
                }
            }
        }
    })
    .await
    .expect("звонок не закончился");
    let gap = eos.duration_since(last_speech.expect("не было речи"));
    assert!(
        gap >= Duration::from_millis(2500),
        "окно после конца речи всего {gap:?}, ждали ~3,2 с"
    );
    assert!(
        gap < Duration::from_secs(6),
        "окно слишком длинное: {gap:?}"
    );
}

#[test]
fn reply_question_detection() {
    use dotvoice::proto::asks_question;
    assert!(asks_question("Что-то из этого подробнее рассказать?"));
    assert!(asks_question("Какой город? [laughs] "));
    assert!(asks_question("Сказать «да»?»"));
    assert!(!asks_question("Включаю радио."));
    assert!(!asks_question("Что такое? Это просто дождь."));
    assert!(!asks_question(""));
}

/// Эхо ответа в микрофоне, пока динамик доигрывает (движок уже всё отдал),
/// не становится новой фразой: edge сообщает движку Command::Speaker.
#[tokio::test(flavor = "multi_thread")]
async fn edge_ignores_echo_while_playing() {
    let rt = cfg("echogate", "[assistant.follow_up]\nmock = 2\n");
    let (mut ctl, data) = edge(&rt, &["oww_local_only"]).await;
    for down in [true, false] {
        ctl.send(Message::text(
            json!({"type": "button", "down": down}).to_string(),
        ))
        .await
        .unwrap();
    }
    recv(&mut ctl, |v| v["type"] == "mic_start").await;
    let (mut tx, mut rx) = data.split();
    let frame = |seq: u16, amp: f32| {
        let mut b = vec![0x01u8];
        b.extend_from_slice(&seq.to_be_bytes());
        for n in 0..320 {
            let v = (amp * ((n as f32) * 0.2).sin()) as i16;
            b.extend_from_slice(&v.to_le_bytes());
        }
        Message::binary(b)
    };
    // Фраза 4 с + тишина 1 с: mock вернёт её пачкой, edge играет ~4 с речи.
    let mut seq: u16 = 0;
    for i in 0..250 {
        tx.send(frame(seq, if i < 200 { 8000.0 } else { 0.0 }))
            .await
            .unwrap();
        seq = seq.wrapping_add(1);
    }
    let (first, last) = tokio::time::timeout(Duration::from_secs(30), async {
        let mut first = None;
        let mut last = None;
        let mut echo_sent = false;
        loop {
            if let Some(Ok(Message::Binary(b))) = rx.next().await {
                match b.first() {
                    Some(0x02) if b[1..].iter().any(|&x| x != 0) => {
                        let now = std::time::Instant::now();
                        first.get_or_insert(now);
                        last = Some(now);
                        // Через секунду ответа — 2 с громкого «эха» в реальном темпе.
                        if !echo_sent && now.duration_since(first.unwrap()) > Duration::from_secs(1)
                        {
                            echo_sent = true;
                            for i in 0..150 {
                                let amp = if i < 100 { 8000.0 } else { 0.0 };
                                let _ = tx.send(frame(seq, amp)).await;
                                seq = seq.wrapping_add(1);
                                tokio::time::sleep(Duration::from_millis(5)).await;
                            }
                        }
                    }
                    Some(0x03) => return (first.unwrap(), last.unwrap()),
                    _ => {}
                }
            }
        }
    })
    .await
    .expect("звонок не закончился");
    let span = last.duration_since(first);
    assert!(
        span < Duration::from_millis(5500),
        "колонка ответила на своё эхо: речь шла {span:?}, ждали ~4 с"
    );
}

/// Будильник, пока /data Echo не подключена, ждёт её, а не звенит в пустоту.
#[tokio::test(flavor = "multi_thread")]
async fn alarm_waits_for_echo_data_plane() {
    let rt = cfg("ringwait", "");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let section = EdgeSection {
        listen: format!("127.0.0.1:{port}"),
        ..Default::default()
    };
    tokio::spawn(dotvoice::edge::serve(Arc::new(section), Arc::clone(&rt)));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (mut ctl, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/control"))
        .await
        .unwrap();
    ctl.send(Message::text(
        json!({"type": "register", "device_id": "echo5", "capabilities": ["audio_mix"]})
            .to_string(),
    ))
    .await
    .unwrap();
    recv(&mut ctl, |v| v["type"] == "config").await;
    rt.events
        .send(DeviceEvent::Ring {
            device_id: String::new(),
            kind: "alarm".into(),
            label: String::new(),
            volume: Some(0.7),
            tone: String::new(),
        })
        .unwrap();
    // Без /data будильник не начинается: ни громкости, ни красного кольца.
    let early = tokio::time::timeout(Duration::from_millis(1500), async {
        loop {
            if let Some(Ok(Message::Text(t))) = ctl.next().await
                && t.as_str().contains("volume_set")
            {
                return;
            }
        }
    })
    .await;
    assert!(early.is_err(), "будильник зазвенел без /data");
    let (mut data, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/data"))
        .await
        .unwrap();
    recv(&mut ctl, |v| v["type"] == "volume_set").await;
    recv_frame(&mut data, 0x02).await;
}

/// Без громкости будильника из [night] звонок не тише RING_FLOOR (0.4).
#[tokio::test(flavor = "multi_thread")]
async fn alarm_not_quieter_than_floor() {
    let rt = cfg("ringfloor", "");
    let (mut ctl, mut data) = edge(&rt, &["oww_local_only", "audio_mix"]).await;
    rt.events
        .send(DeviceEvent::Volume {
            device_id: String::new(),
            level: Some(0.1),
            step: 0,
        })
        .unwrap();
    recv(&mut ctl, |v| v["type"] == "volume_set").await;
    rt.events
        .send(DeviceEvent::Ring {
            device_id: String::new(),
            kind: "alarm".into(),
            label: String::new(),
            volume: None,
            tone: String::new(),
        })
        .unwrap();
    let l = recv(&mut ctl, |v| v["type"] == "volume_set").await["level"]
        .as_u64()
        .unwrap();
    assert_eq!(l, dotvoice::edge::ha_volume_to_device(0.4) as u64);
    recv_frame(&mut data, 0x02).await;
    // Погасили — громкость обратно на 0.1.
    ctl.send(Message::text(json!({"type": "button"}).to_string()))
        .await
        .unwrap();
    let l = recv(&mut ctl, |v| v["type"] == "volume_set").await["level"]
        .as_u64()
        .unwrap();
    assert_eq!(l, dotvoice::edge::ha_volume_to_device(0.1) as u64);
}

/// Громкость, поставленная во время звонка, после него не затирается прежней.
#[tokio::test(flavor = "multi_thread")]
async fn volume_set_during_alarm_is_kept() {
    let rt = cfg("ringkeep", "");
    let (mut ctl, mut data) = edge(&rt, &["oww_local_only", "audio_mix"]).await;
    rt.events
        .send(DeviceEvent::Volume {
            device_id: String::new(),
            level: Some(0.1),
            step: 0,
        })
        .unwrap();
    recv(&mut ctl, |v| v["type"] == "volume_set").await;
    rt.events
        .send(DeviceEvent::Ring {
            device_id: String::new(),
            kind: "alarm".into(),
            label: String::new(),
            volume: None,
            tone: String::new(),
        })
        .unwrap();
    recv(&mut ctl, |v| v["type"] == "volume_set").await;
    recv_frame(&mut data, 0x02).await;
    rt.events
        .send(DeviceEvent::Volume {
            device_id: String::new(),
            level: Some(0.7),
            step: 0,
        })
        .unwrap();
    let l = recv(&mut ctl, |v| v["type"] == "volume_set").await["level"]
        .as_u64()
        .unwrap();
    assert_eq!(l, dotvoice::edge::ha_volume_to_device(0.7) as u64);
    ctl.send(Message::text(json!({"type": "button"}).to_string()))
        .await
        .unwrap();
    // После звонка громкость не возвращается на 0.1.
    let back = tokio::time::timeout(
        Duration::from_millis(800),
        recv(&mut ctl, |v| v["type"] == "volume_set"),
    )
    .await;
    assert!(back.is_err(), "громкость затёрта: {back:?}");
}
