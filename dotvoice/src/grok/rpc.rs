//! Requests to the Grok Bot service: Connect RPC with JSON bodies.

use super::auth::{self, Session};
use super::{API, body_json, http, int, text};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use std::path::PathBuf;

/// The desktop app version we present. The service refuses versions it
/// considers old; `[grok_bot] client_version` overrides this.
pub const CLIENT_VERSION: &str = "1.14.0";
const VOICE_HOST: &str = "api.x.ai";
const HINT: &str = "x-automation-failure-hint";

/// Three dotted numbers: it goes into a request header.
pub fn valid_version(v: &str) -> bool {
    let p: Vec<_> = v.split('.').collect();
    p.len() == 3
        && p.iter()
            .all(|x| (1..=6).contains(&x.len()) && x.chars().all(|c| c.is_ascii_digit()))
}

/// Why the service said no. Only its short codes: messages can hold account data.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub status: u16,
    pub code: String,
    pub hint: String,
}

fn token(s: &str) -> String {
    let ok = s.len() <= 60 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if ok { s.to_string() } else { String::new() }
}

/// Wording matters: `engine::is_auth_error` and `is_quota_error` read it.
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self.hint.as_str() {
            "SAND_CLIENT_UPDATE_REQUIRED" => crate::tr!(
                "Grok Bot больше не принимает эту версию клиента: обновите [grok_bot] client_version",
                "Grok Bot no longer accepts this client version: update [grok_bot] client_version"
            ),
            "USAGE_LIMIT_EXCEEDED" => crate::tr!(
                "лимит Grok Bot исчерпан (quota)",
                "the Grok Bot usage limit is reached (quota)"
            ),
            "SERVICE_RATE_LIMIT_EXCEEDED" => crate::tr!(
                "Grok Bot перегружен (rate limit)",
                "Grok Bot is busy (rate limit)"
            ),
            _ => {
                let (s, c, h) = (self.status, &self.code, &self.hint);
                format!("Grok Bot: HTTP {s} {c} {h}").trim_end().to_string()
            }
        };
        f.write_str(&s)
    }
}

impl std::error::Error for Refusal {}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub voice_id: Option<String>,
    pub voice_language: Option<String>,
    pub voice_speed: Option<f64>,
    /// "temporal" = runs on Grok's server, "box" = in the owner's sandbox.
    pub harness: Option<String>,
    /// The owner's chat with this Bot.
    pub session_id: Option<String>,
}

/// The end of a Bot's chat. Private: not for logs.
pub struct Transcript {
    /// Changes when the chat is started over.
    pub generation: i64,
    pub rows: Vec<Row>,
}

pub struct Row {
    /// Grows when the row is added or edited.
    pub seq: i64,
    pub id: String,
    pub body: Value,
}

/// One-time key for one voice connection.
#[derive(Clone)]
pub struct CallSecret {
    url: String,
    secret: String,
}

impl std::fmt::Debug for CallSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallSecret")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

impl CallSecret {
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn subprotocol(&self) -> String {
        format!("xai-client-secret.{}", self.secret)
    }
}

/// What makes the call this Bot's call. Private: not for logs.
#[derive(Clone)]
pub struct CallSetup {
    pub instructions: String,
    pub tools: Vec<Value>,
}

/// What the Bot's side answered to a tool call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolReply {
    /// False: the service did not take the call.
    pub served: bool,
    pub output: Value,
}

/// Where the conversation stands, as the service wants to know with each tool call.
#[derive(Debug, Clone, Copy, Default)]
pub struct Line {
    pub they_just_talked: bool,
    pub receipt_owed: bool,
    pub news_owed: bool,
    pub already_spoke: bool,
}

pub struct Client {
    path: PathBuf,
    base: String,
    version: String,
    http: reqwest::Client,
}

impl Client {
    pub fn new(path: PathBuf, version: Option<&str>) -> Result<Self> {
        let version = version.unwrap_or(CLIENT_VERSION);
        if !valid_version(version) {
            bail!(crate::tr!(
                "версия клиента Grok Bot должна быть вида 1.2.3",
                "the Grok Bot client version must look like 1.2.3"
            ));
        }
        Ok(Self {
            path,
            base: API.into(),
            version: version.into(),
            http: http()?,
        })
    }

    /// For tests with a fake service.
    pub fn with_base(mut self, base: &str) -> Self {
        self.base = base.into();
        self
    }

    /// Renew the sign-in even if it is not time yet.
    pub async fn renew(&self) -> Result<Session> {
        auth::renew(&self.path, &self.http, &self.base).await
    }

    async fn call(&self, method: &str, body: Value, timezone: Option<&str>) -> Result<Value> {
        let s = auth::fresh(&self.path, &self.http, &self.base).await?;
        let mut r = self
            .http
            .post(format!(
                "{}/aiserver.v1.GrokBotService/{method}",
                self.base
            ))
            .bearer_auth(s.access_token())
            .header("connect-protocol-version", "1")
            .header("x-cursor-client-type", "sand")
            .header("x-cursor-client-version", &self.version)
            .header("x-sand-box-namespace", "prod")
            .json(&body);
        if let Some(t) = s.team_id() {
            r = r.header("x-cursor-team-id", t);
        }
        if let Some(tz) = timezone {
            r = r.header("x-cursor-timezone", tz);
        }
        let r = r
            .send()
            .await
            .map_err(|e| e.without_url())
            .with_context(|| format!("Grok Bot {method}"))?;
        let status = r.status().as_u16();
        if status != 200 {
            let hint = r
                .headers()
                .get(HINT)
                .and_then(|h| h.to_str().ok())
                .map(token)
                .unwrap_or_default();
            let body = body_json(r).await.unwrap_or_default();
            let code = text(&body, "code").map(|c| token(&c)).unwrap_or_default();
            return Err(Refusal { status, code, hint }.into());
        }
        body_json(r).await
    }

    /// The owner's Bots, without group rooms.
    pub async fn list_agents(&self) -> Result<Vec<Agent>> {
        let v = self
            .call("ListGrokBotAgents", json!({"includeTeamAgents": true}), None)
            .await?;
        let room = |a: &Value| match a.get("kind") {
            Some(Value::String(s)) => {
                matches!(s.as_str(), "2" | "ROOM" | "GROK_BOT_AGENT_KIND_ROOM")
            }
            Some(k) => k.as_i64() == Some(2),
            None => false,
        };
        Ok(v.get("agents")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|a| !room(a))
            .filter_map(|a| {
                Some(Agent {
                    id: text(a, "agentId")?,
                    name: text(a, "name").unwrap_or_default(),
                    voice_id: text(a, "voiceId"),
                    voice_language: text(a, "voiceLanguage"),
                    voice_speed: a.get("voiceSpeed").and_then(Value::as_f64),
                    harness: text(a, "harness"),
                    session_id: text(a, "viewerSessionId"),
                })
            })
            .collect())
    }

    pub async fn call_secret(&self) -> Result<CallSecret> {
        let v = self
            .call("MintSandVoiceCallSecret", json!({}), None)
            .await?;
        let bad = || {
            anyhow!(crate::tr!(
                "Grok Bot вернул непригодный ключ звонка",
                "Grok Bot returned an unusable call key"
            ))
        };
        let secret = text(&v, "clientSecret").ok_or_else(bad)?;
        // It goes into a header: only characters allowed in a subprotocol name.
        if !secret
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+.^_`|~-".contains(c))
        {
            return Err(bad());
        }
        if int(&v, "expiresAtUnixSeconds").is_some_and(|e| e <= crate::auth::now()) {
            return Err(bad());
        }
        let model = text(&v, "model").ok_or_else(bad)?;
        let mut url =
            reqwest::Url::parse(&text(&v, "websocketUrl").ok_or_else(bad)?).map_err(|_| bad())?;
        // The microphone goes there: only the known host, only encrypted.
        let real = url.scheme() == "wss"
            && url.host_str() == Some(VOICE_HOST)
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none();
        // A fake service on this machine may name a voice server next to it.
        let test = super::is_local_test(&self.base)
            && url.scheme() == "ws"
            && url.host_str() == Some("127.0.0.1");
        if !real && !test {
            bail!(crate::tr!(
                "Grok Bot указал неизвестный голосовой сервер",
                "Grok Bot named an unknown voice server"
            ));
        }
        url.query_pairs_mut().append_pair("model", &model);
        Ok(CallSecret {
            url: url.into(),
            secret,
        })
    }

    pub async fn call_setup(
        &self,
        agent: &Agent,
        language: Option<&str>,
        timezone: &str,
    ) -> Result<CallSetup> {
        let mut body = json!({
            "agentId": agent.id,
            "agentName": agent.name,
            "hasSpeedSetting": false,
        });
        if let Some(l) = language {
            body["spokenLanguage"] = l.into();
        }
        let mut v = self
            .call("VoiceCallHarnessSession", body, Some(timezone))
            .await?;
        let instructions = text(&v, "instructions").ok_or_else(|| {
            anyhow!(crate::tr!(
                "Grok Bot не прислал настройку звонка",
                "Grok Bot sent no call setup"
            ))
        })?;
        let tools = match v.get_mut("tools").map(Value::take) {
            Some(Value::Array(t)) => t,
            _ => vec![],
        };
        Ok(CallSetup {
            instructions,
            tools,
        })
    }

    /// The newest `limit` rows of the chat. Unreadable rows are skipped.
    pub async fn transcript(
        &self,
        agent_id: &str,
        session_id: Option<&str>,
        limit: u32,
    ) -> Result<Transcript> {
        let mut body = json!({"agentId": agent_id, "limit": limit});
        if let Some(s) = session_id {
            body["sessionId"] = s.into();
        }
        let v = self
            .call("ListGrokBotTranscriptEntries", body, None)
            .await?;
        let rows = v["entries"].as_array().into_iter().flatten();
        Ok(Transcript {
            generation: int(&v, "generation").unwrap_or(0),
            rows: rows
                .filter_map(|r| {
                    let raw = STANDARD.decode(text(r, "body")?).ok()?;
                    let body: Value = serde_json::from_slice(&raw).ok()?;
                    Some(Row {
                        seq: int(r, "updatedSeq").filter(|n| *n > 0).or_else(|| int(r, "seq"))?,
                        id: text(r, "entryId").or_else(|| text(&body, "id"))?,
                        body,
                    })
                })
                .collect(),
        })
    }

    /// Run one of the Bot's tools. One request, never repeated: `send_task`
    /// could do a task twice.
    pub async fn tool(
        &self,
        agent_id: &str,
        call_id: &str,
        name: &str,
        input: Value,
        line: Line,
        timezone: &str,
    ) -> Result<ToolReply> {
        let body = json!({
            "agentId": agent_id,
            "callId": call_id,
            "name": name,
            "input": input,
            "line": {
                "theyJustTalked": line.they_just_talked,
                "newsOwed": line.news_owed,
                "receiptOwed": line.receipt_owed,
                "alreadySpokeThisTurn": line.already_spoke,
            },
        });
        let mut v = self
            .call("VoiceCallHarnessTool", body, Some(timezone))
            .await?;
        let kind = text(&v, "kind").unwrap_or_default();
        Ok(ToolReply {
            served: kind == "served" || kind == "VOICE_CALL_HARNESS_TOOL_OUTCOME_KIND_SERVED",
            output: v.get_mut("output").map(Value::take).unwrap_or_default(),
        })
    }
}
