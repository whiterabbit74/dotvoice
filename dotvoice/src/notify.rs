//! Оповещения на телефон о поломках: ntfy (JSON на корень сервера) или
//! Pushover (POST messages.json). Одинаковые — не чаще min_interval_s.

use crate::config::{NotifyProvider, NotifySection, secret, secret_opt};
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub struct Notifier {
    cfg: NotifySection,
    http: reqwest::Client,
    last: Mutex<HashMap<String, Instant>>,
}

impl Notifier {
    pub fn new(cfg: NotifySection) -> Self {
        Self {
            cfg,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .build()
                .expect("http client"),
            last: Mutex::new(HashMap::new()),
        }
    }

    pub fn enabled(&self) -> bool {
        self.cfg.provider != NotifyProvider::None
    }

    /// Отправить в фоне. `kind` — ключ для подавления повторов.
    pub fn send(self: &std::sync::Arc<Self>, kind: &str, title: &str, message: &str) {
        if !self.enabled() || !self.due(kind) {
            return;
        }
        let me = std::sync::Arc::clone(self);
        let (title, message) = (title.to_string(), message.to_string());
        tokio::spawn(async move {
            if let Err(e) = me.deliver(&title, &message).await {
                tracing::warn!(
                    "{}",
                    crate::tr!("оповещение не ушло: {e:#}", "notification not sent: {e:#}")
                );
            }
        });
    }

    fn due(&self, kind: &str) -> bool {
        let mut l = self.last.lock().unwrap();
        let gap = Duration::from_secs(self.cfg.min_interval_s);
        match l.get(kind) {
            Some(t) if t.elapsed() < gap => false,
            _ => {
                l.insert(kind.to_string(), Instant::now());
                true
            }
        }
    }

    /// «Где мой телефон»: без подавления повторов и ночной тишины.
    /// ntfy — приоритет 5; Pushover — экстренный (priority 2, повтор раз в
    /// 30 с две минуты, звук persistent). Обход беззвучного режима iPhone —
    /// только Pushover с включёнными Critical Alerts в его приложении.
    pub fn find_phone(self: &std::sync::Arc<Self>, en: bool) {
        let me = std::sync::Arc::clone(self);
        tokio::spawn(async move {
            let (title, msg) = if en {
                ("Find my phone", "Your speaker is looking for this phone.")
            } else {
                ("Где телефон", "Колонка ищет этот телефон.")
            };
            if let Err(e) = me.deliver_with(title, msg, true).await {
                tracing::warn!(
                    "{}",
                    crate::tr!("поиск телефона: {e:#}", "find my phone: {e:#}")
                );
            }
        });
    }

    pub async fn deliver(&self, title: &str, message: &str) -> Result<()> {
        self.deliver_with(title, message, false).await
    }

    async fn deliver_with(&self, title: &str, message: &str, urgent: bool) -> Result<()> {
        let r = match self.cfg.provider {
            NotifyProvider::None => return Ok(()),
            NotifyProvider::Ntfy => {
                let topic = secret(&self.cfg.ntfy_topic_env)?;
                let body = json!({
                    "topic": topic,
                    "title": title,
                    "message": message,
                    "priority": if urgent { 5 } else { 4 },
                    "tags": [if urgent { "rotating_light" } else { "warning" }]
                });
                let mut req = self
                    .http
                    .post(self.cfg.ntfy_server.trim_end_matches('/'))
                    .json(&body);
                if let Some(t) = secret_opt(&self.cfg.ntfy_token_env) {
                    req = req.bearer_auth(t);
                }
                req.send().await.context("ntfy")?
            }
            NotifyProvider::Pushover => {
                let mut form = vec![
                    ("token", secret(&self.cfg.pushover_token_env)?),
                    ("user", secret(&self.cfg.pushover_user_env)?),
                    ("title", title.to_string()),
                    ("message", message.to_string()),
                    ("priority", if urgent { "2" } else { "1" }.to_string()),
                ];
                if urgent {
                    form.push(("retry", "30".into()));
                    form.push(("expire", "120".into()));
                    form.push(("sound", "persistent".into()));
                }
                self.http
                    .post(&self.cfg.pushover_url)
                    .form(&form)
                    .send()
                    .await
                    .context("pushover")?
            }
        };
        if !r.status().is_success() {
            bail!("HTTP {}", r.status());
        }
        Ok(())
    }
}
