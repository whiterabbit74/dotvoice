//! `dotvoice grok-login`, `grok-bots`, `grok-check`.

use super::auth::{Login, Session};
use super::rpc::Client;
use crate::tr;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub async fn login(auth_file: &Path) -> Result<()> {
    if let Some(d) = auth_file.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(d)?;
    }
    let login = Login::new()?;
    println!(
        "{}",
        tr!(
            "Откройте в браузере и войдите:\n\n{}\n\nЖду до 15 минут…",
            "Open this in a browser and sign in:\n\n{}\n\nWaiting up to 15 minutes…",
            login.url()
        )
    );
    let s = login
        .wait(
            &super::http()?,
            super::API,
            Duration::from_secs(15 * 60),
            Duration::from_secs(1),
        )
        .await?;
    s.save(auth_file)?;
    println!("{}", tr!("сохранено: {}", "saved: {}", auth_file.display()));
    print_session(&s);
    Ok(())
}

pub async fn bots(auth_file: PathBuf, client_version: Option<&str>) -> Result<()> {
    let bots = Client::new(auth_file, client_version)?
        .list_agents()
        .await?;
    if bots.is_empty() {
        println!("{}", tr!("Ботов нет", "No Bots"));
    }
    for b in bots {
        println!("{}  {}  {}", b.id, b.name, b.harness.unwrap_or_default());
    }
    Ok(())
}

pub async fn check(auth_file: PathBuf, renew: bool) -> Result<()> {
    let mut s = Session::load(&auth_file)?;
    if renew {
        s = Client::new(auth_file, None)?.renew().await?;
        println!("{}", tr!("вход продлён", "sign-in renewed"));
    }
    print_session(&s);
    Ok(())
}

/// One short live call through the real engine: says the phrase from `input`,
/// saves the reply. The Bot's tools do run.
pub async fn call(
    config: &Path,
    input: &Path,
    output: &Path,
    wait_s: Option<u64>,
) -> Result<()> {
    let mut cfg = crate::config::Config::load(config)?;
    cfg.engine = crate::config::EngineKind::GrokBot;
    cfg.fallback.clear();
    let raw = std::fs::read(input).with_context(|| input.display().to_string())?;
    let (rate, channels, at) = crate::dsp::wav_header(&raw)
        .with_context(|| tr!("нужен WAV PCM 16 бит", "a 16-bit PCM WAV is needed"))?;
    let pcm = crate::dsp::downmix(&crate::proto::pcm_from_le(&raw[at..]), channels);
    let mic = crate::proto::MIC_RATE;
    let pcm = crate::dsp::resample(&pcm, rate, mic);
    if pcm.is_empty() || pcm.len() > 10 * mic as usize {
        bail!(tr!("фраза до 10 секунд", "the phrase must be 10 seconds or less"));
    }
    let own = cfg.follow_up_for(crate::config::EngineKind::GrokBot, false);
    let quiet = Duration::from_secs(wait_s.unwrap_or(own.into()).min(90));
    let t = super::trial::run(cfg, &pcm, quiet, Duration::from_secs(150)).await?;
    std::fs::write(output, crate::dsp::wav_encode(&t.reply, crate::proto::SPK_RATE))?;
    println!(
        "ready {} ms, first audio {:?} ms, reply {} ms\nstates: {:?}\nended: {:?}",
        t.ready_ms,
        t.first_audio_ms,
        t.reply.len() * 1000 / crate::proto::SPK_RATE as usize,
        t.states,
        t.ended
    );
    Ok(())
}

fn print_session(s: &Session) {
    println!(
        "{}",
        match s.seconds_left() {
            Some(l) if l > 0 => tr!(
                "вход Grok Bot: ещё {} ч",
                "Grok Bot sign-in: {} h left",
                l / 3600
            ),
            Some(_) => tr!("вход Grok Bot истёк", "Grok Bot sign-in: expired"),
            None => tr!(
                "вход Grok Bot: срок неизвестен",
                "Grok Bot sign-in: unknown lifetime"
            ),
        }
    );
    if !s.renewable() {
        println!(
            "{}",
            tr!(
                "продлить нельзя: потом войдите заново",
                "it cannot be renewed: sign in again when it ends"
            )
        );
    }
}
