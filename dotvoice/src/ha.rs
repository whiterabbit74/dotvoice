//! Home Assistant как инструмент ассистента: фраза пользователя уходит в
//! HA Conversation API, ответ HA — модели. Так умный дом работает и в режиме
//! dotvoice, без отключения нашего ассистента.
//!
//! API: POST {url}/api/conversation/process, Bearer long-lived token,
//! тело {"text", "language", "agent_id"?}, ответ response.speech.plain.speech.

use crate::config::{HaSection, secret};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::time::Duration;

pub const TOOL_NAME: &str = "home_assistant";

#[derive(Clone)]
pub struct HomeAssistant {
    http: reqwest::Client,
    url: String,
    token: String,
    agent_id: Option<String>,
    language: String,
}

impl HomeAssistant {
    /// None, если HA выключен в конфиге.
    pub fn from_config(c: &HaSection, language: &str) -> Result<Option<Self>> {
        if !c.enabled {
            return Ok(None);
        }
        Ok(Some(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()?,
            url: c.url.trim_end_matches('/').to_string(),
            token: secret(&c.token_env)?,
            agent_id: c.agent_id.clone().filter(|a| !a.is_empty()),
            language: language.split('-').next().unwrap_or("ru").to_string(),
        }))
    }

    /// Описание инструмента для function calling (формат Chat Completions).
    pub fn chat_tool() -> Value {
        json!({
            "type": "function",
            "function": Self::function_body(),
        })
    }

    /// Описание инструмента для Realtime API (плоский формат).
    pub fn realtime_tool() -> Value {
        let mut f = Self::function_body();
        f["type"] = json!("function");
        f
    }

    fn function_body() -> Value {
        json!({
            "name": TOOL_NAME,
            "description": "Управление умным домом через Home Assistant: свет, розетки, \
                климат, шторы, сценарии, а также вопросы о состоянии устройств и датчиков. \
                Передай команду пользователя одной короткой фразой.",
            "parameters": {
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "Команда, например «выключи свет на кухне»"}
                },
                "required": ["command"]
            }
        })
    }

    /// Выполнить вызов инструмента. `arguments` — JSON-строка от модели.
    pub async fn call_tool(&self, arguments: &str) -> String {
        let cmd = serde_json::from_str::<Value>(arguments)
            .ok()
            .and_then(|v| {
                v.get("command")
                    .and_then(|c| c.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        if cmd.is_empty() {
            return "Ошибка: пустая команда".into();
        }
        match self.process(&cmd).await {
            Ok(s) => s,
            Err(e) => format!("Home Assistant недоступен: {e:#}"),
        }
    }

    /// Вызвать сервис HA: POST /api/services/{domain}/{service}.
    pub async fn call_service(&self, domain_service: &str, data: Value) -> Result<()> {
        let (domain, service) = domain_service.split_once('.').context(crate::trs!(
            "сервис должен быть domain.service",
            "the service must be domain.service"
        ))?;
        let r = self
            .http
            .post(format!("{}/api/services/{domain}/{service}", self.url))
            .bearer_auth(&self.token)
            .json(&data)
            .send()
            .await
            .with_context(|| format!("POST /api/services/{domain}/{service}"))?;
        if !r.status().is_success() {
            bail!("HTTP {}", r.status());
        }
        Ok(())
    }

    pub async fn process(&self, text: &str) -> Result<String> {
        let mut body = json!({"text": text, "language": self.language});
        if let Some(a) = &self.agent_id {
            body["agent_id"] = json!(a);
        }
        let r = self
            .http
            .post(format!("{}/api/conversation/process", self.url))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .context("POST /api/conversation/process")?;
        if !r.status().is_success() {
            bail!("HTTP {}", r.status());
        }
        let v: Value = r.json().await.context(crate::trs!(
            "ответ HA не JSON",
            "the HA response is not JSON"
        ))?;
        Ok(v.pointer("/response/speech/plain/speech")
            .and_then(|s| s.as_str())
            .unwrap_or("Готово")
            .to_string())
    }

    /// События календаря HA за промежуток: GET /api/calendars/{entity}.
    /// Время — RFC 3339. Ответ: [(начало "ЧЧ:ММ" или "", название)].
    pub async fn calendar(
        &self,
        entity: &str,
        start: &str,
        end: &str,
    ) -> Result<Vec<(String, String)>> {
        if !entity.starts_with("calendar.") || entity.contains(['/', '?', '#']) {
            bail!(crate::tr!(
                "календарь должен быть calendar.имя",
                "the calendar must be calendar.name"
            ));
        }
        let r = self
            .http
            .get(format!("{}/api/calendars/{entity}", self.url))
            .query(&[("start", start), ("end", end)])
            .bearer_auth(&self.token)
            .send()
            .await
            .context("GET /api/calendars")?;
        if !r.status().is_success() {
            bail!("HTTP {}", r.status());
        }
        let v: Value = r.json().await.context(crate::trs!(
            "ответ HA не JSON",
            "the HA response is not JSON"
        ))?;
        Ok(parse_calendar(&v))
    }
}

/// Ответ /api/calendars/{entity} -> [(ЧЧ:ММ или "", название)].
pub fn parse_calendar(v: &Value) -> Vec<(String, String)> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|e| {
            let title = e["summary"].as_str().unwrap_or("").to_string();
            let time = e["start"]["dateTime"]
                .as_str()
                .and_then(|t| t.get(11..16))
                .unwrap_or("")
                .to_string();
            (time, title)
        })
        .filter(|(_, t)| !t.is_empty())
        .collect()
}
