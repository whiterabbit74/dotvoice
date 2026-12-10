//! Свой инструмент web_search для моделей без встроенного поиска
//! (OpenAI Realtime, конвейер на OpenAI или локальной модели).
//! Провайдеры: OpenAI Responses API (инструмент web_search), Exa /answer,
//! Brave Search API. Ответ — короткий текст для модели, без ссылок.

use crate::config::{SearchProvider, WebSearchSection, secret_opt};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::time::Duration;

pub const TOOL_NAME: &str = "web_search";
pub const DESCRIPTION: &str = "Поиск в интернете: новости, события, курсы, цены, расписания, \
    результаты матчей, факты, которые могли измениться, и всё, чего ты не знаешь наверняка. \
    query — короткий поисковый запрос на языке, на котором лучше искать.";
/// Сколько символов результата отдать модели.
const MAX_CHARS: usize = 1500;

/// Ключ есть и поиск включён.
pub fn available(c: &WebSearchSection) -> bool {
    c.enabled && secret_opt(&c.key_env()).is_some()
}

pub async fn search(c: &WebSearchSection, query: &str, lang: &str) -> Result<String> {
    let query = query.trim();
    if query.is_empty() {
        bail!(crate::tr!("пустой запрос", "empty query"));
    }
    let key = secret_opt(&c.key_env())
        .with_context(|| crate::tr!("нет ключа {}", "no key {}", c.key_env()))?;
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(25))
        .connect_timeout(Duration::from_secs(8))
        .build()?;
    let base = c.base();
    let base = base.trim_end_matches('/');
    let text = match c.provider {
        SearchProvider::Openai => {
            let body = json!({
                "model": c.model,
                "tools": [{"type": "web_search"}],
                "reasoning": {"effort": "low"},
                "instructions": "Найди ответ в интернете. Ответь фактами в 2–4 предложениях, \
                    без ссылок, источников и разметки, на языке вопроса.",
                "input": query,
            });
            let v = post(
                http.post(format!("{base}/responses"))
                    .bearer_auth(&key)
                    .json(&body),
            )
            .await?;
            output_text(&v)
        }
        SearchProvider::Exa => {
            let body = json!({"query": query, "text": false});
            let v = post(
                http.post(format!("{base}/answer"))
                    .header("x-api-key", &key)
                    .json(&body),
            )
            .await?;
            match &v["answer"] {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            }
        }
        SearchProvider::Brave => {
            let mut q: Vec<(&str, String)> = vec![
                ("q", query.into()),
                ("count", c.max_results.max(1).to_string()),
            ];
            if !lang.is_empty() {
                q.push(("search_lang", lang.to_string()));
            }
            let v = post(
                http.get(format!("{base}/web/search"))
                    .header("X-Subscription-Token", &key)
                    .header("Accept", "application/json")
                    .query(&q),
            )
            .await?;
            brave_text(&v, c.max_results as usize)
        }
    };
    let text = text.trim();
    if text.is_empty() {
        return Ok("Ничего не нашлось.".into());
    }
    Ok(text.chars().take(MAX_CHARS).collect())
}

async fn post(req: reqwest::RequestBuilder) -> Result<Value> {
    let r = req.send().await.context(crate::trs!("поиск", "search"))?;
    let st = r.status();
    if !st.is_success() {
        let b: String = r
            .text()
            .await
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
        bail!(crate::tr!(
            "поиск: HTTP {st}: {b}",
            "search: HTTP {st}: {b}"
        ));
    }
    r.json().await.context(crate::trs!(
        "поиск: ответ не JSON",
        "search: the response is not JSON"
    ))
}

/// Текст ответа Responses API: output[].content[].text у output_text.
pub fn output_text(v: &Value) -> String {
    if let Some(s) = v.get("output_text").and_then(|s| s.as_str()) {
        return s.to_string();
    }
    let mut out = String::new();
    for item in v["output"].as_array().into_iter().flatten() {
        if item["type"] != "message" {
            continue;
        }
        for c in item["content"].as_array().into_iter().flatten() {
            if c["type"] == "output_text"
                && let Some(t) = c["text"].as_str()
            {
                out.push_str(t);
            }
        }
    }
    out
}

fn brave_text(v: &Value, n: usize) -> String {
    v.pointer("/web/results")
        .and_then(|r| r.as_array())
        .into_iter()
        .flatten()
        .take(n.max(1))
        .filter_map(|r| {
            let t = r["title"].as_str().unwrap_or("");
            let d = r["description"].as_str().unwrap_or("");
            (!t.is_empty() || !d.is_empty()).then(|| format!("{t}: {}", strip_tags(d)))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Brave выделяет совпадения тегами <strong>.
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut tag = false;
    for ch in s.chars() {
        match ch {
            '<' => tag = true,
            '>' => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn responses_text() {
        let v = json!({"output": [
            {"type": "web_search_call", "status": "completed"},
            {"type": "message", "content": [{"type": "output_text", "text": "Курс 90 рублей."}]}
        ]});
        assert_eq!(output_text(&v), "Курс 90 рублей.");
    }

    #[test]
    fn brave_snippets() {
        let v = json!({"web": {"results": [
            {"title": "A", "description": "про <strong>Москву</strong>"},
            {"title": "B", "description": "два"},
            {"title": "C", "description": "три"}
        ]}});
        assert_eq!(brave_text(&v, 2), "A: про Москву\nB: два");
    }
}
