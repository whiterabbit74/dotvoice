//! One phrase through the real engine, without a speaker: `dotvoice grok-call`.

use crate::config::Config;
use crate::engine::{self, CallParams};
use crate::proto::{MIC_RATE, ServerMsg};
use crate::runtime::Runtime;
use anyhow::{Result, bail};
use std::time::Duration;
use tokio::time::Instant;

/// 40 ms of microphone sound.
const FRAME: usize = MIC_RATE as usize / 25;

#[derive(Debug, Default)]
pub struct Trial {
    pub ready_ms: u128,
    /// End of the phrase to the first sound.
    pub first_audio_ms: Option<u128>,
    /// 48 kHz.
    pub reply: Vec<i16>,
    pub states: Vec<String>,
    /// Why the call ended by itself, if it did.
    pub ended: Option<String>,
}

/// Say `phrase` (16 kHz), listen until `quiet` has passed since the reply would
/// have finished playing, hang up. The same rule as on the speaker.
pub async fn run(cfg: Config, phrase: &[i16], quiet: Duration, limit: Duration) -> Result<Trial> {
    let start = Instant::now();
    let (io, mut ch) = engine::channels();
    let task = engine::spawn(CallParams::new(Runtime::in_memory(cfg), "trial"), io);
    let mut out = Trial::default();
    let mut tick = tokio::time::interval(Duration::from_millis(40));
    let mut frames = phrase.chunks(FRAME);
    let (mut ready, mut said) = (false, None::<Instant>);
    let mut listening = false;
    let mut played = start;
    let mut last = start;
    loop {
        if listening && Instant::now() > played.max(last) + quiet {
            break;
        }
        tokio::select! {
            _ = tokio::time::sleep_until(start + limit) => break,
            _ = tick.tick(), if ready => {
                let mut f = frames.next().unwrap_or_default().to_vec();
                if f.is_empty() && said.is_none() {
                    said = Some(Instant::now());
                }
                f.resize(FRAME, 0);
                let _ = ch.mic_tx.try_send(f);
            }
            Some(p) = ch.spk_rx.recv() => {
                if out.first_audio_ms.is_none() {
                    out.first_audio_ms = Some(said.map_or(0, |t| t.elapsed().as_millis()));
                }
                let ms = p.len() as u64 * 1000 / u64::from(crate::proto::SPK_RATE);
                played = played.max(Instant::now()) + Duration::from_millis(ms);
                out.reply.extend(p);
            }
            m = ch.evt_rx.recv() => match m {
                Some(ServerMsg::Ready { .. }) => {
                    ready = true;
                    out.ready_ms = start.elapsed().as_millis();
                }
                Some(ServerMsg::State { state }) => {
                    listening = state == "listening" && !out.reply.is_empty();
                    last = Instant::now();
                    out.states.push(state);
                }
                Some(ServerMsg::Error { message }) => bail!(message),
                Some(ServerMsg::End { reason }) => {
                    out.ended = Some(reason);
                    break;
                }
                Some(_) => {}
                None => break,
            }
        }
    }
    let _ = ch.stop_tx.send(true);
    // Sound that was already on its way.
    while let Ok(p) = ch.spk_rx.try_recv() {
        out.reply.extend(p);
    }
    let _ = tokio::time::timeout(Duration::from_secs(4), task).await;
    if out.reply.is_empty() {
        bail!(crate::tr!(
            "Бот ничего не сказал; состояния: {:?}",
            "the Bot said nothing; states: {:?}",
            out.states
        ));
    }
    Ok(out)
}
