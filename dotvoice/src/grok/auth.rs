//! Grok Bot sign-in: browser link, token file, renewal.
//!
//! The speaker needs its own sign-in (`dotvoice grok-login`), not a copy of
//! another app's: renewal may replace the refresh token, and two holders
//! would sign each other out. The token opens the whole account, so the file
//! is 0600 and nothing here prints it.

use super::{body_json, int, text};
use crate::auth::{now, write_private};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;
use tokio::time::Instant;

const WEBSITE: &str = "https://cursor.com";
/// Public id of the desktop app, not a secret.
const CLIENT_ID: &str = "KbZUR41cY7W6zRSdpSUJ7I7mLYBKOCmB";
const FRESH_MARGIN_S: i64 = 90;
/// Renew this long before the end, or in the last quarter of a shorter life.
const RENEW_AHEAD_S: i64 = 2 * 24 * 3600;
/// Lifetime unknown: renew only right before the end.
const RENEW_AHEAD_UNKNOWN_S: i64 = 300;
const MAX_POLL_PAUSE: Duration = Duration::from_secs(10);
const MAX_POLL_FAILURES: u32 = 3;

/// One renewal at a time: a refresh token may work only once.
static RENEW_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    team_id: Option<i64>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("seconds_left", &self.seconds_left())
            .field("renewable", &self.renewable())
            .finish_non_exhaustive()
    }
}

/// A field of the token itself; the signature is not checked.
fn claim(token: &str, key: &str) -> Option<serde_json::Value> {
    let b = URL_SAFE_NO_PAD
        .decode(token.split('.').nth(1)?.trim_end_matches('='))
        .ok()?;
    serde_json::from_slice::<serde_json::Value>(&b)
        .ok()?
        .get(key)
        .cloned()
}

impl Session {
    pub fn new(access_token: String, refresh_token: Option<String>, team_id: Option<i64>) -> Self {
        Self {
            access_token,
            refresh_token,
            team_id,
        }
    }

    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path).with_context(|| {
            crate::tr!(
                "нет файла входа Grok Bot {} (dotvoice grok-login)",
                "no Grok Bot sign-in file {} (dotvoice grok-login)",
                path.display()
            )
        })?;
        // serde's own error could quote the file.
        let s: Self = serde_json::from_str(&raw).map_err(|_| {
            anyhow!(crate::tr!(
                "файл входа Grok Bot повреждён: {}",
                "the Grok Bot sign-in file is damaged: {}",
                path.display()
            ))
        })?;
        if s.access_token.is_empty() {
            bail!(crate::tr!(
                "в файле входа Grok Bot нет токена",
                "the Grok Bot sign-in file has no token"
            ));
        }
        Ok(s)
    }

    /// Replaces the file in one step: a crash leaves either the old or the new one.
    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("json.new");
        // A leftover file would keep its own permissions.
        std::fs::remove_file(&tmp).ok();
        write_private(&tmp, &serde_json::to_vec_pretty(self)?)
            .and_then(|()| Ok(std::fs::rename(&tmp, path)?))
            .with_context(|| {
                crate::tr!(
                    "не записывается файл входа Grok Bot {}",
                    "cannot write the Grok Bot sign-in file {}",
                    path.display()
                )
            })
    }

    pub fn access_token(&self) -> &str {
        &self.access_token
    }

    pub fn team_id(&self) -> Option<i64> {
        self.team_id
    }

    pub fn renewable(&self) -> bool {
        self.refresh_token.is_some()
    }

    pub fn seconds_left(&self) -> Option<i64> {
        Some(claim(&self.access_token, "exp")?.as_i64()? - now())
    }

    /// A token whose end cannot be read is used until the service refuses it.
    pub fn is_fresh(&self) -> bool {
        self.seconds_left().is_none_or(|s| s > FRESH_MARGIN_S)
    }

    pub fn wants_renewal(&self) -> bool {
        let Some(left) = self.seconds_left() else {
            return false;
        };
        let life = claim(&self.access_token, "iat")
            .and_then(|v| v.as_i64())
            .map(|iat| left + now() - iat);
        let ahead = life.map_or(RENEW_AHEAD_UNKNOWN_S, |l| RENEW_AHEAD_S.min(l / 4));
        left < ahead.max(FRESH_MARGIN_S)
    }

    async fn renewed(&self, http: &reqwest::Client, base: &str) -> Result<Self> {
        let refresh = self.refresh_token.as_deref().ok_or_else(sign_in_again)?;
        let r = http
            .post(format!("{base}/oauth/token"))
            .json(&serde_json::json!({
                "client_id": CLIENT_ID,
                "grant_type": "refresh_token",
                "refresh_token": refresh,
            }))
            .send()
            .await
            .map_err(|e| e.without_url())
            .context(crate::trs!(
                "продление входа Grok Bot",
                "Grok Bot sign-in renewal"
            ))?;
        let status = r.status().as_u16();
        if matches!(status, 400 | 401 | 403) {
            return Err(sign_in_again());
        }
        if status != 200 {
            bail!(crate::tr!(
                "вход Grok Bot не продлён (HTTP {status})",
                "the Grok Bot sign-in was not renewed (HTTP {status})"
            ));
        }
        let v = body_json(r).await?;
        if v.get("shouldLogout").and_then(|x| x.as_bool()) == Some(true) {
            return Err(sign_in_again());
        }
        let access = text(&v, "access_token").ok_or_else(|| {
            anyhow!(crate::tr!(
                "в ответе продления Grok Bot нет токена",
                "the Grok Bot renewal reply has no token"
            ))
        })?;
        if claim(&access, "sub") != claim(&self.access_token, "sub") {
            bail!(crate::tr!(
                "Grok Bot вернул другой аккаунт: войдите заново (dotvoice grok-login)",
                "Grok Bot returned another account: sign in again (dotvoice grok-login)"
            ));
        }
        Ok(Self {
            access_token: access,
            refresh_token: text(&v, "refresh_token").or_else(|| self.refresh_token.clone()),
            team_id: self.team_id,
        })
    }
}

fn sign_in_again() -> anyhow::Error {
    anyhow!(crate::tr!(
        "вход Grok Bot истёк (expired): войдите заново (dotvoice grok-login)",
        "the Grok Bot sign-in has expired: sign in again (dotvoice grok-login)"
    ))
}

/// Renew now and save. Runs as its own task: once the request is out, the old
/// refresh token may be spent, so a hang-up must not lose the new one.
pub async fn renew(path: &Path, http: &reqwest::Client, base: &str) -> Result<Session> {
    let (path, http, base) = (path.to_path_buf(), http.clone(), base.to_string());
    let before = Session::load(&path)?;
    tokio::spawn(async move {
        let _guard = RENEW_LOCK.lock().await;
        let cur = Session::load(&path)?;
        // Someone else renewed it while we waited.
        if cur.access_token != before.access_token && !cur.wants_renewal() {
            return Ok(cur);
        }
        // Prove the file can be written before spending the refresh token.
        cur.save(&path)?;
        let new = cur.renewed(&http, &base).await?;
        new.save(&path)?;
        Ok(new)
    })
    .await?
}

/// The saved sign-in, renewed if it is time. If renewal fails while the token
/// still works, the token is used.
pub async fn fresh(path: &Path, http: &reqwest::Client, base: &str) -> Result<Session> {
    let s = Session::load(path)?;
    if !s.wants_renewal() || (s.is_fresh() && !s.renewable()) {
        return Ok(s);
    }
    match renew(path, http, base).await {
        Err(e) if s.is_fresh() => {
            tracing::warn!("{e:#}");
            Ok(s)
        }
        r => r,
    }
}

/// A browser sign-in in progress.
pub struct Login {
    url: String,
    uuid: String,
    verifier: String,
}

impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login").finish_non_exhaustive()
    }
}

impl Login {
    pub fn new() -> Result<Self> {
        let mut raw = [0u8; 32];
        rand::rng().fill_bytes(&mut raw);
        let verifier = URL_SAFE_NO_PAD.encode(raw);
        let hash = ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(hash);
        let uuid = uuid::Uuid::new_v4().to_string();
        Ok(Self {
            url: format!(
                "{WEBSITE}/loginDeepControl?challenge={challenge}&uuid={uuid}\
                 &mode=login&redirectTarget=sand&supportsSelectedTeamLogin=true"
            ),
            uuid,
            verifier,
        })
    }

    /// The page to open in any browser.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Wait until the owner finishes signing in.
    pub async fn wait(
        &self,
        http: &reqwest::Client,
        base: &str,
        timeout: Duration,
        first_pause: Duration,
    ) -> Result<Session> {
        let deadline = Instant::now() + timeout;
        let mut pause = first_pause;
        let mut failures = 0;
        loop {
            let r = http
                .get(format!("{base}/auth/poll"))
                .query(&[("uuid", &self.uuid), ("verifier", &self.verifier)])
                .send()
                .await
                // The address holds the verifier.
                .map_err(|e| anyhow::Error::from(e.without_url()));
            let problem = match r {
                Ok(r) => match r.status().as_u16() {
                    200 => return delivered(&body_json(r).await?),
                    // Not signed in yet, or asked to slow down.
                    404 | 429 => {
                        failures = 0;
                        None
                    }
                    s if s >= 500 => Some(anyhow!("HTTP {s}")),
                    s => bail!(crate::tr!(
                        "Grok Bot отклонил вход (HTTP {s})",
                        "Grok Bot refused the sign-in (HTTP {s})"
                    )),
                },
                Err(e) => Some(e),
            };
            if let Some(e) = problem {
                failures += 1;
                if failures >= MAX_POLL_FAILURES {
                    return Err(e.context(crate::trs!("вход Grok Bot", "Grok Bot sign-in")));
                }
            }
            if Instant::now() + pause >= deadline {
                bail!(crate::tr!(
                    "вход не завершён вовремя: запустите ещё раз",
                    "the sign-in was not finished in time: run it again"
                ));
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 6 / 5).min(MAX_POLL_PAUSE);
        }
    }
}

fn delivered(v: &serde_json::Value) -> Result<Session> {
    let access = text(v, "accessToken").ok_or_else(|| {
        anyhow!(crate::tr!(
            "в ответе входа Grok Bot нет токена",
            "the Grok Bot sign-in reply has no token"
        ))
    })?;
    Ok(Session::new(
        access,
        text(v, "refreshToken"),
        int(v, "selectedTeamId").filter(|t| *t > 0),
    ))
}
