//! Устойчивость edge: переподключения Echo, мусорные кадры, сбой движка,
//! много звонков подряд, wake сразу после кнопки.

use dotvoice::config::{Config, EdgeSection};
use dotvoice::runtime::Runtime;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn rt(name: &str, extra: &str) -> Arc<Runtime> {
    let extra = if extra.contains("engine =") {
        extra.to_string()
    } else {
        format!("engine = \"mock\"\n{extra}")
    };
    let d = std::env::temp_dir().join(format!("dotvoice-r-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let d = d.display();
    Runtime::in_memory(
        Config::parse(&format!(
            "{extra}\n[assistant]\nstate_dir = \"{d}\"\n[control]\nmode_file = \"{d}/mode\"\n"
        ))
        .unwrap(),
    )
}

async fn serve(rt: &Arc<Runtime>) -> u16 {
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
    port
}

async fn connect(port: u16, plane: &str) -> Ws {
    tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/{plane}"))
        .await
        .unwrap()
        .0
}

async fn control(port: u16) -> Ws {
    let mut ctl = connect(port, "control").await;
    send(
        &mut ctl,
        json!({"type": "register", "device_id": "echo1", "capabilities": ["oww_local_only"]}),
    )
    .await;
    recv(&mut ctl, |v| v["type"] == "config").await;
    ctl
}

async fn send(ws: &mut Ws, v: Value) {
    ws.send(Message::text(v.to_string())).await.unwrap();
}

async fn recv_within(ws: &mut Ws, secs: f32, pred: impl Fn(&Value) -> bool) -> Option<Value> {
    tokio::time::timeout(Duration::from_secs_f32(secs), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => {
                    let v: Value = serde_json::from_str(t.as_str())
                        .unwrap_or_else(|e| panic!("сервер прислал не JSON {t:?}: {e}"));
                    if pred(&v) {
                        return v;
                    }
                }
                Some(_) => {}
                None => std::future::pending::<()>().await,
            }
        }
    })
    .await
    .ok()
}

async fn recv(ws: &mut Ws, pred: impl Fn(&Value) -> bool) -> Value {
    recv_within(ws, 5.0, pred)
        .await
        .expect("не дождался сообщения")
}

fn is(kind: &'static str) -> impl Fn(&Value) -> bool {
    move |v| v["type"] == kind
}

async fn button(ctl: &mut Ws) {
    send(ctl, json!({"type": "button", "action": "press"})).await;
}

/// Echo переподключила control посреди звонка, старый сокет закрылся позже:
/// звонок продолжается по новому сокету и кладётся кнопкой.
#[tokio::test(flavor = "multi_thread")]
async fn stale_control_close_keeps_call() {
    let rt = rt("stale", "");
    let port = serve(&rt).await;
    let mut old = control(port).await;
    let _data = connect(port, "data").await;
    send(&mut old, json!({"type": "oww_wake"})).await;
    recv(&mut old, is("mic_start")).await;

    let mut new = control(port).await;
    old.close(None).await.unwrap();
    drop(old);
    assert!(
        recv_within(&mut new, 1.5, is("mic_stop")).await.is_none(),
        "закрытие старого сокета положило трубку"
    );
    button(&mut new).await;
    recv(&mut new, is("mic_stop")).await;
}

/// Единственный control закрылся: звонок кладётся, новый wake даёт новый звонок.
#[tokio::test(flavor = "multi_thread")]
async fn control_loss_hangs_up_then_recovers() {
    let rt = rt("loss", "");
    let port = serve(&rt).await;
    let mut ctl = control(port).await;
    send(&mut ctl, json!({"type": "oww_wake"})).await;
    recv(&mut ctl, is("mic_start")).await;
    drop(ctl);
    tokio::time::sleep(Duration::from_millis(3500)).await;

    let mut ctl = control(port).await;
    send(&mut ctl, json!({"type": "oww_wake", "session": 7})).await;
    let v = recv(&mut ctl, |v| {
        v["type"] == "listen_ack" || v["type"] == "listen_close"
    })
    .await;
    assert_eq!(v["type"], "listen_ack", "старый звонок не закрылся: {v}");
}

/// Мусор на обеих плоскостях не роняет edge.
#[tokio::test(flavor = "multi_thread")]
async fn garbage_frames_do_not_panic() {
    let rt = rt("garbage", "");
    let port = serve(&rt).await;
    let mut ctl = control(port).await;
    let mut data = connect(port, "data").await;
    for t in [
        "",
        "not json",
        "[]",
        "{}",
        r#"{"type": 5}"#,
        r#"{"type": "register", "device_id": 42, "capabilities": "x"}"#,
        r#"{"type": "oww_wake", "session": "abc"}"#,
        r#"{"type": "oww_wake", "session": -1}"#,
        r#"{"type": "volume_state", "level": 99999}"#,
        r#"{"type": "button", "down": "yes"}"#,
    ] {
        ctl.send(Message::text(t)).await.unwrap();
    }
    ctl.send(Message::binary(vec![1u8, 2, 3])).await.unwrap();
    for b in [
        vec![],
        vec![0x01],
        vec![0x01, 0, 0],
        vec![0x01, 0, 0, 7],
        vec![0x07, 1, 2],
        vec![0x07, 0, 0, 0, 9, 0, 0, 1],
        vec![0xff; 5000],
    ] {
        data.send(Message::binary(b)).await.unwrap();
    }
    data.send(Message::text("hello")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Мусор мог начать или положить звонок: добиваемся чистого нового.
    for s in 3..6 {
        send(&mut ctl, json!({"type": "oww_wake", "session": s})).await;
        let v = recv(&mut ctl, |v| {
            v["type"] == "listen_ack" || v["type"] == "listen_close"
        })
        .await;
        if v["type"] == "listen_ack" {
            return;
        }
        button(&mut ctl).await;
        tokio::time::sleep(Duration::from_millis(3500)).await;
    }
    panic!("edge не отвечает после мусора");
}

/// Wake сразу после кнопки: старый звонок кладётся, новый начинается
/// (а не «замолчи» уходящему звонку).
#[tokio::test(flavor = "multi_thread")]
async fn wake_right_after_hangup_starts_new_call() {
    let rt = rt("rewake", "");
    let port = serve(&rt).await;
    let mut ctl = control(port).await;
    let _data = connect(port, "data").await;
    send(&mut ctl, json!({"type": "oww_wake"})).await;
    recv(&mut ctl, is("mic_start")).await;
    button(&mut ctl).await;
    send(&mut ctl, json!({"type": "oww_wake", "session": 11})).await;
    let v = recv(&mut ctl, |v| {
        v["type"] == "listen_ack" || v["type"] == "listen_close"
    })
    .await;
    assert_eq!(v["type"], "listen_ack", "wake ушёл в старый звонок: {v}");
}

/// 30 звонков подряд: каждый начинается и кладётся, без зависаний.
#[tokio::test(flavor = "multi_thread")]
async fn many_calls_in_a_row() {
    let rt = rt("many", "");
    let port = serve(&rt).await;
    let mut ctl = control(port).await;
    // Echo читает звук всегда; без этого буфер сокета полон и звонок встаёт.
    let mut data = connect(port, "data").await;
    tokio::spawn(async move { while data.next().await.is_some() {} });
    let t0 = std::time::Instant::now();
    for i in 0..30 {
        send(&mut ctl, json!({"type": "oww_wake", "session": i})).await;
        recv(&mut ctl, is("listen_ack")).await;
        button(&mut ctl).await;
        recv(&mut ctl, is("listen_close")).await;
    }
    assert!(t0.elapsed() < Duration::from_secs(60), "{:?}", t0.elapsed());
}

/// Движок не поднялся: колонка доигрывает сигнал о сбое до конца, потом EOS.
#[tokio::test(flavor = "multi_thread")]
async fn engine_failure_notice_plays_fully() {
    unsafe { std::env::set_var("DV_RES_KEY", "k") };
    let rt = rt(
        "fail",
        "engine = \"openai_realtime\"\nfallback = []\n[openai_realtime]\nurl = \"ws://127.0.0.1:9/x\"\napi_key_env = \"DV_RES_KEY\"\n[pipeline.tts]\napi_key_env = \"DV_RES_NO_TTS_KEY\"\n",
    );
    let port = serve(&rt).await;
    let mut ctl = control(port).await;
    let mut data = connect(port, "data").await;
    send(&mut ctl, json!({"type": "oww_wake"})).await;
    let mut loud = 0usize;
    let eos = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(Ok(Message::Binary(b))) = data.next().await {
                match b.first() {
                    Some(0x02) => {
                        let pcm: Vec<i16> = b[1..]
                            .chunks_exact(2)
                            .map(|c| i16::from_le_bytes([c[0], c[1]]))
                            .collect();
                        loud += pcm.iter().filter(|s| s.unsigned_abs() > 1000).count();
                    }
                    Some(0x03) => return,
                    _ => {}
                }
            }
        }
    })
    .await;
    assert!(eos.is_ok(), "нет EOS после сбоя движка");
    // Два сигнала по 120 мс при 48 kHz: громких сэмплов заметно больше 5000.
    assert!(loud > 5000, "сигнал о сбое обрезан: {loud} громких сэмплов");
    recv(&mut ctl, is("mic_stop")).await;
}
