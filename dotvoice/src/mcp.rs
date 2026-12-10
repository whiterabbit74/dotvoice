//! Клиент внешних MCP-серверов по Streamable HTTP (включая MegaMCP).
//!
//! Работает с любым Streamable HTTP MCP-сервером:
//! - сначала пробует stateless-вызов (спека 2026-07-28, как в MegaMCP);
//! - если сервер требует сессию, делает initialize -> Mcp-Session-Id -> notifications/initialized;
//! - понимает ответы и `application/json`, и `text/event-stream` (SSE).
//!
//! В режиме `auto` (по умолчанию) распознаёт MegaMCP (наличие `list_capabilities`
//! и `execute`), один раз читает живые capabilities и разворачивает их в плоские
//! инструменты для голосовой модели — один вызов без лишнего шага `list_capabilities`.

use crate::config::{McpMode, McpSection, McpServerConfig, secret_opt};
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const PROTO_STATELESS: &str = "2026-07-28";
const PROTO_SESSION: &str = "2025-06-18";

/// Живые возможности MegaMCP, полезные для голосового ассистента по умолчанию
/// (demo.search и SEO-инструменты включаются только явно через `allow`).
const DEFAULT_MEGAMCP_CAPS: &[&str] = &[
    "web.search",
    "news.search",
    "maps.geocode",
    "maps.search_places",
    "web.fetch",
    "video.search",
    "video.metadata",
    "video.transcript",
];

/// Описание инструмента для передачи в `Toolbox` (OpenAI / Gemini / Anthropic).
#[derive(Debug, Clone)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub params: Value,
}

/// Состояние подключения одного MCP-сервера для `/api/status` и вкладки «Система».
#[derive(Debug, Clone, Serialize)]
pub struct ServerStatus {
    pub name: String,
    pub url: String,
    pub mode: String,
    pub ok: bool,
    pub tools: usize,
    /// Загруженные инструменты сервера (имя и первая строка описания) для веб-интерфейса.
    pub tool_list: Vec<ToolBrief>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ToolBrief {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone)]
enum Dispatch {
    /// Обычный MCP `tools/call` с исходным именем инструмента.
    Raw {
        server_idx: usize,
        remote_name: String,
    },
    /// Плоский вызов MegaMCP через `execute({capability, arguments})`.
    MegaCap {
        server_idx: usize,
        capability: String,
    },
}

impl Dispatch {
    fn server_idx(&self) -> usize {
        match self {
            Dispatch::Raw { server_idx, .. } | Dispatch::MegaCap { server_idx, .. } => *server_idx,
        }
    }
}

#[derive(Debug, Clone)]
struct BoundTool {
    def: ToolDef,
    dispatch: Dispatch,
}

#[derive(Debug, Default)]
struct ServerRuntime {
    session_id: Option<String>,
    use_session: bool,
    mode_resolved: String,
    ok: bool,
    tools: usize,
    error: Option<String>,
}

#[derive(Debug, Default)]
struct State {
    servers: Vec<ServerRuntime>,
    tools: Vec<BoundTool>,
    by_name: HashMap<String, usize>,
}

pub struct McpManager {
    cfg: McpSection,
    http: reqwest::Client,
    state: Mutex<State>,
    next_id: AtomicU64,
}

impl McpManager {
    pub fn new(cfg: McpSection) -> Self {
        let timeout = Duration::from_secs(cfg.timeout_s.clamp(1, 120));
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .connect_timeout(Duration::from_secs(8))
            // Без редиректов: Mcp-Session-Id и токен не должны уйти на чужой хост.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("mcp http client");
        let servers = cfg
            .servers
            .iter()
            .map(|_| ServerRuntime::default())
            .collect();
        Self {
            cfg,
            http,
            state: Mutex::new(State {
                servers,
                tools: vec![],
                by_name: HashMap::new(),
            }),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn enabled(&self) -> bool {
        self.cfg.enabled && !self.cfg.servers.is_empty()
    }

    /// Синхронный снимок загруженных инструментов для `Toolbox::specs()`.
    pub fn tools(&self) -> Vec<ToolDef> {
        if !self.enabled() {
            return vec![];
        }
        self.state
            .lock()
            .unwrap()
            .tools
            .iter()
            .map(|t| t.def.clone())
            .collect()
    }

    pub fn has_tool(&self, name: &str) -> bool {
        if !self.enabled() {
            return false;
        }
        self.state.lock().unwrap().by_name.contains_key(name)
    }

    /// Статус всех настроенных серверов для `/api/status`.
    pub fn status(&self) -> Vec<ServerStatus> {
        if !self.enabled() {
            return vec![];
        }
        let st = self.state.lock().unwrap();
        self.cfg
            .servers
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let rt = st.servers.get(i);
                ServerStatus {
                    name: s.name.clone(),
                    url: s.url.clone(),
                    mode: rt
                        .map(|r| r.mode_resolved.clone())
                        .filter(|m| !m.is_empty())
                        .unwrap_or_else(|| format!("{:?}", s.mode).to_lowercase()),
                    ok: rt.is_some_and(|r| r.ok),
                    tools: rt.map_or(0, |r| r.tools),
                    tool_list: st
                        .tools
                        .iter()
                        .filter(|t| t.dispatch.server_idx() == i)
                        .map(|t| ToolBrief {
                            name: t.def.name.clone(),
                            description: truncate_chars(
                                t.def.description.lines().next().unwrap_or("").trim(),
                                140,
                            ),
                        })
                        .collect(),
                    error: rt.and_then(|r| r.error.clone()),
                }
            })
            .collect()
    }

    /// Есть ли серверы, которые ещё не подключились (для фонового повтора при старте).
    pub fn has_failed(&self) -> bool {
        if !self.enabled() {
            return false;
        }
        self.state.lock().unwrap().servers.iter().any(|s| !s.ok)
    }

    /// Опросить все настроенные MCP-серверы и обновить кэш инструментов.
    pub async fn refresh_all(&self) {
        if !self.enabled() {
            return;
        }
        let mut all_tools = Vec::new();
        let mut statuses = Vec::with_capacity(self.cfg.servers.len());

        for (idx, srv) in self.cfg.servers.iter().enumerate() {
            match self.discover_server(idx, srv).await {
                Ok((rt, tools)) => {
                    tracing::info!(
                        server = %srv.name,
                        mode = %rt.mode_resolved,
                        tools = tools.len(),
                        "{}",
                        crate::tr!("mcp: сервер готов", "mcp: server ready")
                    );
                    statuses.push(rt);
                    all_tools.extend(tools);
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    tracing::warn!(
                        server = %srv.name,
                        err = %msg,
                        "{}",
                        crate::tr!("mcp: не удалось подключиться", "mcp: could not connect")
                    );
                    // Сервер уже работал: временный сбой сети не должен стирать
                    // его инструменты до следующего удачного обновления.
                    let (prev_rt, prev_tools) = {
                        let mut st = self.state.lock().unwrap();
                        let rt = st
                            .servers
                            .get_mut(idx)
                            .filter(|r| r.ok)
                            .map(std::mem::take);
                        let tools: Vec<BoundTool> = st
                            .tools
                            .iter()
                            .filter(|t| t.dispatch.server_idx() == idx)
                            .cloned()
                            .collect();
                        (rt, tools)
                    };
                    match prev_rt {
                        Some(mut rt) if !prev_tools.is_empty() => {
                            tracing::info!(
                                server = %srv.name,
                                tools = prev_tools.len(),
                                "{}",
                                crate::tr!(
                                    "mcp: оставляю прежние инструменты",
                                    "mcp: keeping the previous tools"
                                )
                            );
                            rt.error = Some(truncate_chars(&msg, 180));
                            statuses.push(rt);
                            all_tools.extend(prev_tools);
                        }
                        _ => statuses.push(ServerRuntime {
                            mode_resolved: format!("{:?}", srv.mode).to_lowercase(),
                            ok: false,
                            tools: 0,
                            error: Some(truncate_chars(&msg, 180)),
                            ..Default::default()
                        }),
                    }
                }
            }
        }

        let mut by_name = HashMap::with_capacity(all_tools.len());
        let mut deduped = Vec::with_capacity(all_tools.len());
        for t in all_tools {
            if by_name.contains_key(&t.def.name) {
                tracing::warn!(
                    tool = %t.def.name,
                    "{}",
                    crate::tr!(
                        "mcp: дубликат имени инструмента, пропущен",
                        "mcp: duplicate tool name, skipped"
                    )
                );
                continue;
            }
            by_name.insert(t.def.name.clone(), deduped.len());
            deduped.push(t);
        }

        let mut st = self.state.lock().unwrap();
        st.servers = statuses;
        st.tools = deduped;
        st.by_name = by_name;
    }

    /// Вызвать MCP-инструмент по его имени из `Toolbox`. Возвращает компактный текст для модели.
    pub async fn call(&self, name: &str, args: Value) -> String {
        let bound = {
            let st = self.state.lock().unwrap();
            st.by_name.get(name).and_then(|&i| st.tools.get(i)).cloned()
        };
        let Some(bound) = bound else {
            return format!("MCP-инструмент {name} не найден");
        };
        match bound.dispatch {
            Dispatch::Raw {
                server_idx,
                remote_name,
            } => {
                let srv = &self.cfg.servers[server_idx];
                match self
                    .rpc_call_tool(server_idx, srv, &remote_name, args)
                    .await
                {
                    Ok(res) => format_mcp_tool_result(&res, self.cfg.max_result_chars),
                    Err(e) => {
                        tracing::warn!(server = %srv.name, tool = %remote_name, "mcp call: {e:#}");
                        format!("Ошибка MCP ({}): {e:#}", srv.name)
                    }
                }
            }
            Dispatch::MegaCap {
                server_idx,
                capability,
            } => {
                let srv = &self.cfg.servers[server_idx];
                let exec_args = apply_megamcp_defaults(&capability, args);
                let payload = json!({
                    "capability": capability,
                    "arguments": exec_args,
                });
                match self.rpc_call_tool(server_idx, srv, "execute", payload).await {
                    Ok(res) => format_megamcp_result(&capability, &res, self.cfg.max_result_chars),
                    Err(e) => {
                        tracing::warn!(server = %srv.name, cap = %capability, "megamcp execute: {e:#}");
                        format!("Ошибка MegaMCP ({capability}): {e:#}")
                    }
                }
            }
        }
    }

    fn resolve_token(&self, srv: &McpServerConfig) -> Result<Option<String>> {
        let Some(env_name) = srv.token_env.as_deref().map(str::trim).filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        match secret_opt(env_name) {
            Some(tok) => Ok(Some(tok)),
            None => bail!(crate::tr!(
                "нет переменной окружения {env_name}",
                "no environment variable {env_name}"
            )),
        }
    }

    fn prefix_for(srv: &McpServerConfig) -> String {
        match srv.prefix.as_deref() {
            Some(p) => p.to_string(),
            None => format!("{}_", srv.name),
        }
    }

    async fn discover_server(
        &self,
        idx: usize,
        srv: &McpServerConfig,
    ) -> Result<(ServerRuntime, Vec<BoundTool>)> {
        let token = self.resolve_token(srv)?;
        let mut rt = ServerRuntime::default();

        // 1. Получаем tools/list (сначала stateless 2026-07-28, при отказе — sessioned initialize).
        let list_res = match self
            .rpc_raw(srv, token.as_deref(), None, false, "tools/list", None, json!({}))
            .await
        {
            Ok((v, sid)) => {
                rt.session_id = sid;
                v
            }
            Err(first_err) => {
                tracing::debug!(
                    server = %srv.name,
                    err = %first_err,
                    "{}",
                    crate::tr!(
                        "mcp: stateless tools/list не прошёл, пробую initialize",
                        "mcp: stateless tools/list failed, trying initialize"
                    )
                );
                let sid = self
                    .initialize_session(srv, token.as_deref())
                    .await
                    .with_context(|| format!("stateless: {first_err:#}; initialize"))?;
                rt.use_session = true;
                rt.session_id = sid;
                let (v, sid2) = self
                    .rpc_raw(
                        srv,
                        token.as_deref(),
                        rt.session_id.as_deref(),
                        true,
                        "tools/list",
                        None,
                        json!({}),
                    )
                    .await?;
                if sid2.is_some() {
                    rt.session_id = sid2;
                }
                v
            }
        };

        let remote_tools = list_res
            .get("tools")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let is_megamcp = match srv.mode {
            McpMode::Megamcp => true,
            McpMode::Raw => false,
            McpMode::Auto => {
                let has_list = remote_tools
                    .iter()
                    .any(|t| t["name"].as_str() == Some("list_capabilities"));
                let has_exec = remote_tools
                    .iter()
                    .any(|t| t["name"].as_str() == Some("execute"));
                has_list && has_exec
            }
        };

        let prefix = Self::prefix_for(srv);
        let tools = if is_megamcp {
            rt.mode_resolved = "megamcp".into();
            let (caps_val, sid2) = self
                .rpc_raw(
                    srv,
                    token.as_deref(),
                    rt.session_id.as_deref(),
                    rt.use_session,
                    "tools/call",
                    Some("list_capabilities"),
                    json!({"name": "list_capabilities", "arguments": {}}),
                )
                .await
                .context("list_capabilities")?;
            if sid2.is_some() {
                rt.session_id = sid2;
            }
            build_megamcp_tools(idx, &prefix, &srv.allow, &caps_val)
        } else {
            rt.mode_resolved = "raw".into();
            build_raw_tools(idx, &prefix, &srv.allow, &remote_tools)
        };

        rt.ok = true;
        rt.tools = tools.len();
        rt.error = None;
        Ok((rt, tools))
    }

    async fn initialize_session(
        &self,
        srv: &McpServerConfig,
        token: Option<&str>,
    ) -> Result<Option<String>> {
        let (_, sid) = self
            .rpc_raw(
                srv,
                token,
                None,
                true,
                "initialize",
                None,
                json!({
                    "protocolVersion": PROTO_SESSION,
                    "capabilities": {},
                    "clientInfo": {"name": "dotvoice", "version": env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;

        // notifications/initialized — best-effort (без id).
        let mut req = self
            .http
            .post(&srv.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", PROTO_SESSION)
            .json(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        if let Some(tok) = token {
            req = req.bearer_auth(tok);
        }
        if let Some(s) = &sid {
            req = req.header("Mcp-Session-Id", s);
        }
        let _ = req.send().await;
        Ok(sid)
    }

    async fn rpc_call_tool(
        &self,
        server_idx: usize,
        srv: &McpServerConfig,
        remote_name: &str,
        arguments: Value,
    ) -> Result<Value> {
        let token = self.resolve_token(srv)?;
        let (use_session, session_id) = {
            let st = self.state.lock().unwrap();
            st.servers
                .get(server_idx)
                .map(|r| (r.use_session, r.session_id.clone()))
                .unwrap_or((false, None))
        };
        let params = json!({
            "name": remote_name,
            "arguments": if arguments.is_object() { arguments } else { json!({}) },
        });
        match self
            .rpc_raw(
                srv,
                token.as_deref(),
                session_id.as_deref(),
                use_session,
                "tools/call",
                Some(remote_name),
                params.clone(),
            )
            .await
        {
            Ok((v, new_sid)) => {
                if let Some(sid) = new_sid {
                    let mut st = self.state.lock().unwrap();
                    if let Some(r) = st.servers.get_mut(server_idx) {
                        r.session_id = Some(sid);
                    }
                }
                Ok(v)
            }
            Err(e) if use_session => {
                // Если сессия протухла, переинициализируем один раз.
                let new_sid = self.initialize_session(srv, token.as_deref()).await?;
                let (v, sid2) = self
                    .rpc_raw(
                        srv,
                        token.as_deref(),
                        new_sid.as_deref(),
                        true,
                        "tools/call",
                        Some(remote_name),
                        params,
                    )
                    .await
                    .with_context(|| {
                        crate::tr!(
                            "после переподключения ({e:#})",
                            "after reconnecting ({e:#})"
                        )
                    })?;
                let mut st = self.state.lock().unwrap();
                if let Some(r) = st.servers.get_mut(server_idx) {
                    r.session_id = sid2.or(new_sid);
                }
                Ok(v)
            }
            Err(e) => Err(e),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn rpc_raw(
        &self,
        srv: &McpServerConfig,
        token: Option<&str>,
        session_id: Option<&str>,
        use_session: bool,
        method: &str,
        tool_name: Option<&str>,
        mut params: Value,
    ) -> Result<(Value, Option<String>)> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let proto = if use_session {
            PROTO_SESSION
        } else {
            PROTO_STATELESS
        };
        if !use_session {
            if let Some(obj) = params.as_object_mut() {
                obj.insert(
                    "_meta".into(),
                    json!({
                        "io.modelcontextprotocol/protocolVersion": PROTO_STATELESS,
                        "io.modelcontextprotocol/clientInfo": {
                            "name": "dotvoice",
                            "version": env!("CARGO_PKG_VERSION"),
                        },
                        "io.modelcontextprotocol/clientCapabilities": {},
                    }),
                );
            }
        }
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });

        let mut req = self
            .http
            .post(&srv.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", proto)
            .header("Mcp-Method", method)
            .json(&body);
        if let Some(tn) = tool_name {
            req = req.header("Mcp-Name", tn);
        }
        if let Some(tok) = token {
            req = req.bearer_auth(tok);
        }
        if let Some(sid) = session_id {
            req = req.header("Mcp-Session-Id", sid);
        }

        let resp = req.send().await.context("HTTP")?;
        let status = resp.status();
        let new_sid = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let ctype = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        let raw = read_capped(resp, MAX_RESPONSE_BYTES).await?;

        if !status.is_success() {
            bail!("HTTP {status}: {}", truncate_chars(raw.trim(), 200));
        }
        let envelope = parse_rpc_envelope(&raw, ctype.contains("text/event-stream"), id)?;
        if let Some(err) = envelope.get("error").filter(|e| !e.is_null()) {
            let msg = err
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| err.as_str().unwrap_or("JSON-RPC error"));
            bail!("RPC: {msg}");
        }
        let result = envelope.get("result").cloned().ok_or_else(|| {
            anyhow!(crate::tr!(
                "в ответе MCP нет поля result",
                "the MCP response has no result field"
            ))
        })?;
        Ok((result, new_sid))
    }
}

/// Предел ответа MCP-сервера: на Echo 512 МБ памяти.
const MAX_RESPONSE_BYTES: usize = 4 << 20;

/// Прочитать тело ответа, но не больше `max` байт.
async fn read_capped(resp: reqwest::Response, max: usize) -> Result<String> {
    use futures_util::StreamExt;
    let mut s = resp.bytes_stream();
    let mut v = Vec::new();
    while let Some(c) = s.next().await {
        let c = c.context(crate::tr!("чтение ответа", "reading the response"))?;
        if v.len() + c.len() > max {
            bail!(crate::tr!(
                "ответ больше {} КБ",
                "the response is larger than {} KB",
                max >> 10
            ));
        }
        v.extend_from_slice(&c);
    }
    Ok(String::from_utf8_lossy(&v).into_owned())
}

/// Разобрать JSON-RPC ответ из JSON или SSE (`text/event-stream`).
fn parse_rpc_envelope(raw: &str, is_sse: bool, expected_id: u64) -> Result<Value> {
    if !is_sse && !raw.trim_start().starts_with("event:") && !raw.trim_start().starts_with("data:")
    {
        return serde_json::from_str(raw)
            .context(crate::tr!("ответ не JSON", "the response is not JSON"));
    }
    let mut last: Option<Value> = None;
    for line in raw.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(data) {
            if v.get("id").and_then(|x| x.as_u64()) == Some(expected_id)
                || v.get("result").is_some()
                || v.get("error").is_some()
            {
                return Ok(v);
            }
            last = Some(v);
        }
    }
    last.ok_or_else(|| {
        anyhow!(crate::tr!(
            "в SSE-ответе нет JSON-RPC кадра",
            "the SSE response has no JSON-RPC frame"
        ))
    })
}

// ---------------------------------------------------------------- MegaMCP

fn extract_json_payload(call_result: &Value) -> Option<Value> {
    if let Some(sc) = call_result.get("structuredContent").filter(|v| !v.is_null()) {
        return Some(sc.clone());
    }
    let arr = call_result.get("content")?.as_array()?;
    for item in arr {
        if item.get("type").and_then(|v| v.as_str()) == Some("text") {
            if let Some(txt) = item.get("text").and_then(|v| v.as_str()) {
                if let Ok(parsed) = serde_json::from_str::<Value>(txt) {
                    return Some(parsed);
                }
            }
        }
    }
    None
}

fn build_megamcp_tools(
    server_idx: usize,
    prefix: &str,
    allow: &[String],
    caps_result: &Value,
) -> Vec<BoundTool> {
    let payload = extract_json_payload(caps_result).unwrap_or(Value::Null);
    let caps = payload
        .get("capabilities")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::new();
    for cap in caps {
        let Some(id) = cap.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let kind = cap.get("kind").and_then(|v| v.as_str()).unwrap_or("live");
        let allowed = if allow.is_empty() {
            kind == "live" && DEFAULT_MEGAMCP_CAPS.contains(&id)
        } else {
            allow.iter().any(|a| a == id)
        };
        if !allowed {
            continue;
        }
        let summary = cap.get("summary").and_then(|v| v.as_str()).unwrap_or("");
        let (desc, params) = megamcp_cap_schema(id, summary);
        let name = sanitize_tool_name(&format!("{prefix}{}", id.replace('.', "_")));
        out.push(BoundTool {
            def: ToolDef {
                name,
                description: desc,
                params,
            },
            dispatch: Dispatch::MegaCap {
                server_idx,
                capability: id.to_string(),
            },
        });
    }
    out
}

fn megamcp_cap_schema(cap_id: &str, fallback_summary: &str) -> (String, Value) {
    match cap_id {
        "web.search" => (
            "Поиск в интернете через MegaMCP: актуальные факты, цены, расписания, справка. \
             Возвращает заголовки и краткие выдержки."
                .into(),
            json!({
                "type": "object",
                "properties": {
                    "q": {"type": "string", "description": "Поисковый запрос"},
                    "limit": {"type": "integer", "description": "Сколько результатов (1..10)"}
                },
                "required": ["q"]
            }),
        ),
        "news.search" => (
            "Поиск свежих новостей с датами публикации через MegaMCP.".into(),
            json!({
                "type": "object",
                "properties": {
                    "q": {"type": "string", "description": "Тема новостей"},
                    "days": {"type": "integer", "description": "За сколько последних дней (1..30)"},
                    "limit": {"type": "integer", "description": "Сколько новостей (1..10)"}
                },
                "required": ["q"]
            }),
        ),
        "maps.geocode" => (
            "Найти адрес или координаты места на карте через MegaMCP.".into(),
            json!({
                "type": "object",
                "properties": {
                    "q": {"type": "string", "description": "Адрес, город или место"}
                },
                "required": ["q"]
            }),
        ),
        "maps.search_places" => (
            "Поиск мест и заведений рядом (кафе, рестораны, магазины, аптеки) по категории Geoapify."
                .into(),
            json!({
                "type": "object",
                "properties": {
                    "categories": {"type": "string", "description": "Категория Geoapify, например catering.cafe, catering.restaurant, commercial.supermarket, healthcare.pharmacy"},
                    "name": {"type": "string", "description": "Название или фильтр"},
                    "lat": {"type": "number", "description": "Широта"},
                    "lon": {"type": "number", "description": "Долгота"},
                    "radius_m": {"type": "integer", "description": "Радиус поиска в метрах"},
                    "limit": {"type": "integer", "description": "Сколько мест (1..10)"}
                },
                "required": ["categories"]
            }),
        ),
        "web.fetch" => (
            "Прочитать текст веб-страницы по полному URL, когда сниппетов поиска недостаточно."
                .into(),
            json!({
                "type": "object",
                "properties": {
                    "url": {"type": "string", "description": "Полный адрес страницы https://..."}
                },
                "required": ["url"]
            }),
        ),
        "video.search" => (
            "Поиск видео на YouTube: возвращает названия, каналы и video_id.".into(),
            json!({
                "type": "object",
                "properties": {
                    "q": {"type": "string", "description": "Запрос для поиска на YouTube"}
                },
                "required": ["q"]
            }),
        ),
        "video.metadata" => (
            "Информация о видео на YouTube по video_id: название, канал, длительность, просмотры."
                .into(),
            json!({
                "type": "object",
                "properties": {
                    "video_id": {"type": "string", "description": "Идентификатор YouTube-видео"}
                },
                "required": ["video_id"]
            }),
        ),
        "video.transcript" => (
            "Получить текст субтитров YouTube-видео по video_id или ссылке.".into(),
            json!({
                "type": "object",
                "properties": {
                    "video_id": {"type": "string", "description": "Идентификатор YouTube-видео"},
                    "url": {"type": "string", "description": "Ссылка на YouTube-видео"},
                    "lang": {"type": "string", "description": "Код языка субтитров, например ru или en"}
                },
                "required": []
            }),
        ),
        _ => (
            if fallback_summary.is_empty() {
                format!("Выполнить возможность MegaMCP {cap_id}.")
            } else {
                fallback_summary.to_string()
            },
            json!({
                "type": "object",
                "properties": {
                    "q": {"type": "string", "description": "Запрос"},
                    "geo": {"type": "string", "description": "Регион (например US, RU)"}
                },
                "required": ["q"]
            }),
        ),
    }
}

fn apply_megamcp_defaults(cap: &str, args: Value) -> Value {
    let mut map = match args {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    match cap {
        "web.search" => {
            map.entry("limit").or_insert_with(|| json!(5));
        }
        "news.search" => {
            map.entry("days").or_insert_with(|| json!(7));
            map.entry("limit").or_insert_with(|| json!(5));
        }
        "maps.search_places" => {
            map.entry("limit").or_insert_with(|| json!(5));
        }
        _ => {}
    }
    Value::Object(map)
}

fn format_megamcp_result(cap: &str, call_result: &Value, max_chars: usize) -> String {
    let Some(env) = extract_json_payload(call_result) else {
        return format_mcp_tool_result(call_result, max_chars);
    };
    let ok = env.get("ok").and_then(|v| v.as_bool()).unwrap_or(true);
    if !ok {
        let err = env
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("неизвестная ошибка");
        return format!("Ошибка MegaMCP ({cap}): {err}");
    }
    let freshness = env.get("freshness").and_then(|v| v.as_str()).unwrap_or("");
    let data = env.get("result").unwrap_or(&env);

    let mut text = match cap {
        "web.search" | "news.search" => format_search_items(data),
        "maps.geocode" | "maps.search_places" => format_places(data),
        "web.fetch" | "video.transcript" => extract_long_text(data),
        _ => compact_value(data),
    };
    if text.trim().is_empty() {
        text = compact_value(data);
    }
    if text.trim().is_empty() {
        text = "Ничего не нашлось.".into();
    }
    if freshness == "demo" {
        text = format!("[демо-данные, не реальный интернет] {text}");
    }
    truncate_chars(text.trim(), max_chars)
}

fn format_search_items(data: &Value) -> String {
    let arr = data
        .as_array()
        .or_else(|| data.get("results").and_then(|v| v.as_array()))
        .or_else(|| data.get("items").and_then(|v| v.as_array()));
    let Some(items) = arr else {
        return compact_value(data);
    };
    items
        .iter()
        .take(6)
        .filter_map(|it| {
            let title = it.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            let snippet = it
                .get("snippet")
                .or_else(|| it.get("description"))
                .or_else(|| it.get("content"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let site = it.get("site").and_then(|v| v.as_str()).unwrap_or("").trim();
            let date = it
                .get("published_at")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if title.is_empty() && snippet.is_empty() {
                return None;
            }
            let mut meta = Vec::new();
            if !site.is_empty() {
                meta.push(site);
            }
            if !date.is_empty() {
                meta.push(date);
            }
            let head = if meta.is_empty() {
                title.to_string()
            } else {
                format!("{title} ({})", meta.join(", "))
            };
            if snippet.is_empty() {
                Some(head)
            } else {
                Some(format!("{head}: {}", truncate_chars(snippet, 260)))
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_places(data: &Value) -> String {
    let arr = data
        .as_array()
        .or_else(|| data.get("features").and_then(|v| v.as_array()))
        .or_else(|| data.get("places").and_then(|v| v.as_array()))
        .or_else(|| data.get("results").and_then(|v| v.as_array()));
    let Some(items) = arr else {
        return compact_value(data);
    };
    items
        .iter()
        .take(6)
        .filter_map(|it| {
            let p = it.get("properties").unwrap_or(it);
            let name = p
                .get("name")
                .or_else(|| p.get("address_line1"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let addr = p
                .get("formatted")
                .or_else(|| p.get("address"))
                .or_else(|| p.get("display_name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let lat = p.get("lat").and_then(|v| v.as_f64());
            let lon = p.get("lon").and_then(|v| v.as_f64());
            let main = match (name.is_empty(), addr.is_empty()) {
                (false, false) if addr != name => format!("{name} — {addr}"),
                (false, _) => name.to_string(),
                (_, false) => addr.to_string(),
                _ => return None,
            };
            match (lat, lon) {
                (Some(la), Some(lo)) => Some(format!("{main} ({la:.4}, {lo:.4})")),
                _ => Some(main),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn extract_long_text(data: &Value) -> String {
    if let Some(s) = data.as_str() {
        return s.to_string();
    }
    for key in ["markdown", "transcript", "text", "content"] {
        if let Some(s) = data.get(key).and_then(|v| v.as_str()) {
            let title = data.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            return if title.is_empty() {
                s.to_string()
            } else {
                format!("{title}\n{s}")
            };
        }
    }
    compact_value(data)
}

// ---------------------------------------------------------------- обычный MCP

fn build_raw_tools(
    server_idx: usize,
    prefix: &str,
    allow: &[String],
    remote_tools: &[Value],
) -> Vec<BoundTool> {
    let mut out = Vec::new();
    for t in remote_tools {
        let Some(remote_name) = t.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        if !allow.is_empty() && !allow.iter().any(|a| a == remote_name) {
            continue;
        }
        let desc = t
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let schema = t
            .get("inputSchema")
            .cloned()
            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
        let name = sanitize_tool_name(&format!("{prefix}{remote_name}"));
        out.push(BoundTool {
            def: ToolDef {
                name,
                description: truncate_chars(desc, 400),
                params: sanitize_schema(schema),
            },
            dispatch: Dispatch::Raw {
                server_idx,
                remote_name: remote_name.to_string(),
            },
        });
    }
    out
}

fn format_mcp_tool_result(call_result: &Value, max_chars: usize) -> String {
    let is_err = call_result
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut parts = Vec::new();
    if let Some(arr) = call_result.get("content").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(txt) = item.get("text").and_then(|v| v.as_str()) {
                if !txt.trim().is_empty() {
                    parts.push(txt.trim().to_string());
                }
            }
        }
    }
    if parts.is_empty() {
        if let Some(sc) = call_result.get("structuredContent").filter(|v| !v.is_null()) {
            parts.push(compact_value(sc));
        }
    }
    let text = if parts.is_empty() {
        "Пустой ответ MCP.".to_string()
    } else {
        parts.join("\n")
    };
    let text = if is_err {
        format!("Ошибка MCP: {text}")
    } else {
        text
    };
    truncate_chars(&text, max_chars)
}

/// Привести JSON Schema инструмента к подмножеству, которое принимают Gemini Live,
/// OpenAI Realtime и Anthropic (без `$schema`, `$defs`, `additionalProperties`, `default`).
fn sanitize_schema(v: Value) -> Value {
    let mut cleaned = clean_schema_node(v);
    if !cleaned.is_object() {
        return json!({"type": "object", "properties": {}});
    }
    let obj = cleaned.as_object_mut().unwrap();
    obj.entry("type").or_insert_with(|| json!("object"));
    obj.entry("properties").or_insert_with(|| json!({}));
    cleaned
}

fn clean_schema_node(v: Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, val) in map {
                if matches!(
                    k.as_str(),
                    "$schema"
                        | "$defs"
                        | "definitions"
                        | "additionalProperties"
                        | "title"
                        | "default"
                        | "examples"
                        | "exclusiveMinimum"
                        | "exclusiveMaximum"
                        | "minimum"
                        | "maximum"
                        | "minLength"
                        | "maxLength"
                        | "format"
                ) {
                    continue;
                }
                if k == "properties" {
                    if let Value::Object(props) = val {
                        let mut pmap = Map::new();
                        for (pk, pv) in props {
                            pmap.insert(pk, clean_schema_node(pv));
                        }
                        out.insert(k, Value::Object(pmap));
                    }
                } else {
                    out.insert(k, clean_schema_node(val));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(clean_schema_node).collect()),
        other => other,
    }
}

fn sanitize_tool_name(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if s.is_empty() || !s.chars().next().unwrap().is_ascii_alphabetic() {
        s.insert_str(0, "mcp_");
        s.truncate(64);
    }
    s
}

fn compact_value(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    let mut it = s.chars();
    let head: String = it.by_ref().take(max).collect();
    if it.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[cfg(test)]
mod tests {

    #[tokio::test]
    async fn response_body_is_capped() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut b = [0u8; 4096];
            let _ = s.read(&mut b).await;
            let body = vec![b'x'; 100_000];
            let h = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", body.len());
            let _ = s.write_all(h.as_bytes()).await;
            let _ = s.write_all(&body).await;
        });
        let r = reqwest::get(format!("http://{addr}/")).await.unwrap();
        let e = super::read_capped(r, 10_000).await.unwrap_err();
        assert!(e.to_string().contains("больше"), "{e:#}");
    }
    use super::*;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::{Json, Router, routing::post};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    async fn serve(app: Router) -> String {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        format!("http://{addr}/mcp")
    }

    #[tokio::test]
    async fn megamcp_auto_discovery_and_execute() {
        let calls = Arc::new(AtomicU64::new(0));
        let c = Arc::clone(&calls);
        let app = Router::new().route(
            "/mcp",
            post(
                move |State(cnt): State<Arc<AtomicU64>>, hdrs: HeaderMap, Json(req): Json<Value>| async move {
                    if hdrs.get("authorization").and_then(|v| v.to_str().ok())
                        != Some("Bearer secret-tok")
                    {
                        return (StatusCode::UNAUTHORIZED, "unauthorized").into_response();
                    }
                    assert!(
                        hdrs.get("accept")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .contains("text/event-stream")
                    );
                    let id = req["id"].clone();
                    match req["method"].as_str().unwrap_or("") {
                        "tools/list" => Json(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [
                                    {"name": "list_capabilities", "description": "list"},
                                    {"name": "execute", "description": "exec"},
                                    {"name": "get_trace", "description": "trace"}
                                ]
                            }
                        }))
                        .into_response(),
                        "tools/call" => {
                            let name = req["params"]["name"].as_str().unwrap_or("");
                            if name == "list_capabilities" {
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "structuredContent": {
                                            "capabilities": [
                                                {"id": "web.search", "kind": "live", "summary": "Web search"},
                                                {"id": "news.search", "kind": "live", "summary": "News"},
                                                {"id": "seo.trends", "kind": "live", "summary": "Trends"},
                                                {"id": "demo.search", "kind": "demo", "summary": "Fake"}
                                            ]
                                        }
                                    }
                                }))
                                .into_response()
                            } else if name == "execute" {
                                cnt.fetch_add(1, Ordering::Relaxed);
                                let cap = req["params"]["arguments"]["capability"]
                                    .as_str()
                                    .unwrap_or("");
                                let q = req["params"]["arguments"]["arguments"]["q"]
                                    .as_str()
                                    .unwrap_or("");
                                let limit = req["params"]["arguments"]["arguments"]["limit"]
                                    .as_u64()
                                    .unwrap_or(0);
                                assert_eq!(cap, "web.search");
                                assert_eq!(q, "погода в калифорнии");
                                assert_eq!(limit, 5);
                                let payload = json!({
                                    "ok": true,
                                    "capability": cap,
                                    "provider": "tavily",
                                    "freshness": "live",
                                    "result": [
                                        {
                                            "title": "Погода в Калифорнии",
                                            "site": "weather.com",
                                            "snippet": "Солнечно, +22°C"
                                        }
                                    ]
                                });
                                Json(json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "content": [{"type": "text", "text": payload.to_string()}]
                                    }
                                }))
                                .into_response()
                            } else {
                                StatusCode::BAD_REQUEST.into_response()
                            }
                        }
                        _ => StatusCode::BAD_REQUEST.into_response(),
                    }
                },
            )
            .with_state(c),
        );

        let url = serve(app).await;
        // Безопасная тестовая переменная окружения (уникальное имя).
        unsafe { std::env::set_var("DOTVOICE_TEST_MEGAMCP_TOK", "secret-tok") };
        let mgr = McpManager::new(McpSection {
            enabled: true,
            timeout_s: 10,
            max_result_chars: 1800,
            servers: vec![McpServerConfig {
                name: "megamcp".into(),
                url,
                token_env: Some("DOTVOICE_TEST_MEGAMCP_TOK".into()),
                mode: McpMode::Auto,
                allow: vec![],
                prefix: None,
            }],
        });

        mgr.refresh_all().await;
        let st = mgr.status();
        assert_eq!(st.len(), 1);
        assert!(st[0].ok, "{:?}", st[0]);
        assert_eq!(st[0].mode, "megamcp");
        // Из 4 capabilities в списке остались только 2 голосовых live (web.search, news.search);
        // demo.search и seo.trends отфильтрованы по умолчанию.
        assert_eq!(st[0].tools, 2);
        assert!(mgr.has_tool("megamcp_web_search"));
        assert!(mgr.has_tool("megamcp_news_search"));
        assert!(!mgr.has_tool("megamcp_demo_search"));
        assert!(!mgr.has_tool("megamcp_seo_trends"));

        let out = mgr
            .call("megamcp_web_search", json!({"q": "погода в калифорнии"}))
            .await;
        assert!(out.contains("Погода в Калифорнии"), "got: {out}");
        assert!(out.contains("Солнечно, +22°C"), "got: {out}");
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // Повторное обновление не удалось: прежние инструменты остаются.
        unsafe { std::env::remove_var("DOTVOICE_TEST_MEGAMCP_TOK") };
        mgr.refresh_all().await;
        let st = mgr.status();
        assert!(st[0].ok && st[0].error.is_some(), "{:?}", st[0]);
        assert!(mgr.has_tool("megamcp_web_search"));
    }

    #[tokio::test]
    async fn standard_sessioned_sse_mcp_server() {
        let app = Router::new().route(
            "/mcp",
            post(|hdrs: HeaderMap, Json(req): Json<Value>| async move {
                let id = req["id"].clone();
                let method = req["method"].as_str().unwrap_or("");
                if method == "initialize" {
                    let body = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {"protocolVersion": PROTO_SESSION, "capabilities": {}}
                    });
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header("Content-Type", "application/json")
                        .header("Mcp-Session-Id", "sess-42")
                        .body(axum::body::Body::from(body.to_string()))
                        .unwrap();
                }
                if method == "notifications/initialized" {
                    return StatusCode::ACCEPTED.into_response();
                }
                if hdrs.get("mcp-session-id").and_then(|v| v.to_str().ok()) != Some("sess-42") {
                    return (StatusCode::BAD_REQUEST, "session required").into_response();
                }
                if method == "tools/list" {
                    let sse = format!(
                        "event: message\ndata: {}\n\n",
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "tools": [{
                                    "name": "ping.host",
                                    "description": "Ping a host",
                                    "inputSchema": {
                                        "$schema": "https://json-schema.org/draft/2020-12/schema",
                                        "type": "object",
                                        "additionalProperties": false,
                                        "properties": {
                                            "host": {"type": "string", "title": "Host"}
                                        },
                                        "required": ["host"]
                                    }
                                }]
                            }
                        })
                    );
                    return Response::builder()
                        .status(StatusCode::OK)
                        .header("Content-Type", "text/event-stream")
                        .body(axum::body::Body::from(sse))
                        .unwrap();
                }
                if method == "tools/call" {
                    let host = req["params"]["arguments"]["host"].as_str().unwrap_or("");
                    return Json(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {"content": [{"type": "text", "text": format!("pong {host}")}]}
                    }))
                    .into_response();
                }
                StatusCode::BAD_REQUEST.into_response()
            }),
        );

        let url = serve(app).await;
        let mgr = McpManager::new(McpSection {
            enabled: true,
            timeout_s: 10,
            max_result_chars: 1000,
            servers: vec![McpServerConfig {
                name: "net".into(),
                url,
                token_env: None,
                mode: McpMode::Auto,
                allow: vec![],
                prefix: None,
            }],
        });

        mgr.refresh_all().await;
        let tools = mgr.tools();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "net_ping_host");
        // Схема очищена от $schema / additionalProperties / title для совместимости с Gemini.
        assert!(tools[0].params.get("$schema").is_none());
        assert!(tools[0].params.get("additionalProperties").is_none());
        assert!(tools[0].params["properties"]["host"].get("title").is_none());

        let out = mgr.call("net_ping_host", json!({"host": "1.1.1.1"})).await;
        assert_eq!(out, "pong 1.1.1.1");
    }
}
