//! AirPlay: fifo как у shairport-sync (s16le 44.1 кГц стерео) -> колонка
//! (edge, кадры 0x04) и живой WAV для плеера EchoMuse (serve).

use dotvoice::config::{Config, EdgeSection};
use dotvoice::runtime::Runtime;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn rt(name: &str, extra: &str) -> (Arc<Runtime>, String) {
    let d = std::env::temp_dir().join(format!("dotvoice-ap-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let pipe = format!("{}/airplay.fifo", d.display());
    let dd = d.display();
    let rt = Runtime::in_memory(
        Config::parse(&format!(
            "engine = \"mock\"\n[assistant]\nstate_dir = \"{dd}\"\n[control]\nmode_file = \"{dd}/mode\"\ntoken_env = \"DV_AP_CTL\"\n[airplay]\nenabled = true\npipe = \"{pipe}\"\nidle_s = 1\n{extra}"
        ))
        .unwrap(),
    );
    (rt, pipe)
}

/// Писать «как shairport-sync» `ms` миллисекунд в реальном времени.
async fn play(f: std::fs::File, ms: u64) -> std::fs::File {
    tokio::task::spawn_blocking(move || {
        let mut f = f;
        let frame: Vec<u8> = (0..882u32) // 20 мс при 44.1 кГц
            .flat_map(|i| {
                let v = ((i as f32 * 0.06).sin() * 6000.0) as i16;
                let b = v.to_le_bytes();
                [b[0], b[1], b[0], b[1]]
            })
            .collect();
        for _ in 0..ms / 20 {
            let _ = f.write_all(&frame);
            std::thread::sleep(Duration::from_millis(20));
        }
        f
    })
    .await
    .unwrap()
}

async fn open_writer(pipe: &str) -> std::fs::File {
    for _ in 0..50 {
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(pipe) {
            return f;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("fifo не появился");
}

async fn frame(ws: &mut Ws, kind: u8) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(Ok(Message::Binary(b))) = ws.next().await
                && b.first() == Some(&kind)
            {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("нет кадра {kind:#x}"))
}

async fn edge(rt: &Arc<Runtime>) -> Ws {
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
        json!({"type": "register", "device_id": "echo5",
               "capabilities": ["oww_local_only", "audio_mix"]})
        .to_string(),
    ))
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(m)) = ctl.next().await {
            if let Message::Text(t) = m {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["type"] == "config" {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    // ctl держим открытым в фоне.
    tokio::spawn(async move { while ctl.next().await.is_some() {} });
    let (data, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/data"))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    data
}

#[tokio::test(flavor = "multi_thread")]
async fn edge_airplay_start_idle_stop_and_mute() {
    let (rt, pipe) = rt("edge", "");
    let mut data = edge(&rt).await;
    tokio::spawn(dotvoice::airplay::run(
        rt.cfg.airplay.clone(),
        Arc::clone(&rt.media),
    ));
    let w = open_writer(&pipe).await;

    // Телефон играет -> музыкальные кадры 0x04, «Играет: AirPlay».
    let w = play(w, 600).await;
    frame(&mut data, 0x04).await;
    assert_eq!(rt.media.now().unwrap().kind, "airplay");

    // Пауза дольше idle_s -> конец (EOS музыки).
    tokio::time::sleep(Duration::from_millis(1600)).await;
    frame(&mut data, 0x05).await;
    assert!(rt.media.now().is_none());

    // Снова играет -> новый поток; «стоп» голосом глушит его до паузы.
    let w = play(w, 400).await;
    assert_eq!(rt.media.now().unwrap().kind, "airplay");
    assert!(rt.media.stop(""));
    let w = play(w, 600).await;
    assert!(
        rt.media.now().is_none(),
        "после стопа AirPlay не должен вернуться сам"
    );

    // После паузы — снова можно.
    tokio::time::sleep(Duration::from_millis(1600)).await;
    let _w = play(w, 400).await;
    assert_eq!(rt.media.now().unwrap().kind, "airplay");
}
