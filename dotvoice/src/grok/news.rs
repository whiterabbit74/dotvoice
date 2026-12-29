//! Finished work for a call in progress.
//!
//! The Bot does a task in the background and writes the result to its chat,
//! marked with the call that asked: channel `voice:<call id>`. While a call has
//! given out a task we look there; the call id is unique, so nothing else in
//! the chat is ever passed on.

use super::rpc::{Agent, Client};
use anyhow::Result;
use serde_json::{Value, json};
use std::collections::HashSet;

/// A look at more rows happens only when the newest one has changed.
const ROWS: u32 = 20;
/// An update is a sentence or two; more is read in the chat.
const MAX_CHARS: usize = 4000;

pub struct News {
    agent_id: String,
    session_id: Option<String>,
    channel: String,
    newest: Option<(i64, i64)>,
    seen: HashSet<String>,
}

impl News {
    pub fn new(agent: &Agent, call_id: &str) -> Self {
        Self {
            agent_id: agent.id.clone(),
            session_id: agent.session_id.clone(),
            channel: format!("voice:{call_id}"),
            newest: None,
            seen: HashSet::new(),
        }
    }

    /// What the Bot has said for this call since the last look, oldest first.
    pub async fn poll(&mut self, client: &Client) -> Result<Vec<String>> {
        let session = self.session_id.as_deref();
        let head = client.transcript(&self.agent_id, session, 1).await?;
        let newest = head.rows.iter().map(|r| r.seq).max();
        let Some(newest) = newest.map(|s| (head.generation, s)) else {
            return Ok(vec![]);
        };
        if self.newest == Some(newest) {
            return Ok(vec![]);
        }
        let mut rows = client
            .transcript(&self.agent_id, session, ROWS)
            .await?
            .rows;
        rows.sort_by_key(|r| r.seq);
        let mut unfinished = false;
        let news = rows
            .into_iter()
            .filter_map(|r| {
                let m = &r.body["message"];
                let ours = r.body["kind"] == "send-message"
                    && m["type"] == "text"
                    && m["channel"] == self.channel.as_str();
                let text = m["content"].as_str().unwrap_or("").trim();
                let partial = r.body["isStreaming"] == true || r.body["streaming"] == true;
                unfinished |= ours && partial;
                if !ours || partial || text.is_empty() || !self.seen.insert(r.id) {
                    return None;
                }
                Some(text.chars().take(MAX_CHARS).collect())
            })
            .collect();
        // A reply still being written may finish without a new number: keep
        // looking until it is done.
        if !unfinished {
            self.newest = Some(newest);
        }
        Ok(news)
    }
}

/// Hands the news to the voice, which says it when the moment fits.
pub fn update(text: &str, at_ms: i64) -> Value {
    json!({
        "type": "async_update.add",
        "event_id": format!("news-{}", uuid::Uuid::new_v4()),
        "async_update": {
            "topic": "work_landed",
            "payload": [{
                "message": {"type": "text", "content": text},
                "timestampMs": at_ms,
            }],
        },
    })
}
