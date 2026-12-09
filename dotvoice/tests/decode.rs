//! Реальные файлы (3 с, 440 Гц, 44.1 кГц стерео): декодер отдаёт 48 кГц моно.
//! Плюс радио по HTTP: станция из конфига играет кусками в edge-режиме.

use axum::Router;
use axum::routing::get;
use dotvoice::config::Config;
use dotvoice::media::decode;
use dotvoice::runtime::{DeviceEvent, Runtime};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// Декодировать целиком; вернуть (сэмплов, RMS, сек процессора на сек звука).
fn run(name: &str, ext: &str) -> anyhow::Result<(usize, f32, f64)> {
    let data = fixture(name);
    let (tx, mut rx) = mpsc::channel(10_000);
    let t = Instant::now();
    decode(
        std::io::Cursor::new(data),
        Some(ext),
        None,
        Duration::ZERO,
        tx,
    )?;
    let cpu = t.elapsed().as_secs_f64();
    let mut n = 0usize;
    let mut sq = 0f64;
    while let Ok(c) = rx.try_recv() {
        n += c.len();
        sq += c.iter().map(|&s| (s as f64).powi(2)).sum::<f64>();
    }
    let rms = (sq / n.max(1) as f64).sqrt() as f32 / 32768.0;
    Ok((n, rms, cpu / (n as f64 / 48_000.0)))
}

#[test]
fn decodes_real_formats() {
    for (name, ext) in [
        ("tone.mp3", "mp3"),
        ("tone.aac", "aac"),
        ("tone_fast.m4a", "m4a"),
        ("tone.ogg", "ogg"),
    ] {
        let (n, rms, load) = run(name, ext).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        eprintln!("{name}: {n} сэмплов, rms {rms:.3}, нагрузка {load:.4} с/с");
        // 3 с ± кадр кодека и задержка ресемплера.
        assert!((136_000..=150_000).contains(&n), "{name}: {n}");
        assert!(rms > 0.02, "{name}: тишина {rms}");
    }
}

#[test]
fn m4a_with_index_at_end_is_reported() {
    // moov в конце файла: без перемотки не читается. Ошибка, а не тишина.
    match run("tone.m4a", "m4a") {
        Ok((n, _, _)) => assert!(n > 100_000, "{n}"),
        Err(e) => eprintln!("ожидаемо: {e:#}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn radio_over_http_in_edge_mode() {
    let mp3 = fixture("tone.mp3");
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h = std::sync::Arc::clone(&hits);
    let app = Router::new().route(
        "/stream",
        get(move || {
            let b = mp3.clone();
            h.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async move { ([("content-type", "audio/mpeg")], b) }
        }),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let d = std::env::temp_dir().join(format!("dotvoice-radio-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let rt = Runtime::in_memory(
        Config::parse(&format!(
            "engine = \"mock\"\n[assistant]\nstate_dir = \"{}\"\n[[media.radio]]\nname = \"Тест FM\"\nurl = \"{base}/stream\"\naliases = [\"тест\"]\n",
            d.display()
        ))
        .unwrap(),
    );
    let mut ev = rt.events.subscribe();
    let title = rt.media.play_radio("тест", "", None).await.unwrap();
    assert_eq!(title, "Тест FM");
    let run_id = loop {
        if let DeviceEvent::Media {
            play: true, run_id, ..
        } = ev.recv().await.unwrap()
        {
            break run_id;
        }
    };
    let mut rx = rt.media.take_stream(run_id).expect("поток");
    // Поток кончился = обрыв: радио переподключается и играет дальше.
    let mut n = 0usize;
    while let Ok(Some(c)) = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await {
        n += c.len();
        if n > 2 * 136_000 {
            break;
        }
    }
    assert!(n > 2 * 136_000, "{n}");
    assert!(hits.load(std::sync::atomic::Ordering::SeqCst) >= 2);
    assert!(rt.media.stop(""));
    assert!(rt.media.now().is_none());
}
