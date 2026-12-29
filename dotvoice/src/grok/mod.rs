//! The owner's own Grok Bot: sign-in and requests (docs/PROTOCOLS.md, section 10).
//!
//! This is a private service used by xAI's own apps, not a public API: it may
//! change without notice. Protocol facts come from the open clients Grok Wear
//! (MIT) and thepuk (MIT); the code here is our own.

pub mod auth;
pub mod cli;
pub mod news;
pub mod rpc;
pub mod trial;
pub mod voice;

use anyhow::{Result, bail};
use std::time::Duration;

pub const API: &str = "https://api2.cursor.sh";
/// Larger replies are not something this service sends us.
const MAX_BODY: usize = 4 * 1024 * 1024;

/// No redirects: a request carrying a token goes only where we sent it.
pub fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}

/// A fake service on this machine: exactly `http://127.0.0.1:PORT`. Parsed, not
/// matched by prefix: `http://127.0.0.1:x@evil.example` is another machine.
pub fn is_local_test(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "http"
            && u.host_str() == Some("127.0.0.1")
            && u.port().is_some()
            && u.username().is_empty()
            && u.password().is_none()
            && u.path() == "/"
            && u.query().is_none()
            && u.fragment().is_none()
    })
}

/// Reply body as JSON. Errors never quote the body: it can hold tokens.
async fn body_json(mut r: reqwest::Response) -> Result<serde_json::Value> {
    let mut b = Vec::new();
    while let Some(c) = r.chunk().await.map_err(|e| e.without_url())? {
        if b.len() + c.len() > MAX_BODY {
            bail!(crate::tr!(
                "Grok Bot: слишком большой ответ",
                "Grok Bot: the reply is too large"
            ));
        }
        b.extend_from_slice(&c);
    }
    serde_json::from_slice(&b).map_err(|_| {
        anyhow::anyhow!(crate::tr!(
            "Grok Bot: ответ не JSON",
            "Grok Bot: the reply is not JSON"
        ))
    })
}

fn text(v: &serde_json::Value, key: &str) -> Option<String> {
    v.get(key)?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 64-bit fields arrive as numbers or as text.
fn int(v: &serde_json::Value, key: &str) -> Option<i64> {
    let v = v.get(key)?;
    v.as_i64().or_else(|| v.as_str()?.parse().ok())
}
