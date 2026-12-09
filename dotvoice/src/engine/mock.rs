//! Mock-движок: «попугай». Нужен, чтобы проверить всю цепочку
//! Echo -> dotvoice edge -> обратно без аккаунта и сети.
//!
//! Поведение: гудок при подключении; слушает; после фразы и 700 мс тишины
//! проигрывает её обратно (16k -> 48k) пачками быстрее реального времени,
//! как потоковый TTS. Если во время отдачи снова
//! заговорили — Interrupt (проверка перебивания). Фраза "стоп" не распознаётся:
//! звонок заканчивает контроллер или таймаут тишины на его стороне.

use super::{CallParams, Command, EngineIo};
use crate::dsp;
use crate::proto::{MIC_RATE, SPK_RATE, ServerMsg};
use anyhow::Result;
use std::time::Duration;

const SPEECH_RMS: f32 = 0.02;
const SILENCE_END_MS: u32 = 700;
const MAX_UTTERANCE_S: usize = 15;
const PERIOD: usize = 960; // 20 мс при 48 kHz

pub async fn run(params: CallParams, io: &mut EngineIo) -> Result<()> {
    tracing::info!(device = %params.device_id, "mock call started");
    let _ = io
        .evt_tx
        .send(ServerMsg::Ready {
            engine: "mock".into(),
        })
        .await;
    let _ = io.spk_tx.send(dsp::tone(880.0, 150, SPK_RATE, 0.2)).await;
    let _ = io
        .evt_tx
        .send(ServerMsg::State {
            state: "listening".into(),
        })
        .await;

    let mut utterance: Vec<i16> = Vec::new();
    let mut in_speech = false;
    let mut silence_ms: u32 = 0;
    let mut playback: Vec<i16> = Vec::new();
    let mut play_pos = 0usize;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    // Динамик доигрывает ответ: эхо в микрофоне не фраза (как в конвейере).
    let mut speaker_busy = false;
    // Глушим только эхо своего ответа, не приветственного гудка: настоящий
    // конвейер фразу поверх звука не теряет (кандидат), а mock проще.
    let mut replied = false;

    loop {
        tokio::select! {
            changed = io.stop_rx.changed() => {
                if changed.is_err() || *io.stop_rx.borrow() { break; }
            }
            Some(cmd) = io.cmd_rx.recv() => match cmd {
                Command::Interrupt if play_pos < playback.len() => {
                    play_pos = playback.len();
                    let _ = io.evt_tx.send(ServerMsg::Interrupt).await;
                    let _ = io.evt_tx.send(ServerMsg::State { state: "listening".into() }).await;
                }
                Command::Interrupt => {}
                Command::Speaker { playing, .. } => speaker_busy = playing,
            },
            frame = io.mic_rx.recv() => {
                let Some(frame) = frame else { break };
                let loud = dsp::rms(&frame) > SPEECH_RMS;
                let frame_ms = (frame.len() as u32 * 1000) / MIC_RATE;
                let speaking_now = play_pos < playback.len();
                if speaker_busy && replied && !speaking_now {
                    in_speech = false;
                    silence_ms = 0;
                    utterance.clear();
                    continue;
                }
                if speaking_now && loud {
                    // Перебили: бросаем проигрыш.
                    play_pos = playback.len();
                    let _ = io.evt_tx.send(ServerMsg::Interrupt).await;
                    let _ = io.evt_tx.send(ServerMsg::State { state: "listening".into() }).await;
                }
                if loud {
                    in_speech = true;
                    silence_ms = 0;
                } else if in_speech {
                    silence_ms += frame_ms;
                }
                if in_speech && utterance.len() < MAX_UTTERANCE_S * MIC_RATE as usize {
                    utterance.extend_from_slice(&frame);
                }
                if in_speech && silence_ms >= SILENCE_END_MS {
                    in_speech = false;
                    silence_ms = 0;
                    let _ = io.evt_tx.send(ServerMsg::State { state: "thinking".into() }).await;
                    let mut last = 0i16;
                    playback = dsp::upsample3(&utterance, &mut last);
                    replied = true;
                    play_pos = 0;
                    utterance.clear();
                    let _ = io.evt_tx.send(ServerMsg::State { state: "speaking".into() }).await;
                }
            }
            _ = tick.tick() => {
                // Отдаём быстрее реального времени (1 с звука за 20 мс), как
                // потоковый TTS: окно продолжения должно считаться от конца
                // воспроизведения, а не от прихода звука.
                if play_pos < playback.len() {
                    let end = (play_pos + PERIOD * 50).min(playback.len());
                    if io.spk_tx.send(playback[play_pos..end].to_vec()).await.is_err() { break; }
                    play_pos = end;
                    if play_pos >= playback.len() {
                        let _ = io.evt_tx.send(ServerMsg::State { state: "listening".into() }).await;
                    }
                }
            }
        }
    }
    let _ = io
        .evt_tx
        .send(ServerMsg::End {
            reason: "client_request".into(),
        })
        .await;
    Ok(())
}
