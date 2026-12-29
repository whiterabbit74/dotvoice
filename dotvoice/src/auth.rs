//! Доступ к аккаунту ChatGPT по подписке.
//!
//! Два источника, оба — файлы владельца аккаунта:
//! - `web`: web-session.json (формат как у Alisa: access_token, expires,
//!   account_id, cookies{name:value}, user_agent). Обновляется через
//!   GET https://chatgpt.com/api/auth/session с cookie session-token.
//! - `codex`: ~/.codex/auth.json официального Codex CLI (как у codex-voice).
//!   access_token живёт ~10 дней; обновляем его по refresh_token так же, как
//!   сам Codex CLI (POST auth.openai.com/oauth/token), и пишем файл обратно.
//!   refresh_token одноразовый: у колонки должна быть своя сессия
//!   (`tools/chatgpt-login.sh`), а не копия файла с компьютера, иначе колонка
//!   и Codex CLI выбивают друг друга.
//!
//! Файлы секретные: права 0600, в логи не печатаются.

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CHATGPT: &str = "https://chatgpt.com";
/// Как у Alisa: токен считается свежим, если живёт ещё 90 секунд.
const FRESH_MARGIN_S: i64 = 90;
/// Обмен refresh_token на новые токены, как у Codex CLI.
pub const CODEX_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
/// Codex-токен обновляем заранее, за 2 дня до конца: колонка может молчать
/// неделями, а звонок не должен ждать обновления.
const CODEX_REFRESH_AHEAD_S: i64 = 2 * 24 * 3600;
/// Одно обновление за раз: два запроса с одним refresh_token — это «reused»,
/// и OpenAI может закрыть всю сессию.
static REFRESH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    Web,
    Codex,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebSession {
    pub access_token: String,
    #[serde(default)]
    pub expires: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub cookies: BTreeMap<String, String>,
    #[serde(default)]
    pub user_agent: Option<String>,
}

#[derive(Debug, Deserialize)]
struct CodexFile {
    #[serde(default)]
    auth_mode: Option<String>,
    tokens: Option<CodexTokens>,
}

#[derive(Debug, Deserialize)]
struct CodexTokens {
    access_token: String,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct CodexRefreshResponse {
    access_token: Option<String>,
    id_token: Option<String>,
    refresh_token: Option<String>,
}

/// То, что нужно сигналингу.
#[derive(Clone)]
pub struct Auth {
    pub kind: AuthKind,
    pub access_token: String,
    pub account_id: Option<String>,
    pub cookies: BTreeMap<String, String>,
    pub user_agent: String,
    refresh_token: Option<String>,
    path: PathBuf,
}

/// Без токенов и cookie: Debug не должен уносить секреты в лог.
impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Auth")
            .field("kind", &self.kind)
            .field("path", &self.path)
            .field("seconds_left", &self.seconds_left())
            .finish_non_exhaustive()
    }
}

/// UA по умолчанию, если в файле его нет. Лучше всегда брать UA того браузера,
/// где снята сессия: cf_clearance привязан к нему.
const DEFAULT_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";
/// Как у codex-voice (src/auth.rs): originator Codex Desktop.
const CODEX_UA: &str = "Codex Desktop/26.429.30905 (Mac OS 15.5.0; arm64)";

impl Auth {
    pub fn load(kind: AuthKind, path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path).with_context(|| {
            crate::tr!(
                "не читается файл доступа {}",
                "cannot read the access file {}",
                path.display()
            )
        })?;
        match kind {
            AuthKind::Web => {
                let s: WebSession = serde_json::from_str(&raw).context(crate::trs!(
                    "web-session.json: не JSON нужного вида",
                    "web-session.json: not JSON of the expected shape"
                ))?;
                if s.access_token.is_empty() {
                    bail!(crate::tr!(
                        "web-session.json: пустой access_token",
                        "web-session.json: empty access_token"
                    ));
                }
                Ok(Self {
                    kind,
                    access_token: s.access_token,
                    account_id: s.account_id,
                    cookies: s.cookies,
                    user_agent: s.user_agent.unwrap_or_else(|| DEFAULT_UA.into()),
                    refresh_token: None,
                    path: path.into(),
                })
            }
            AuthKind::Codex => {
                let f: CodexFile = serde_json::from_str(&raw).context(crate::trs!(
                    "auth.json: не JSON нужного вида",
                    "auth.json: not JSON of the expected shape"
                ))?;
                if let Some(mode) = &f.auth_mode
                    && mode != "chatgpt"
                {
                    bail!(crate::tr!(
                        "auth.json: auth_mode={mode}, нужен вход через ChatGPT (codex login)",
                        "auth.json: auth_mode={mode}, sign-in through ChatGPT is needed (codex login)"
                    ));
                }
                let t = f.tokens.ok_or_else(|| {
                    anyhow!(crate::tr!("auth.json: нет tokens", "auth.json: no tokens"))
                })?;
                Ok(Self {
                    kind,
                    access_token: t.access_token,
                    account_id: t.account_id,
                    cookies: BTreeMap::new(),
                    user_agent: CODEX_UA.into(),
                    refresh_token: t.refresh_token.filter(|r| !r.is_empty()),
                    path: path.into(),
                })
            }
        }
    }

    /// Секунды до истечения access_token или None, если exp не читается.
    pub fn seconds_left(&self) -> Option<i64> {
        jwt_exp(&self.access_token).map(|exp| exp - now())
    }

    pub fn is_fresh(&self) -> bool {
        self.seconds_left().is_some_and(|s| s > FRESH_MARGIN_S)
    }

    /// Пора обновить: токен истёк, а у codex с refresh_token — ещё и заранее.
    pub fn wants_refresh(&self) -> bool {
        if !self.is_fresh() {
            return true;
        }
        self.kind == AuthKind::Codex
            && self.refresh_token.is_some()
            && self
                .seconds_left()
                .is_some_and(|s| s < CODEX_REFRESH_AHEAD_S)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn cookie_header(&self) -> Option<String> {
        if self.cookies.is_empty() {
            return None;
        }
        Some(
            self.cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    /// Обновить access_token: веб-сессию через /api/auth/session, codex — по
    /// refresh_token. Новые значения пишутся в тот же файл (0600).
    pub async fn refresh(&mut self, http: &reqwest::Client) -> Result<()> {
        let _guard = REFRESH_LOCK.lock().await;
        // Пока ждали замок, файл мог обновить другой звонок или фоновая задача.
        if let Ok(cur) = Self::load(self.kind, &self.path)
            && cur.access_token != self.access_token
            && !cur.wants_refresh()
        {
            *self = cur;
            return Ok(());
        }
        match self.kind {
            AuthKind::Codex => self.refresh_codex(http, CODEX_TOKEN_URL).await,
            AuthKind::Web => self.refresh_web(http).await,
        }
    }

    async fn refresh_codex(&mut self, http: &reqwest::Client, url: &str) -> Result<()> {
        let rt = self.refresh_token.clone().ok_or_else(|| {
            anyhow!(crate::tr!(
                "в auth.json нет refresh_token: войдите заново (tools/chatgpt-login.sh)",
                "auth.json has no refresh_token: sign in again (tools/chatgpt-login.sh)"
            ))
        })?;
        let resp = http
            .post(url)
            .json(&serde_json::json!({
                "client_id": CODEX_CLIENT_ID,
                "grant_type": "refresh_token",
                "refresh_token": rt,
                "scope": "openid profile email",
            }))
            .send()
            .await
            .context(crate::trs!(
                "запрос обновления токена ChatGPT",
                "ChatGPT token refresh request"
            ))?;
        let status = resp.status();
        if !status.is_success() {
            // В лог только код ошибки: тело не печатаем.
            let body: serde_json::Value = resp.json().await.unwrap_or_default();
            let code = body
                .pointer("/error/code")
                .or_else(|| body.get("error"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            bail!(crate::tr!(
                "сессия ChatGPT не обновилась (HTTP {status} {code}): войдите заново (tools/chatgpt-login.sh)",
                "the ChatGPT session did not refresh (HTTP {status} {code}): sign in again (tools/chatgpt-login.sh)"
            ));
        }
        let r: CodexRefreshResponse = resp.json().await.context(crate::trs!(
            "ответ обновления токена не JSON",
            "the token refresh response is not JSON"
        ))?;
        let access = r.access_token.filter(|s| !s.is_empty()).ok_or_else(|| {
            anyhow!(crate::tr!(
                "в ответе обновления нет access_token",
                "the refresh response has no access_token"
            ))
        })?;
        // Файл Codex CLI переписываем бережно: чужие поля остаются как были.
        let raw = std::fs::read_to_string(&self.path)
            .with_context(|| crate::tr!("не читается {}", "cannot read {}", self.path.display()))?;
        let mut file: serde_json::Value = serde_json::from_str(&raw)
            .context(crate::trs!("auth.json: не JSON", "auth.json: not JSON"))?;
        let tokens = file
            .get_mut("tokens")
            .and_then(|t| t.as_object_mut())
            .ok_or_else(|| anyhow!(crate::tr!("auth.json: нет tokens", "auth.json: no tokens")))?;
        tokens.insert("access_token".into(), access.clone().into());
        if let Some(id) = r.id_token.filter(|s| !s.is_empty()) {
            tokens.insert("id_token".into(), id.into());
        }
        if let Some(new_rt) = r.refresh_token.filter(|s| !s.is_empty()) {
            tokens.insert("refresh_token".into(), new_rt.clone().into());
            self.refresh_token = Some(new_rt);
        }
        if let Some(obj) = file.as_object_mut() {
            obj.insert(
                "last_refresh".into(),
                jiff::Timestamp::now().to_string().into(),
            );
        }
        let tmp = self.path.with_extension("json.new");
        write_private(&tmp, serde_json::to_vec_pretty(&file)?.as_slice())?;
        std::fs::rename(&tmp, &self.path)?;
        self.access_token = access;
        Ok(())
    }

    async fn refresh_web(&mut self, http: &reqwest::Client) -> Result<()> {
        let mut req = http
            .get(format!("{CHATGPT}/api/auth/session"))
            .header("User-Agent", &self.user_agent)
            .header("Accept", "application/json")
            .header("Referer", format!("{CHATGPT}/"));
        if let Some(c) = self.cookie_header() {
            req = req.header("Cookie", c);
        }
        let resp = req.send().await.context(crate::trs!(
            "запрос /api/auth/session",
            "/api/auth/session request"
        ))?;
        if resp.headers().contains_key("cf-mitigated") {
            bail!(crate::tr!(
                "Cloudflare challenge на /api/auth/session: снимите сессию заново в браузере",
                "Cloudflare challenge on /api/auth/session: capture the session again in the browser"
            ));
        }
        // Ротация cookie session-token: сохраняем новые значения.
        let mut rotated = BTreeMap::new();
        for v in resp.headers().get_all("set-cookie") {
            if let Ok(s) = v.to_str()
                && let Some((name, rest)) = s.split_once('=')
            {
                let value = rest.split(';').next().unwrap_or("").to_string();
                if name.contains("session-token") || name == "oai-did" || name == "cf_clearance" {
                    rotated.insert(name.trim().to_string(), value);
                }
            }
        }
        let status = resp.status();
        let body: serde_json::Value = resp.json().await.context(crate::trs!(
            "ответ /api/auth/session не JSON",
            "the /api/auth/session response is not JSON"
        ))?;
        let token = body
            .get("accessToken")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow!(crate::tr!(
                    "сессия не обновилась (HTTP {status}): нужен вход заново",
                    "the session did not refresh (HTTP {status}): sign in again"
                ))
            })?;
        self.access_token = token.to_string();
        if rotated.keys().any(|k| k.contains("session-token")) {
            self.cookies.retain(|k, _| !k.contains("session-token"));
        }
        for (k, v) in rotated {
            if v.is_empty() {
                self.cookies.remove(&k);
            } else {
                self.cookies.insert(k, v);
            }
        }
        self.save(body.get("expires").and_then(|v| v.as_str()))?;
        Ok(())
    }

    fn save(&self, expires: Option<&str>) -> Result<()> {
        let s = WebSession {
            access_token: self.access_token.clone(),
            expires: expires.map(str::to_string),
            account_id: self.account_id.clone(),
            cookies: self.cookies.clone(),
            user_agent: Some(self.user_agent.clone()),
        };
        let tmp = self.path.with_extension("json.new");
        write_private(&tmp, serde_json::to_vec(&s)?.as_slice())?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

/// Фоновая проверка: обновить токен, если пора. Возвращает, сколько он живёт.
pub async fn refresh_if_needed(
    kind: AuthKind,
    path: &Path,
    http: &reqwest::Client,
) -> Result<Option<i64>> {
    let mut a = Auth::load(kind, path)?;
    if a.wants_refresh() {
        a.refresh(http).await?;
    }
    Ok(a.seconds_left())
}

pub(crate) fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    use std::os::unix::fs::OpenOptionsExt;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    o.mode(0o600);
    let mut f = o.open(path)?;
    f.write_all(data)?;
    f.sync_all()?;
    Ok(())
}

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Поле exp из JWT без проверки подписи.
pub fn jwt_exp(token: &str) -> Option<i64> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    v.get("exp")?.as_i64()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_jwt(exp: i64) -> String {
        let p =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{exp}}}"#));
        format!("aaa.{p}.sig")
    }

    #[test]
    fn exp_parsed() {
        assert_eq!(jwt_exp(&fake_jwt(123)), Some(123));
        assert_eq!(jwt_exp("garbage"), None);
    }

    #[test]
    fn load_web_and_codex() {
        let dir = std::env::temp_dir().join(format!("dotvoice-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let web = dir.join("web.json");
        std::fs::write(
            &web,
            format!(
                r#"{{"access_token":"{}","cookies":{{"__Secure-next-auth.session-token":"x","oai-did":"d"}},"user_agent":"UA"}}"#,
                fake_jwt(now() + 3600)
            ),
        )
        .unwrap();
        let a = Auth::load(AuthKind::Web, &web).unwrap();
        assert!(a.is_fresh());
        assert_eq!(a.user_agent, "UA");
        assert!(a.cookie_header().unwrap().contains("oai-did=d"));

        let codex = dir.join("auth.json");
        std::fs::write(
            &codex,
            format!(
                r#"{{"auth_mode":"chatgpt","tokens":{{"access_token":"{}","account_id":"acc"}}}}"#,
                fake_jwt(now() - 10)
            ),
        )
        .unwrap();
        let c = Auth::load(AuthKind::Codex, &codex).unwrap();
        assert!(!c.is_fresh());
        assert_eq!(c.account_id.as_deref(), Some("acc"));
        std::fs::remove_dir_all(&dir).ok();
    }

    async fn token_server(
        reply: (u16, serde_json::Value),
    ) -> (String, tokio::task::JoinHandle<()>) {
        use axum::{Json, Router, http::StatusCode, routing::post};
        let reply = std::sync::Arc::new(reply);
        let app = Router::new().route(
            "/oauth/token",
            post(move |Json(body): Json<serde_json::Value>| {
                let reply = reply.clone();
                async move {
                    assert_eq!(body["grant_type"], "refresh_token");
                    assert_eq!(body["client_id"], CODEX_CLIENT_ID);
                    assert_eq!(body["refresh_token"], "rt-old");
                    (
                        StatusCode::from_u16(reply.0).unwrap(),
                        Json(reply.1.clone()),
                    )
                }
            }),
        );
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/oauth/token", l.local_addr().unwrap());
        (
            url,
            tokio::spawn(async move { axum::serve(l, app).await.unwrap() }),
        )
    }

    fn codex_file(dir: &Path, exp: i64) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let f = dir.join("auth.json");
        std::fs::write(
            &f,
            format!(
                r#"{{"OPENAI_API_KEY":null,"auth_mode":"chatgpt","last_refresh":"2026-01-01T00:00:00Z","extra":7,
                "tokens":{{"access_token":"{}","id_token":"id-old","refresh_token":"rt-old","account_id":"acc"}}}}"#,
                fake_jwt(exp)
            ),
        )
        .unwrap();
        f
    }

    #[tokio::test]
    async fn codex_refresh_ahead_and_file_rewritten() {
        let dir = std::env::temp_dir().join(format!("dotvoice-codex-{}", std::process::id()));
        // Живёт ещё сутки: свежий, но пора обновить заранее.
        let f = codex_file(&dir, now() + 24 * 3600);
        let mut a = Auth::load(AuthKind::Codex, &f).unwrap();
        assert!(a.is_fresh() && a.wants_refresh());
        let new_at = fake_jwt(now() + 10 * 24 * 3600);
        let (url, srv) = token_server((
            200,
            serde_json::json!({"access_token": new_at, "id_token": "id-new", "refresh_token": "rt-new"}),
        ))
        .await;
        a.refresh_codex(&reqwest::Client::new(), &url)
            .await
            .unwrap();
        srv.abort();
        assert!(!a.wants_refresh());
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(v["tokens"]["access_token"], new_at.as_str());
        assert_eq!(v["tokens"]["refresh_token"], "rt-new");
        assert_eq!(v["tokens"]["id_token"], "id-new");
        assert_eq!(v["tokens"]["account_id"], "acc");
        assert_eq!(v["extra"], 7);
        assert_ne!(v["last_refresh"], "2026-01-01T00:00:00Z");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn codex_refresh_error_names_code_not_token() {
        let dir = std::env::temp_dir().join(format!("dotvoice-codex-err-{}", std::process::id()));
        let f = codex_file(&dir, now() - 10);
        let mut a = Auth::load(AuthKind::Codex, &f).unwrap();
        let (url, srv) = token_server((
            401,
            serde_json::json!({"error": {"code": "refresh_token_reused"}}),
        ))
        .await;
        let e = a
            .refresh_codex(&reqwest::Client::new(), &url)
            .await
            .unwrap_err()
            .to_string();
        srv.abort();
        assert!(e.contains("refresh_token_reused"), "{e}");
        assert!(!e.contains("rt-old"), "{e}");
        assert!(!format!("{a:?}").contains("rt-old"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn web_session_refreshes_only_when_stale() {
        let dir = std::env::temp_dir().join(format!("dotvoice-web-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let web = dir.join("web.json");
        std::fs::write(
            &web,
            format!(r#"{{"access_token":"{}"}}"#, fake_jwt(now() + 3600)),
        )
        .unwrap();
        assert!(!Auth::load(AuthKind::Web, &web).unwrap().wants_refresh());
        std::fs::remove_dir_all(&dir).ok();
    }
}
