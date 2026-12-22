//! Grok Bot sign-in and requests against a local fake service. No network, no account.

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine as _;
use dotvoice::grok::auth::{self, Login, Session};
use dotvoice::grok::rpc::Client;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DAY: i64 = 24 * 3600;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// `mark` makes tokens differ; `life` and `left` in seconds.
fn jwt(sub: &str, mark: &str, life: i64, left: i64) -> String {
    let exp = now() + left;
    let body = json!({"sub": sub, "iat": exp - life, "exp": exp, "mark": mark}).to_string();
    let b = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(body);
    format!("h.{b}.s")
}

fn dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("dotvoice-grok-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn session_file(access: &str) -> PathBuf {
    let p = dir().join("grok-auth.json");
    Session::new(access.into(), Some("rt-old".into()), Some(7))
        .save(&p)
        .unwrap();
    p
}

#[derive(Default)]
struct Fake {
    /// Replies by path, used in order; the last one repeats.
    replies: HashMap<String, Vec<(u16, Value)>>,
    hint: Option<&'static str>,
    delay: Duration,
    seen: Vec<(String, HeaderMap, Value)>,
}

type Shared = Arc<Mutex<Fake>>;

async fn answer(s: Shared, path: String, h: HeaderMap, v: Value) -> (StatusCode, HeaderMap, Json<Value>) {
    let delay = s.lock().unwrap().delay;
    let (code, body, hint) = {
        let mut f = s.lock().unwrap();
        f.seen.push((path.clone(), h, v));
        let hint = f.hint;
        let q = f
            .replies
            .get_mut(&path)
            .unwrap_or_else(|| panic!("unexpected request {path}"));
        let r = if q.len() > 1 { q.remove(0) } else { q[0].clone() };
        (r.0, r.1, hint)
    };
    tokio::time::sleep(delay).await;
    let mut out = HeaderMap::new();
    if let Some(x) = hint {
        out.insert("x-automation-failure-hint", x.parse().unwrap());
    }
    (StatusCode::from_u16(code).unwrap(), out, Json(body))
}

async fn fake(replies: &[(&str, &[(u16, Value)])]) -> (String, Shared) {
    let s: Shared = Arc::new(Mutex::new(Fake {
        replies: replies
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_vec()))
            .collect(),
        ..Default::default()
    }));
    let app = Router::new()
        .route(
            "/auth/poll",
            get(
                |State(s): State<Shared>, h: HeaderMap, Query(q): Query<HashMap<String, String>>| {
                    answer(s, "poll".into(), h, json!(q))
                },
            ),
        )
        .route(
            "/oauth/token",
            post(|State(s): State<Shared>, h: HeaderMap, Json(v): Json<Value>| {
                answer(s, "token".into(), h, v)
            }),
        )
        .route(
            "/aiserver.v1.GrokBotService/{name}",
            post(
                |State(s): State<Shared>,
                 axum::extract::Path(n): axum::extract::Path<String>,
                 h: HeaderMap,
                 Json(v): Json<Value>| answer(s, n, h, v),
            ),
        )
        .with_state(s.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (base, s)
}

fn count(s: &Shared, path: &str) -> usize {
    s.lock().unwrap().seen.iter().filter(|x| x.0 == path).count()
}

fn http() -> reqwest::Client {
    dotvoice::grok::http().unwrap()
}

// ---------------- token file and renewal ----------------

#[test]
fn session_file_is_private_and_debug_is_redacted() {
    let p = session_file(&jwt("u", "a", 60 * DAY, 50 * DAY));
    // A loose file left by an interrupted write must not pass its mode on.
    let s = Session::load(&p).unwrap();
    std::fs::write(p.with_extension("json.new"), "half").unwrap();
    s.save(&p).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(!p.with_extension("json.new").exists());
    let d = format!("{s:?}");
    assert!(!d.contains("rt-old") && !d.contains("h."), "{d}");
}

#[test]
fn renewal_lead_follows_token_lifetime() {
    let s = |life, left| Session::new(jwt("u", "a", life, left), Some("r".into()), None);
    assert!(!s(60 * DAY, 10 * DAY).wants_renewal());
    assert!(s(60 * DAY, DAY).wants_renewal());
    // One-hour tokens: not on every request, only near the end.
    assert!(!s(3600, 3000).wants_renewal());
    assert!(s(3600, 600).wants_renewal());
    assert!(!s(3600, -5).is_fresh());
}

#[tokio::test]
async fn renewal_saves_rotated_tokens() {
    let new = jwt("u", "new", 60 * DAY, 60 * DAY);
    let (base, s) = fake(&[(
        "token",
        &[(200, json!({"access_token": new, "refresh_token": "rt-new"}))],
    )])
    .await;
    let p = session_file(&jwt("u", "old", 60 * DAY, 60));
    let got = auth::fresh(&p, &http(), &base).await.unwrap();
    assert_eq!(got.access_token(), new);
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    assert_eq!(v["access_token"], new.as_str());
    assert_eq!(v["refresh_token"], "rt-new");
    assert_eq!(v["team_id"], 7);
    let seen = &s.lock().unwrap().seen;
    assert_eq!(seen[0].2["grant_type"], "refresh_token");
    assert_eq!(seen[0].2["refresh_token"], "rt-old");
}

#[tokio::test]
async fn renewal_without_new_refresh_token_keeps_the_old_one() {
    let new = jwt("u", "new", 60 * DAY, 60 * DAY);
    let (base, _) = fake(&[("token", &[(200, json!({"access_token": new}))])]).await;
    let p = session_file(&jwt("u", "old", 60 * DAY, 60));
    auth::fresh(&p, &http(), &base).await.unwrap();
    let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
    assert_eq!(v["refresh_token"], "rt-old");
}

#[tokio::test]
async fn simultaneous_renewals_make_one_request() {
    let new = jwt("u", "new", 60 * DAY, 60 * DAY);
    let (base, s) = fake(&[(
        "token",
        &[(200, json!({"access_token": new, "refresh_token": "rt-new"}))],
    )])
    .await;
    s.lock().unwrap().delay = Duration::from_millis(100);
    let p = session_file(&jwt("u", "old", 60 * DAY, 60));
    let h = http();
    let (a, b) = tokio::join!(auth::fresh(&p, &h, &base), auth::fresh(&p, &h, &base));
    assert_eq!(a.unwrap().access_token(), b.unwrap().access_token());
    assert_eq!(count(&s, "token"), 1);
}

#[tokio::test]
async fn hang_up_during_renewal_still_saves_tokens() {
    let new = jwt("u", "new", 60 * DAY, 60 * DAY);
    let (base, s) = fake(&[(
        "token",
        &[(200, json!({"access_token": new, "refresh_token": "rt-new"}))],
    )])
    .await;
    s.lock().unwrap().delay = Duration::from_millis(300);
    let p = session_file(&jwt("u", "old", 60 * DAY, 60));
    let h = http();
    let cut = tokio::time::timeout(Duration::from_millis(100), auth::fresh(&p, &h, &base)).await;
    assert!(cut.is_err());
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(Session::load(&p).unwrap().access_token(), new);
}

#[tokio::test]
async fn failed_early_renewal_keeps_a_good_token() {
    let old = jwt("u", "old", 60 * DAY, DAY);
    let (base, _) = fake(&[("token", &[(503, json!({}))])]).await;
    let p = session_file(&old);
    let got = auth::fresh(&p, &http(), &base).await.unwrap();
    assert_eq!(got.access_token(), old);
}

#[tokio::test]
async fn dead_session_asks_to_sign_in_without_leaking() {
    for reply in [
        (400, json!({"error": "invalid_grant", "message": "rt-old"})),
        (200, json!({"shouldLogout": true, "access_token": "", "refresh_token": "rt-x"})),
    ] {
        let (base, _) = fake(&[("token", &[reply])]).await;
        let p = session_file(&jwt("u", "old", 60 * DAY, -5));
        let e = format!("{:#}", auth::fresh(&p, &http(), &base).await.unwrap_err());
        assert!(e.contains("grok-login"), "{e}");
        assert!(!e.contains("rt-"), "{e}");
        assert!(dotvoice::engine::is_auth_error(&e), "{e}");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["refresh_token"], "rt-old");
    }
}

#[tokio::test]
async fn renewal_refuses_another_account() {
    let other = jwt("someone-else", "new", 60 * DAY, 60 * DAY);
    let (base, _) = fake(&[("token", &[(200, json!({"access_token": other}))])]).await;
    let old = jwt("u", "old", 60 * DAY, -5);
    let p = session_file(&old);
    assert!(auth::fresh(&p, &http(), &base).await.is_err());
    assert_eq!(Session::load(&p).unwrap().access_token(), old);
}

#[cfg(unix)]
#[tokio::test]
async fn unwritable_folder_does_not_spend_the_refresh_token() {
    use std::os::unix::fs::PermissionsExt;
    let (base, s) = fake(&[("token", &[(200, json!({}))])]).await;
    let p = session_file(&jwt("u", "old", 60 * DAY, -5));
    let d = p.parent().unwrap();
    std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o500)).unwrap();
    // Root ignores folder permissions (some CI containers).
    let root = std::fs::write(d.join("probe"), "").is_ok();
    let r = auth::fresh(&p, &http(), &base).await;
    std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
    if !root {
        assert!(r.is_err());
        assert_eq!(count(&s, "token"), 0);
    }
}

// ---------------- sign-in ----------------

#[tokio::test]
async fn sign_in_waits_then_returns_tokens() {
    let access = jwt("u", "a", 60 * DAY, 60 * DAY);
    let (base, s) = fake(&[(
        "poll",
        &[
            (404, json!({})),
            (404, json!({})),
            (200, json!({"accessToken": access, "refreshToken": "rt", "selectedTeamId": "42"})),
        ],
    )])
    .await;
    let l = Login::new().unwrap();
    assert!(l.url().starts_with("https://cursor.com/loginDeepControl?challenge="));
    assert!(l.url().contains("&redirectTarget=sand"));
    let got = l
        .wait(&http(), &base, Duration::from_secs(5), Duration::from_millis(10))
        .await
        .unwrap();
    assert_eq!(got.access_token(), access);
    assert_eq!(got.team_id(), Some(42));
    let q = s.lock().unwrap().seen[0].2.clone();
    let verifier = q["verifier"].as_str().unwrap();
    // The link carries only the hash; the verifier stays here.
    assert!(!l.url().contains(verifier));
    assert!(!format!("{l:?}").contains(verifier));
}

#[tokio::test]
async fn sign_in_refused_or_timed_out() {
    let wait = |base: String, ms| async move {
        let l = Login::new().unwrap();
        l.wait(&http(), &base, Duration::from_millis(ms), Duration::from_millis(10))
            .await
            .unwrap_err()
            .to_string()
    };
    let (base, s) = fake(&[("poll", &[(403, json!({}))])]).await;
    assert!(wait(base, 5000).await.contains("403"));
    assert_eq!(count(&s, "poll"), 1);
    let (base, _) = fake(&[("poll", &[(404, json!({}))])]).await;
    wait(base, 100).await;
    // Unreachable service: the error must not show the address with the verifier.
    let e = wait("http://127.0.0.1:1".into(), 5000).await;
    assert!(!e.contains("verifier"), "{e}");
}

// ---------------- requests ----------------

async fn client(replies: &[(&str, &[(u16, Value)])]) -> (Client, Shared) {
    let (base, s) = fake(replies).await;
    let p = session_file(&jwt("u", "a", 60 * DAY, 50 * DAY));
    (Client::new(p, None).unwrap().with_base(&base), s)
}

#[tokio::test]
async fn lists_bots_with_the_expected_headers() {
    let (c, s) = client(&[(
        "ListGrokBotAgents",
        &[(200, json!({"agents": [
            {"agentId": "a1", "name": "Friday", "voiceId": "rex", "voiceSpeed": 1.1, "harness": "temporal"},
            {"name": "no id"},
            {"agentId": "a2"}
        ]}))],
    )])
    .await;
    let a = c.list_agents().await.unwrap();
    assert_eq!(a.len(), 2);
    assert_eq!((a[0].id.as_str(), a[0].name.as_str()), ("a1", "Friday"));
    assert_eq!(a[0].voice_id.as_deref(), Some("rex"));
    assert_eq!(a[0].harness.as_deref(), Some("temporal"));
    let (_, h, _) = s.lock().unwrap().seen[0].clone();
    assert!(h["authorization"].to_str().unwrap().starts_with("Bearer h."));
    assert_eq!(h["connect-protocol-version"], "1");
    assert_eq!(h["x-cursor-client-type"], "sand");
    assert_eq!(h["x-sand-box-namespace"], "prod");
    assert_eq!(h["x-cursor-team-id"], "7");
    assert!(h.contains_key("x-cursor-client-version"));
}

fn secret(url: &str, exp: Value) -> Value {
    json!({"clientSecret": "sec-123", "model": "grok-voice", "websocketUrl": url, "expiresAtUnixSeconds": exp})
}

#[tokio::test]
async fn call_secret_accepts_only_the_voice_host() {
    let good = "wss://api.x.ai/v1/realtime";
    // 64-bit fields arrive as numbers or as text.
    for exp in [json!(now() + 60), json!((now() + 60).to_string())] {
        let (c, _) = client(&[("MintSandVoiceCallSecret", &[(200, secret(good, exp))])]).await;
        let k = c.call_secret().await.unwrap();
        assert_eq!(k.url(), "wss://api.x.ai/v1/realtime?model=grok-voice");
        assert_eq!(k.subprotocol(), "xai-client-secret.sec-123");
        assert!(!format!("{k:?}").contains("sec-123"));
    }
    for bad in [
        "wss://evil.example/v1/realtime",
        "ws://api.x.ai/v1/realtime",
        "wss://api.x.ai.evil.example/v1",
        "wss://u:p@api.x.ai/v1/realtime",
        "wss://api.x.ai:8443/v1/realtime",
    ] {
        let r = [(200, secret(bad, json!(now() + 60)))];
        let (c, _) = client(&[("MintSandVoiceCallSecret", &r)]).await;
        assert!(c.call_secret().await.is_err(), "{bad}");
    }
    let r = [(200, secret(good, json!(now() - 1)))];
    let (c, _) = client(&[("MintSandVoiceCallSecret", &r)]).await;
    assert!(c.call_secret().await.is_err(), "expired key");
}

#[tokio::test]
async fn call_setup_carries_the_bot() {
    let (c, s) = client(&[(
        "VoiceCallHarnessSession",
        &[(200, json!({"instructions": "You are Friday.", "tools": [{"type": "function", "name": "send_task"}]}))],
    )])
    .await;
    let agent = dotvoice::grok::rpc::Agent {
        id: "a1".into(),
        name: "Friday".into(),
        ..Default::default()
    };
    let setup = c.call_setup(&agent, Some("en"), "Europe/London").await.unwrap();
    assert_eq!(setup.instructions, "You are Friday.");
    assert_eq!(setup.tools[0]["name"], "send_task");
    let (_, h, v) = s.lock().unwrap().seen[0].clone();
    assert_eq!(v["agentId"], "a1");
    assert_eq!(v["agentName"], "Friday");
    assert_eq!(v["spokenLanguage"], "en");
    assert_eq!(v["hasSpeedSetting"], false);
    assert_eq!(h["x-cursor-timezone"], "Europe/London");
    // Without the Bot's instructions it would be a stranger: refuse.
    let (c, _) = client(&[("VoiceCallHarnessSession", &[(200, json!({"tools": []}))])]).await;
    assert!(c.call_setup(&agent, None, "UTC").await.is_err());
}

#[tokio::test]
async fn refusals_are_named_and_carry_no_body_text() {
    let body = json!({"code": "unauthenticated", "message": "private account text"});
    let refuse = |status, hint| {
        let body = body.clone();
        async move {
            let (c, s) = client(&[("ListGrokBotAgents", &[(status, body)])]).await;
            s.lock().unwrap().hint = hint;
            let e = format!("{:#}", c.list_agents().await.unwrap_err());
            assert!(!e.contains("private"), "{e}");
            assert_eq!(count(&s, "ListGrokBotAgents"), 1, "no retry loop");
            e
        }
    };
    use dotvoice::engine::{is_auth_error, is_quota_error};
    assert!(is_auth_error(&refuse(401, None).await));
    // An old client version is not a lost sign-in.
    let e = refuse(401, Some("SAND_CLIENT_UPDATE_REQUIRED")).await;
    assert!(e.contains("client_version") && !is_auth_error(&e), "{e}");
    assert!(is_quota_error(&refuse(403, Some("USAGE_LIMIT_EXCEEDED")).await));
}

#[test]
fn config_section() {
    let c = dotvoice::config::Config::parse(
        "engine = \"mock\"\n[grok_bot]\nauth_file = \"/x\"\nagent_id = \"a1\"",
    )
    .unwrap();
    assert_eq!(c.grok_bot.agent_id.as_deref(), Some("a1"));
    let bad = "engine = \"mock\"\n[grok_bot]\nclient_version = \"1.0\\nx: y\"";
    assert!(dotvoice::config::Config::parse(bad).is_err());
}

// ---------------- voice ----------------

type WsLog = Arc<Mutex<Vec<Value>>>;

// ---------------- engine ----------------

use dotvoice::engine::{self, CallChannels, CallParams, Command};
use dotvoice::proto::ServerMsg;
use dotvoice::runtime::Runtime;

/// A voice server the test drives by hand.
struct Voice {
    url: String,
    log: WsLog,
    say: tokio::sync::mpsc::UnboundedSender<Value>,
}

impl Voice {
    /// `greet` answers `session.update`. A message of type "close" closes the socket.
    async fn start(greet: Value) -> Self {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;
        use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/v1/realtime", l.local_addr().unwrap());
        let log: WsLog = Arc::default();
        let (say, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        let out = log.clone();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            #[allow(clippy::result_large_err)]
            let echo = |r: &Request, mut resp: Response| {
                let p = r.headers()["sec-websocket-protocol"].clone();
                resp.headers_mut().insert("sec-websocket-protocol", p);
                Ok(resp)
            };
            let mut ws = tokio_tungstenite::accept_hdr_async(s, echo).await.unwrap();
            loop {
                tokio::select! {
                    Some(v) = rx.recv() => {
                        if v["type"] == "close" {
                            let _ = ws.close(None).await;
                            return;
                        }
                        let t = v.as_str().map_or_else(|| v.to_string(), str::to_string);
                        if ws.send(Message::text(t)).await.is_err() { return; }
                    }
                    m = ws.next() => {
                        let Some(Ok(m)) = m else { return };
                        let Message::Text(t) = m else { continue };
                        let v: Value = serde_json::from_str(&t).unwrap();
                        if v["type"] == "session.update" {
                            let _ = ws.send(Message::text(greet.to_string())).await;
                        }
                        out.lock().unwrap().push(v);
                    }
                }
            }
        });
        Self { url, log, say }
    }

    fn sent(&self, kind: &str) -> Vec<Value> {
        let l = self.log.lock().unwrap();
        l.iter().filter(|v| v["type"] == kind).cloned().collect()
    }

    async fn wait_sent(&self, kind: &str) -> Value {
        for _ in 0..300 {
            if let Some(v) = self.sent(kind).pop() {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the engine never sent {kind}");
    }

    fn created(&self, id: &str) {
        let _ = self.say.send(json!({"type": "response.created", "response": {"id": id}}));
    }

    fn audio(&self, id: &str, ms: u32) {
        let pcm = dotvoice::proto::pcm_to_le(&dotvoice::dsp::tone(300.0, ms, 24_000, 0.3));
        let d = base64::engine::general_purpose::STANDARD.encode(pcm);
        let _ = self
            .say
            .send(json!({"type": "response.output_audio.delta", "response_id": id, "delta": d}));
    }

    fn event(&self, kind: &str) {
        let _ = self.say.send(json!({"type": kind}));
    }
}

fn updated() -> Value {
    json!({"type": "session.updated"})
}

async fn service(voice_url: &str) -> (String, Shared) {
    fake(&[
        (
            "ListGrokBotAgents",
            &[(200, json!({"agents": [
                {"agentId": "a1", "name": "Friday", "voiceId": "rex", "harness": "temporal", "viewerSessionId": "s1"},
                {"agentId": "a2", "name": "Other"}
            ]}))],
        ),
        ("MintSandVoiceCallSecret", &[(200, secret(voice_url, json!(now() + 60)))]),
        (
            "VoiceCallHarnessSession",
            &[(200, json!({"instructions": "You are Friday.", "tools": [
                {"type": "function", "name": "end_the_call"}, {"type": "function", "name": "send_task"},
                {"type": "function", "name": "search_conversations"},
                {"type": "function", "name": "recall_text_messages"},
                {"type": "function", "name": "unknown_new_tool"}
            ]}))],
        ),
    ])
    .await
}

fn config(base: &str, fallback: bool) -> dotvoice::config::Config {
    let p = session_file(&jwt("u", "a", 60 * DAY, 50 * DAY));
    dotvoice::config::Config::parse(&format!(
        "engine = \"grok_bot\"\n{}[grok_bot]\nauth_file = \"{}\"\nagent_id = \"a1\"\nupstream = \"{base}\"\n",
        if fallback { "fallback = [\"mock\"]\n" } else { "" },
        p.display()
    ))
    .unwrap()
}

fn call(cfg: dotvoice::config::Config) -> CallChannels {
    let (io, ch) = engine::channels();
    engine::spawn(CallParams::new(Runtime::in_memory(cfg), "t"), io);
    ch
}

/// Next event that `want` accepts; others are skipped.
async fn event(ch: &mut CallChannels, want: impl Fn(&ServerMsg) -> bool) -> ServerMsg {
    let wait = async {
        loop {
            let m = ch.evt_rx.recv().await.expect("the call is over");
            if want(&m) {
                return m;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("no such event")
}

fn is_state(s: &'static str) -> impl Fn(&ServerMsg) -> bool {
    move |m| matches!(m, ServerMsg::State { state } if state == s)
}

/// Speaker samples that arrive until it is quiet for 150 ms.
async fn heard(ch: &mut CallChannels) -> usize {
    let mut n = 0;
    while let Ok(Some(p)) = tokio::time::timeout(Duration::from_millis(150), ch.spk_rx.recv()).await {
        n += p.len();
    }
    n
}

async fn ready_call() -> (Voice, CallChannels, Shared) {
    let v = Voice::start(updated()).await;
    let (base, s) = service(&v.url).await;
    let mut ch = call(config(&base, false));
    let m = event(&mut ch, |m| matches!(m, ServerMsg::Ready { .. })).await;
    assert_eq!(m, ServerMsg::Ready { engine: "grok_bot".into() });
    (v, ch, s)
}

#[tokio::test]
async fn engine_talks_both_ways() {
    let v = Voice::start(updated()).await;
    let (base, s) = service(&v.url).await;
    let mut ch = call(config(&base, false));
    // Speech while the call is still connecting must reach the Bot.
    for _ in 0..10 {
        ch.mic_tx.send(dotvoice::dsp::tone(440.0, 32, 16_000, 0.3)).await.unwrap();
    }
    event(&mut ch, |m| matches!(m, ServerMsg::Ready { .. })).await;
    v.wait_sent("input_audio_buffer.append").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let bytes: usize = v
        .sent("input_audio_buffer.append")
        .iter()
        .map(|a| {
            let b = base64::engine::general_purpose::STANDARD.decode(a["audio"].as_str().unwrap());
            b.unwrap().len()
        })
        .sum();
    // 320 ms at 24 kHz, whole 100 ms messages.
    assert_eq!(bytes, 3 * 2400 * 2);
    let up = v.sent("session.update")[0]["session"].clone();
    assert!(up["instructions"].as_str().unwrap().starts_with("You are Friday."));
    assert_eq!(up["voice"], "rex");
    // Tools we don't know are not offered to the voice.
    assert_eq!(up["tools"].as_array().unwrap().len(), 4);
    assert_eq!(v.log.lock().unwrap()[0]["type"], "session.update");
    v.created("r1");
    event(&mut ch, is_state("thinking")).await;
    v.audio("r1", 400);
    event(&mut ch, is_state("speaking")).await;
    // 400 ms: 24 kHz becomes the speaker's 48 kHz.
    let n = heard(&mut ch).await;
    assert!((19_000..=19_300).contains(&n), "{n}");
    let _ = v.say.send(json!({"type": "response.output_audio_transcript.done", "transcript": "Shall I?"}));
    v.event("response.done");
    event(&mut ch, |m| *m == ServerMsg::Turn { question: true }).await;
    event(&mut ch, is_state("listening")).await;
    ch.stop_tx.send(true).unwrap();
    event(&mut ch, |m| matches!(m, ServerMsg::End { .. })).await;
    let names: Vec<_> = s.lock().unwrap().seen.iter().map(|x| x.0.clone()).collect();
    assert_eq!(names[0], "ListGrokBotAgents");
    assert_eq!(names.len(), 3, "{names:?}");
}

#[tokio::test]
async fn interruption_drops_late_audio() {
    let (v, mut ch, _s) = ready_call().await;
    v.created("r1");
    v.audio("r1", 200);
    event(&mut ch, is_state("speaking")).await;
    heard(&mut ch).await;
    v.event("input_audio_buffer.speech_started");
    event(&mut ch, |m| *m == ServerMsg::Interrupt).await;
    v.audio("r1", 200);
    assert_eq!(heard(&mut ch).await, 0, "late audio of the interrupted reply");
    v.created("r2");
    v.audio("r1", 200);
    assert_eq!(heard(&mut ch).await, 0, "the old reply after a new one began");
    v.audio("r2", 200);
    assert!(heard(&mut ch).await > 9000);
}

#[tokio::test]
async fn interruption_works_after_the_server_finished_sending() {
    let (v, mut ch, _s) = ready_call().await;
    v.created("r1");
    v.audio("r1", 200);
    v.event("response.done");
    event(&mut ch, is_state("listening")).await;
    // The speaker is still playing what has already arrived.
    let playing = Command::Speaker { playing: true, echo_rms: 0.0 };
    ch.cmd_tx.send(playing).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    v.event("input_audio_buffer.speech_started");
    event(&mut ch, |m| *m == ServerMsg::Interrupt).await;
}

#[tokio::test]
async fn button_interrupt_cancels_only_a_running_reply() {
    let (v, mut ch, _s) = ready_call().await;
    ch.cmd_tx.send(Command::Interrupt).await.unwrap();
    event(&mut ch, |m| *m == ServerMsg::Interrupt).await;
    assert!(v.sent("response.cancel").is_empty());
    v.created("r1");
    v.audio("r1", 100);
    event(&mut ch, is_state("speaking")).await;
    ch.cmd_tx.send(Command::Interrupt).await.unwrap();
    v.wait_sent("response.cancel").await;
}

fn asks(name: &str, id: &str) -> Value {
    json!({"type": "response.function_call_arguments.done", "name": name, "call_id": id, "arguments": "{}"})
}

#[tokio::test]
async fn bot_can_end_the_call_after_its_last_words() {
    let (v, mut ch, _s) = ready_call().await;
    v.created("r1");
    let _ = v.say.send(asks("end_the_call", "c1"));
    v.audio("r1", 200);
    v.event("response.done");
    assert!(heard(&mut ch).await > 9000);
    event(&mut ch, |m| matches!(m, ServerMsg::End { reason } if reason == "assistant_end")).await;
    assert!(v.sent("response.create").is_empty());
}

#[tokio::test]
async fn unsupported_tool_gets_an_error_and_a_reply_after_the_current_one() {
    let (v, mut ch, s) = ready_call().await;
    v.created("r1");
    let _ = v.say.send(asks("something_new", "c1"));
    let _ = v.say.send(asks("something_new", "c1"));
    let out = v.wait_sent("conversation.item.create").await;
    assert_eq!(out["item"]["call_id"], "c1");
    assert!(out["item"]["output"].as_str().unwrap().contains("error"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(v.sent("conversation.item.create").len(), 1, "one answer per call id");
    assert!(v.sent("response.create").is_empty(), "the reply is still running");
    v.event("response.done");
    v.wait_sent("response.create").await;
    event(&mut ch, is_state("thinking")).await;
    assert_eq!(count(&s, "VoiceCallHarnessTool"), 0);
}

#[tokio::test]
async fn refusal_before_ready_uses_the_fallback() {
    let refuse = json!({"type": "error", "error": {"code": "nope", "message": "private"}});
    let v = Voice::start(refuse).await;
    let (base, _) = service(&v.url).await;
    let mut ch = call(config(&base, true));
    let m = event(&mut ch, |m| matches!(m, ServerMsg::Error { .. } | ServerMsg::Ready { .. })).await;
    let ServerMsg::Error { message } = m else { panic!("{m:?}") };
    assert!(message.contains("nope") && !message.contains("private"), "{message}");
    let m = event(&mut ch, |m| matches!(m, ServerMsg::Ready { .. })).await;
    assert_eq!(m, ServerMsg::Ready { engine: "mock".into() });
}

#[tokio::test]
async fn missing_sign_in_or_bot_uses_the_fallback() {
    let (base, s) = service("ws://127.0.0.1:1/").await;
    let mut cfg = config(&base, true);
    std::fs::remove_file(cfg.grok_bot.auth_file.as_ref().unwrap()).unwrap();
    let mut ch = call(cfg);
    event(&mut ch, |m| *m == ServerMsg::Ready { engine: "mock".into() }).await;
    assert!(s.lock().unwrap().seen.is_empty());
    cfg = config(&base, true);
    cfg.grok_bot.agent_id = Some("gone".into());
    let mut ch = call(cfg);
    let m = event(&mut ch, |m| matches!(m, ServerMsg::Error { .. })).await;
    assert!(format!("{m:?}").contains("grok-bots"), "{m:?}");
    event(&mut ch, |m| *m == ServerMsg::Ready { engine: "mock".into() }).await;
}

#[tokio::test]
async fn hang_up_while_connecting_is_quick() {
    let v = Voice::start(updated()).await;
    let (base, s) = service(&v.url).await;
    s.lock().unwrap().delay = Duration::from_secs(3);
    let mut ch = call(config(&base, false));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let t = std::time::Instant::now();
    ch.stop_tx.send(true).unwrap();
    event(&mut ch, |m| matches!(m, ServerMsg::End { .. })).await;
    assert!(t.elapsed() < Duration::from_millis(500));
}

#[tokio::test]
async fn odd_events_and_server_close() {
    let (v, mut ch, _s) = ready_call().await;
    let _ = v.say.send(json!("not json"));
    let _ = v.say.send(json!({"no": "type"}));
    let _ = v.say.send(json!({"type": "response.output_audio.delta", "delta": "!!"}));
    let _ = v.say.send(json!({"type": "error", "error": {"code": "small"}}));
    event(&mut ch, |m| matches!(m, ServerMsg::Error { message } if message.contains("small"))).await;
    v.created("r1");
    v.audio("r1", 100);
    event(&mut ch, is_state("speaking")).await;
    v.event("close");
    event(&mut ch, |m| matches!(m, ServerMsg::End { reason } if reason.starts_with("server_close"))).await;
}

#[test]
fn engine_config_is_checked() {
    let parse = dotvoice::config::Config::parse;
    assert!(parse("engine = \"grok_bot\"").is_err());
    assert!(parse("engine = \"grok_bot\"\n[grok_bot]\nauth_file = \"/x\"").is_err());
    assert!(parse("engine = \"grok_bot\"\n[grok_bot]\nauth_file = \"/x\"\nagent_id = \" \"").is_err());
    let ok = "engine = \"grok_bot\"\n[grok_bot]\nauth_file = \"/x\"\nagent_id = \"a\"\n";
    let c = parse(ok).unwrap();
    // The test address must never send a token off this machine.
    for bad in [
        "https://evil.example",
        "http://127.0.0.1:x@evil.example",
        "http://127.0.0.1:80@evil.example/",
        "http://127.0.0.1.evil.example:80",
        "http://127.0.0.1",
        "http://127.0.0.1:8080/path",
        "http://127.0.0.1:8080?q",
        "http://127.0.0.1:8080#f",
    ] {
        assert!(parse(&format!("{ok}upstream = \"{bad}\"")).is_err(), "{bad}");
    }
    assert!(parse(&format!("{ok}upstream = \"http://127.0.0.1:8080\"")).is_ok());
    let keys = dotvoice::bundles::keys_of(&c, dotvoice::config::EngineKind::GrokBot);
    assert!(keys.iter().any(|k| !k.present));
    assert_eq!(
        dotvoice::intents::parse("switch to grok"),
        Some(dotvoice::intents::Intent::SwitchEngine(Some(dotvoice::config::EngineKind::GrokBot)))
    );
}

// ---------------- tools ----------------

const SERVED: &str = "VOICE_CALL_HARNESS_TOOL_OUTCOME_KIND_SERVED";

fn tool_answers(s: &Shared, replies: &[(u16, Value)]) {
    let mut f = s.lock().unwrap();
    f.replies.insert("VoiceCallHarnessTool".into(), replies.to_vec());
}

fn task(id: &str) -> Value {
    json!({"type": "response.function_call_arguments.done", "name": "send_task", "call_id": id,
        "arguments": "{\"request\": \"check the diary\"}"})
}

fn outputs(v: &Voice) -> Vec<String> {
    v.sent("conversation.item.create")
        .iter()
        .map(|x| x["item"]["output"].as_str().unwrap().to_string())
        .collect()
}

async fn owner_spoke(v: &Voice, ch: &mut CallChannels) {
    v.event("input_audio_buffer.speech_started");
    event(ch, is_state("listening")).await;
}

#[tokio::test]
async fn task_goes_to_the_bot_once_and_is_spoken_about() {
    let (v, mut ch, s) = ready_call().await;
    tool_answers(&s, &[(200, json!({"kind": SERVED, "output": {"relay": "accepted"}}))]);
    owner_spoke(&v, &mut ch).await;
    v.created("r1");
    let _ = v.say.send(task("c1"));
    let _ = v.say.send(task("c1"));
    v.wait_sent("conversation.item.create").await;
    assert!(v.sent("response.create").is_empty(), "the reply is still running");
    v.event("response.done");
    v.wait_sent("response.create").await;
    assert_eq!(outputs(&v), [r#"{"relay":"accepted"}"#]);
    let seen = s.lock().unwrap().seen.clone();
    let tools: Vec<_> = seen.iter().filter(|x| x.0 == "VoiceCallHarnessTool").collect();
    assert_eq!(tools.len(), 1);
    let b = &tools[0].2;
    assert_eq!(b["agentId"], "a1");
    assert_eq!(b["name"], "send_task");
    assert_eq!(b["input"]["request"], "check the diary");
    assert!(b["callId"].as_str().unwrap().starts_with("call-"));
    assert_eq!(b["line"]["theyJustTalked"], true);
    assert_eq!(b["line"]["alreadySpokeThisTurn"], false);
}

#[tokio::test]
async fn running_tool_keeps_the_call_open() {
    let (v, mut ch, s) = ready_call().await;
    tool_answers(&s, &[(200, json!({"kind": "served", "output": {"found": 1}}))]);
    s.lock().unwrap().delay = Duration::from_millis(300);
    v.created("r1");
    let _ = v.say.send(asks("search_conversations", "c1"));
    v.event("response.done");
    event(&mut ch, is_state("thinking")).await;
    // After the reply that asked for the tool: still thinking, not listening.
    let m = event(&mut ch, |m| matches!(m, ServerMsg::State { .. })).await;
    assert!(is_state("thinking")(&m), "{m:?}");
    v.wait_sent("response.create").await;
}

#[tokio::test]
async fn lost_task_answer_is_not_repeated() {
    let (v, _ch, s) = ready_call().await;
    // A gateway timeout: the task may well have been taken.
    tool_answers(&s, &[(504, json!({}))]);
    v.created("r1");
    let _ = v.say.send(task("c1"));
    v.wait_sent("conversation.item.create").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(count(&s, "VoiceCallHarnessTool"), 1);
    assert!(outputs(&v)[0].contains("not known whether"), "{:?}", outputs(&v));
}

#[tokio::test]
async fn late_result_after_a_new_turn_is_silent() {
    let (v, mut ch, s) = ready_call().await;
    tool_answers(&s, &[(200, json!({"kind": SERVED, "output": {"found": 1}}))]);
    s.lock().unwrap().delay = Duration::from_millis(200);
    v.created("r1");
    let _ = v.say.send(asks("search_conversations", "c1"));
    event(&mut ch, is_state("thinking")).await;
    owner_spoke(&v, &mut ch).await;
    v.event("response.done");
    v.wait_sent("conversation.item.create").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(outputs(&v), [r#"{"found":1}"#]);
    assert!(v.sent("response.create").is_empty());
}

#[tokio::test]
async fn two_tools_make_one_reply() {
    let (v, _ch, s) = ready_call().await;
    tool_answers(&s, &[(200, json!({"kind": SERVED, "output": {"found": 1}}))]);
    v.created("r1");
    let _ = v.say.send(asks("search_conversations", "c1"));
    let _ = v.say.send(asks("recall_text_messages", "c2"));
    for _ in 0..100 {
        if outputs(&v).len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    v.event("response.done");
    v.wait_sent("response.create").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(outputs(&v), [r#"{"found":1}"#, r#"{"found":1}"#]);
    assert_eq!(v.sent("response.create").len(), 1);
}

#[tokio::test]
async fn silent_refused_and_oversized_results() {
    let big = "x".repeat(200 * 1024);
    for (reply, want, speaks) in [
        (json!({"kind": SERVED, "output": {"plan": "silent"}}), "silent", false),
        (json!({"kind": "OTHER"}), "not available", true),
        (json!({"kind": SERVED, "output": big}), "too long", true),
    ] {
        let (v, _ch, s) = ready_call().await;
        tool_answers(&s, &[(200, reply)]);
        v.created("r1");
        let _ = v.say.send(asks("recall_text_messages", "c1"));
        v.wait_sent("conversation.item.create").await;
        v.event("response.done");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(outputs(&v)[0].contains(want), "{want}");
        assert_eq!(!v.sent("response.create").is_empty(), speaks, "{want}");
    }
}

#[tokio::test]
async fn hang_up_does_not_lose_a_task() {
    let (v, ch, s) = ready_call().await;
    tool_answers(&s, &[(200, json!({"kind": SERVED, "output": {"relay": "accepted"}}))]);
    v.created("r1");
    let _ = v.say.send(task("c1"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    ch.stop_tx.send(true).unwrap();
    drop(ch);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(count(&s, "VoiceCallHarnessTool"), 1);
}

#[tokio::test]
async fn trial_call_goes_through_the_engine() {
    let v = Voice::start(updated()).await;
    let (base, _) = service(&v.url).await;
    let cfg = config(&base, false);
    let phrase = dotvoice::dsp::tone(440.0, 300, 16_000, 0.3);
    let (quiet, limit) = (Duration::from_millis(300), Duration::from_secs(5));
    let bot = async {
        v.wait_sent("input_audio_buffer.append").await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        v.created("r1");
        v.audio("r1", 200);
        v.event("response.done");
    };
    let (t, ()) = tokio::join!(dotvoice::grok::trial::run(cfg, &phrase, quiet, limit), bot);
    let t = t.unwrap();
    assert!(t.reply.len() > 9000);
    assert!(t.first_audio_ms.unwrap() > 50);
    assert_eq!(t.ended, None);
}

// ---------------- finished work ----------------

fn row(seq: i64, channel: &str, text: &str) -> Value {
    let body = json!({"kind": "send-message", "message": {"type": "text", "content": text, "channel": channel}});
    json!({"seq": seq.to_string(), "entryId": format!("e{seq}"),
        "body": base64::engine::general_purpose::STANDARD.encode(body.to_string())})
}

fn chat(s: &Shared, rows: Vec<Value>) {
    let mut f = s.lock().unwrap();
    let v = vec![(200, json!({"generation": 1, "entries": rows}))];
    f.replies.insert("ListGrokBotTranscriptEntries".into(), v);
}

/// A call that has given out a task; returns the channel of its results.
async fn call_with_task() -> (Voice, CallChannels, Shared, String) {
    let (v, ch, s) = ready_call().await;
    tool_answers(&s, &[(200, json!({"kind": SERVED, "output": {"relay": "accepted"}}))]);
    chat(&s, vec![]);
    v.created("r1");
    let _ = v.say.send(task("c1"));
    v.wait_sent("conversation.item.create").await;
    v.event("response.done");
    let seen = s.lock().unwrap().seen.clone();
    let t = seen.iter().find(|x| x.0 == "VoiceCallHarnessTool").unwrap();
    let channel = format!("voice:{}", t.2["callId"].as_str().unwrap());
    (v, ch, s, channel)
}

#[tokio::test]
async fn result_is_spoken_once_and_only_for_this_call() {
    let (v, _ch, s, mine) = call_with_task().await;
    chat(
        &s,
        vec![
            json!({"seq": 9, "entryId": "bad", "body": "%%%"}),
            row(3, &mine, "Eleven days."),
            row(2, "voice:call-other", "Not yours."),
            row(1, "", "Private chat."),
        ],
    );
    let u = v.wait_sent("async_update.add").await;
    assert_eq!(v.sent("async_update.add").len(), 1);
    assert_eq!(u["async_update"]["topic"], "work_landed");
    let said = |u: &Value| u["async_update"]["payload"][0]["message"]["content"].clone();
    assert_eq!(said(&u), "Eleven days.");
    // The chat moves on: the old result is still in it, a new one follows.
    chat(&s, vec![row(3, &mine, "Eleven days."), row(4, &mine, "One more thing.")]);
    for _ in 0..450 {
        if v.sent("async_update.add").len() > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let all: Vec<_> = v.sent("async_update.add").iter().map(said).collect();
    assert_eq!(all, ["Eleven days.", "One more thing."]);
    let seen = s.lock().unwrap().seen.clone();
    let q = seen.iter().find(|x| x.0 == "ListGrokBotTranscriptEntries").unwrap();
    assert_eq!(q.2["agentId"], "a1");
    assert_eq!(q.2["sessionId"], "s1");
    assert_eq!(q.2["limit"], 1);
}

#[tokio::test]
async fn chat_is_read_only_after_a_task_and_only_during_the_call() {
    let (v, _ch, s) = ready_call().await;
    v.created("r1");
    v.event("response.done");
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert_eq!(count(&s, "ListGrokBotTranscriptEntries"), 0);
    let (_v, mut ch, s, _) = call_with_task().await;
    ch.stop_tx.send(true).unwrap();
    event(&mut ch, |m| matches!(m, ServerMsg::End { .. })).await;
    let n = count(&s, "ListGrokBotTranscriptEntries");
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert_eq!(count(&s, "ListGrokBotTranscriptEntries"), n);
}

#[tokio::test]
async fn half_written_result_is_spoken_when_finished() {
    let (v, _ch, s, mine) = call_with_task().await;
    let body = json!({"kind": "send-message", "isStreaming": true,
        "message": {"type": "text", "content": "Ele", "channel": mine}});
    let body = base64::engine::general_purpose::STANDARD.encode(body.to_string());
    chat(&s, vec![json!({"seq": 3, "entryId": "e3", "body": body})]);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(v.sent("async_update.add").is_empty());
    let mut done = row(3, &mine, "Eleven days.");
    done["updatedSeq"] = "5".into();
    chat(&s, vec![done]);
    for _ in 0..450 {
        if !v.sent("async_update.add").is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the finished result never came");
}

#[tokio::test]
async fn a_failed_look_is_not_the_end_of_it() {
    let (v, _ch, s, mine) = call_with_task().await;
    let ok = json!({"generation": 1, "entries": [row(3, &mine, "Done.")]});
    let replies = vec![(503, json!({})), (200, ok)];
    let key = "ListGrokBotTranscriptEntries".to_string();
    s.lock().unwrap().replies.insert(key, replies);
    for _ in 0..500 {
        if !v.sent("async_update.add").is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the result never came");
}

async fn next_state(ch: &mut CallChannels) -> String {
    match event(ch, |m| matches!(m, ServerMsg::State { .. })).await {
        ServerMsg::State { state } => state,
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn call_stays_open_until_the_result_is_told() {
    let (v, mut ch, s, mine) = call_with_task().await;
    v.wait_sent("response.create").await;
    while ch.evt_rx.try_recv().is_ok() {}
    // "I'll check": the reply ends, the task is still running.
    v.created("r2");
    v.audio("r2", 100);
    v.event("response.done");
    event(&mut ch, is_state("speaking")).await;
    assert_eq!(next_state(&mut ch).await, "thinking");
    // Talking meanwhile does not let the call close either.
    v.event("input_audio_buffer.speech_started");
    assert_eq!(next_state(&mut ch).await, "thinking");
    chat(&s, vec![row(3, &mine, "Eleven days.")]);
    v.wait_sent("async_update.add").await;
    v.created("r3");
    v.audio("r3", 100);
    v.event("response.done");
    event(&mut ch, is_state("speaking")).await;
    assert_eq!(next_state(&mut ch).await, "listening");
}

#[tokio::test]
async fn call_is_let_go_after_a_minute_without_a_result() {
    let (v, mut ch, _s, _) = call_with_task().await;
    v.wait_sent("response.create").await;
    v.created("r2");
    v.audio("r2", 100);
    v.event("response.done");
    event(&mut ch, is_state("speaking")).await;
    assert_eq!(next_state(&mut ch).await, "thinking");
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(50)).await;
    tokio::time::resume();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(ch.evt_rx.try_recv().is_err(), "let go too early");
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(11)).await;
    tokio::time::resume();
    assert_eq!(next_state(&mut ch).await, "listening");
}

#[tokio::test]
async fn voice_and_language_of_the_call_win() {
    let v = Voice::start(updated()).await;
    let (base, _) = service(&v.url).await;
    let mut cfg = config(&base, false);
    cfg.grok_bot.voice = Some("ara".into());
    cfg.grok_bot.language = Some("de".into());
    let (io, _ch) = engine::channels();
    let mut params = CallParams::new(Runtime::in_memory(cfg), "t");
    params.voice = Some("sal".into());
    params.language = Some("en-GB".into());
    engine::spawn(params, io);
    let up = v.wait_sent("session.update").await;
    assert_eq!(up["session"]["voice"], "sal");
    assert_eq!(up["session"]["audio"]["input"]["transcription"]["language_hint"], "en");
}

#[tokio::test]
async fn result_finished_under_the_same_number_is_spoken() {
    let (v, _ch, s, mine) = call_with_task().await;
    let body = json!({"kind": "send-message", "isStreaming": true,
        "message": {"type": "text", "content": "Ele", "channel": mine}});
    let body = base64::engine::general_purpose::STANDARD.encode(body.to_string());
    chat(&s, vec![json!({"seq": 3, "entryId": "e3", "body": body})]);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(v.sent("async_update.add").is_empty());
    chat(&s, vec![row(3, &mine, "Eleven days.")]);
    for _ in 0..450 {
        if !v.sent("async_update.add").is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the finished result never came");
}

#[tokio::test]
async fn language_in_the_section_is_cut_to_two_letters() {
    let v = Voice::start(updated()).await;
    let (base, _) = service(&v.url).await;
    let mut cfg = config(&base, false);
    cfg.grok_bot.language = Some("en-GB".into());
    let _ch = call(cfg);
    let up = v.wait_sent("session.update").await;
    assert_eq!(up["session"]["audio"]["input"]["transcription"]["language_hint"], "en");
}
