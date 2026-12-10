//! Spotify на колонке: приёмник Spotify Connect (Soloist или librespot -> fifo
//! -> Media) и управление воспроизведением через Spotify Web API.
//!
//! Звук идёт по общей схеме fifo из `airplay.rs` (s16le 44.1 кГц стерео ->
//! моно 48 кГц -> Media). При одновременной работе AirPlay и Spotify играет
//! источник, начавший позже.

use crate::airplay::{ChildSpec, FifoSource, LineCallback, TickCallback, run_fifo};
use crate::config::{SpotifyBackend, SpotifySection, secret_opt};
use crate::media::{Media, norm};
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use reqwest::Method;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify};

/// Связь между Web API и фоновым приёмником (перезапуск и снятие заглушки fifo).
#[derive(Clone, Default)]
pub struct SpotifyControl {
    pub restart: Arc<Notify>,
    pub unmute: Arc<AtomicBool>,
}

/// Результат поиска в Spotify Web API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub uri: String,
    pub is_track: bool,
    pub title: String,
}

/// Результат запуска музыки.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayOutcome {
    Started(String),
    NotFound,
    Unavailable,
}

/// Результат команды resume (нужен активный/доступный device_id).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlOutcome {
    Ok,
    Unavailable,
}

/// Текущий трек из GET /v1/me/player/currently-playing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowTrack {
    pub title: String,
    pub artist: String,
    pub is_playing: bool,
}

struct TokenState {
    access_token: Option<String>,
    expires_at: Option<Instant>,
    refresh_token: String,
}

/// Клиент Spotify Web API: OAuth refresh token -> кэшированный access token,
/// поиск, выбор устройства и управление воспроизведением.
pub struct SpotifyClient {
    http: reqwest::Client,
    accounts_url: String,
    api_base: String,
    device_name: String,
    client_id: String,
    client_secret: String,
    token: Mutex<TokenState>,
    ctrl: SpotifyControl,
    retry_delay: Duration,
    /// История прослушанного (подключает Runtime).
    history: std::sync::OnceLock<Arc<crate::music_lib::MusicLib>>,
}

impl SpotifyClient {
    /// Собрать клиент из секции конфига и переменных окружения (dotvoice.env).
    /// Возвращает Ok(None), если секция выключена или не заданы OAuth-переменные.
    pub fn from_config(cfg: &SpotifySection, ctrl: SpotifyControl) -> Result<Option<Arc<Self>>> {
        if !cfg.enabled {
            return Ok(None);
        }
        let cid = secret_opt(&cfg.client_id_env);
        let csec = secret_opt(&cfg.client_secret_env);
        let rtok = secret_opt(&cfg.refresh_token_env);
        let (Some(client_id), Some(client_secret), Some(refresh_token)) = (cid, csec, rtok) else {
            tracing::warn!(
                "{}",
                crate::tr!(
                    "Spotify Web API: не заданы {}, {} или {} — голосовое управление выключено, приёмник с телефона работает",
                    "Spotify Web API: {}, {} or {} is not set — voice control is off, the receiver for the phone works",
                    cfg.client_id_env,
                    cfg.client_secret_env,
                    cfg.refresh_token_env
                )
            );
            return Ok(None);
        };
        Ok(Some(Arc::new(Self::new(
            cfg,
            client_id,
            client_secret,
            refresh_token,
            ctrl,
        )?)))
    }

    /// Конструктор с явными учётными данными (удобно для тестов).
    pub fn new(
        cfg: &SpotifySection,
        client_id: String,
        client_secret: String,
        refresh_token: String,
        ctrl: SpotifyControl,
    ) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            .user_agent("dotvoice/0.1")
            .build()
            .context("spotify http client")?;
        Ok(Self {
            http,
            accounts_url: cfg.accounts_url.trim_end_matches('/').to_string(),
            api_base: cfg.api_base.trim_end_matches('/').to_string(),
            device_name: cfg.name.clone(),
            client_id,
            client_secret,
            token: Mutex::new(TokenState {
                access_token: None,
                expires_at: None,
                refresh_token,
            }),
            ctrl,
            retry_delay: Duration::from_secs(3),
            history: std::sync::OnceLock::new(),
        })
    }

    /// Подключить историю прослушанного.
    pub fn set_history(&self, lib: Arc<crate::music_lib::MusicLib>) {
        let _ = self.history.set(lib);
    }

    fn remember(&self, item: Option<crate::music_lib::Item>, source: &str) {
        if let (Some(h), Some(it)) = (self.history.get(), item) {
            h.record(it, source, crate::clock::now_ms() / 1000);
        }
    }

    /// Задержка перед повторной проверкой устройства после перезапуска (для тестов).
    pub fn with_retry_delay(mut self, delay: Duration) -> Self {
        self.retry_delay = delay;
        self
    }

    /// Получить актуальный access token (из кэша или обменять refresh_token).
    async fn access_token(&self, force_refresh: bool) -> Result<String> {
        let mut st = self.token.lock().await;
        if !force_refresh
            && let (Some(tok), Some(exp)) = (&st.access_token, st.expires_at)
            && Instant::now() < exp
        {
            return Ok(tok.clone());
        }
        let creds = base64::engine::general_purpose::STANDARD
            .encode(format!("{}:{}", self.client_id, self.client_secret));
        let url = format!("{}/api/token", self.accounts_url);
        let resp = self
            .http
            .post(&url)
            .header("Authorization", format!("Basic {creds}"))
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", st.refresh_token.as_str()),
            ])
            .send()
            .await
            .context("spotify token request")?;
        let status = resp.status();
        if !status.is_success() {
            bail!("spotify token HTTP {}", status.as_u16());
        }
        let v: Value = resp.json().await.context("spotify token json")?;
        let tok = v
            .get("access_token")
            .and_then(|x| x.as_str())
            .filter(|x| !x.is_empty())
            .ok_or_else(|| {
                anyhow!(crate::tr!(
                    "spotify token: нет access_token",
                    "spotify token: no access_token"
                ))
            })?
            .to_string();
        let expires_in = v.get("expires_in").and_then(|x| x.as_u64()).unwrap_or(3600);
        // Обновляем заранее (за 60 с до истечения); для коротких TTL в тестах — половина.
        let margin = if expires_in > 120 { 60 } else { expires_in / 2 };
        let ttl = expires_in.saturating_sub(margin).max(1);
        if let Some(new_rt) = v
            .get("refresh_token")
            .and_then(|x| x.as_str())
            .filter(|x| !x.is_empty())
        {
            st.refresh_token = new_rt.to_string();
        }
        st.access_token = Some(tok.clone());
        st.expires_at = Some(Instant::now() + Duration::from_secs(ttl));
        Ok(tok)
    }

    async fn send_once(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
        token: &str,
    ) -> Result<reqwest::Response> {
        let url = format!("{}{}", self.api_base, path);
        let mut req = self.http.request(method.clone(), &url).bearer_auth(token);
        if !query.is_empty() {
            req = req.query(query);
        }
        if let Some(b) = body {
            req = req.json(b);
        } else if matches!(method, Method::PUT | Method::POST) {
            // Spotify Web API требует Content-Length: 0 для PUT/POST без тела.
            req = req.body("");
        }
        req.send().await.with_context(|| format!("spotify {path}"))
    }

    /// Выполнить запрос к Web API; при 401 один раз обновить access token и повторить.
    async fn api_request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<reqwest::Response> {
        let tok = self.access_token(false).await?;
        let resp = self
            .send_once(method.clone(), path, query, body, &tok)
            .await?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            tracing::info!(
                "{}",
                crate::tr!(
                    "Spotify: access token истёк (401), обновляю",
                    "Spotify: access token expired (401), refreshing"
                )
            );
            let tok = self.access_token(true).await?;
            return self.send_once(method, path, query, body, &tok).await;
        }
        Ok(resp)
    }

    /// Поиск в Spotify (limit = 5, в пределах лимита 10 для Development Mode 2026).
    pub async fn search(&self, query: &str, media_type: Option<&str>) -> Result<Option<SearchHit>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(None);
        }
        let kind = match media_type {
            Some("track") => "track",
            Some("artist") => "artist",
            Some("album") => "album",
            Some("playlist") => "playlist",
            _ => "artist,track,album,playlist",
        };
        let resp = self
            .api_request(
                Method::GET,
                "/search",
                &[("q", q), ("type", kind), ("limit", "5")],
                None,
            )
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("spotify search HTTP {}", status.as_u16());
        }
        let v: Value = resp.json().await.context("spotify search json")?;
        Ok(pick_search_hit(&v, q, media_type))
    }

    /// Поиск для страницы «Музыка»: списком, по 10 на тип (лимит Development Mode).
    pub async fn search_items(
        &self,
        query: &str,
        kind: Option<&str>,
    ) -> Result<Vec<crate::music_lib::Item>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(vec![]);
        }
        let types = match kind {
            Some(k @ ("track" | "album" | "artist" | "playlist")) => k,
            _ => "track,artist,album,playlist",
        };
        let resp = self
            .api_request(
                Method::GET,
                "/search",
                &[("q", q), ("type", types), ("limit", "10")],
                None,
            )
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("spotify search HTTP {}", status.as_u16());
        }
        let v: Value = resp.json().await.context("spotify search json")?;
        Ok(search_items_from(&v))
    }

    /// Запустить конкретный uri со страницы (трек — сам по себе, остальное — контекст).
    pub async fn play_uri(&self, item: crate::music_lib::Item) -> Result<PlayOutcome> {
        let uri = item.uri.clone();
        let uri = uri.as_str();
        let kind = uri.split(':').nth(1).unwrap_or("").to_string();
        let kind = kind.as_str();
        let id_ok = uri
            .split(':')
            .nth(2)
            .is_some_and(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()));
        if !uri.starts_with("spotify:")
            || !matches!(kind, "track" | "album" | "artist" | "playlist")
            || !id_ok
        {
            bail!(crate::trs!("неверный uri Spotify", "invalid Spotify uri"));
        }
        let Some(device_id) = self.find_device_or_restart().await? else {
            return Ok(PlayOutcome::Unavailable);
        };
        let body = if kind == "track" {
            json!({"uris": [uri]})
        } else {
            json!({"context_uri": uri})
        };
        let resp = self
            .api_request(
                Method::PUT,
                "/me/player/play",
                &[("device_id", device_id.as_str())],
                Some(&body),
            )
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("spotify play HTTP {}", status.as_u16());
        }
        self.ctrl.unmute.store(true, Ordering::SeqCst);
        let title = item.title.clone();
        let mut item = item;
        item.kind = kind.to_string();
        self.remember(Some(item), "web");
        Ok(PlayOutcome::Started(title))
    }

    /// Что играет, подробно для страницы: трек, обложка, позиция.
    pub async fn now_item(&self) -> Result<Option<Value>> {
        let resp = self
            .api_request(Method::GET, "/me/player/currently-playing", &[], None)
            .await?;
        let status = resp.status();
        if status == reqwest::StatusCode::NO_CONTENT {
            return Ok(None);
        }
        if !status.is_success() {
            bail!("spotify currently-playing HTTP {}", status.as_u16());
        }
        let v: Value = resp
            .json()
            .await
            .context("spotify currently-playing json")?;
        let Some(item) = v.get("item").filter(|x| x.is_object()) else {
            return Ok(None);
        };
        let Some(it) = to_item(item, "track") else {
            return Ok(None);
        };
        Ok(Some(json!({
            "item": it,
            "is_playing": v.get("is_playing").and_then(|x| x.as_bool()).unwrap_or(false),
            "progress_ms": v.get("progress_ms").and_then(|x| x.as_u64()),
            "device": v.get("device").and_then(|d| d.get("name")).and_then(|x| x.as_str()),
        })))
    }

    /// Найти device_id нашей колонки по имени из `[spotify] name`.
    pub async fn find_device(&self) -> Result<Option<String>> {
        let resp = self
            .api_request(Method::GET, "/me/player/devices", &[], None)
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("spotify devices HTTP {}", status.as_u16());
        }
        let v: Value = resp.json().await.context("spotify devices json")?;
        let devices = v
            .get("devices")
            .and_then(|d| d.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut fallback = None;
        for d in devices {
            let name = d.get("name").and_then(|x| x.as_str()).unwrap_or("");
            let id = d
                .get("id")
                .and_then(|x| x.as_str())
                .filter(|x| !x.is_empty());
            if name.eq_ignore_ascii_case(&self.device_name)
                && let Some(id) = id
            {
                if d.get("is_active").and_then(|x| x.as_bool()).unwrap_or(false) {
                    return Ok(Some(id.to_string()));
                }
                if fallback.is_none() {
                    fallback = Some(id.to_string());
                }
            }
        }
        Ok(fallback)
    }

    /// Найти устройство; если его нет в списке — один раз перезапустить приёмник
    /// и повторить через `retry_delay` (по умолчанию 3 с).
    async fn find_device_or_restart(&self) -> Result<Option<String>> {
        if let Some(id) = self.find_device().await? {
            return Ok(Some(id));
        }
        tracing::warn!(
            name = %self.device_name,
            "{}",
            crate::tr!(
                "Spotify: устройство не найдено в /me/player/devices — перезапускаю приёмник",
                "Spotify: device not found in /me/player/devices — restarting the receiver"
            )
        );
        self.ctrl.restart.notify_one();
        tokio::time::sleep(self.retry_delay).await;
        self.find_device().await
    }

    /// Найти музыку и запустить воспроизведение на нашей колонке.
    pub async fn play_query(
        &self,
        query: &str,
        media_type: Option<&str>,
    ) -> Result<PlayOutcome> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(PlayOutcome::NotFound);
        }
        let kind = match media_type {
            Some("track") => "track",
            Some("artist") => "artist",
            Some("album") => "album",
            Some("playlist") => "playlist",
            _ => "artist,track,album,playlist",
        };
        let resp = self
            .api_request(
                Method::GET,
                "/search",
                &[("q", q), ("type", kind), ("limit", "5")],
                None,
            )
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("spotify search HTTP {}", status.as_u16());
        }
        let v: Value = resp.json().await.context("spotify search json")?;
        let Some(hit) = pick_search_hit(&v, q, media_type) else {
            return Ok(PlayOutcome::NotFound);
        };
        let found = search_items_from(&v).into_iter().find(|i| i.uri == hit.uri);
        let Some(device_id) = self.find_device_or_restart().await? else {
            return Ok(PlayOutcome::Unavailable);
        };
        let body = if hit.is_track {
            json!({"uris": [hit.uri]})
        } else {
            json!({"context_uri": hit.uri})
        };
        let resp = self
            .api_request(
                Method::PUT,
                "/me/player/play",
                &[("device_id", device_id.as_str())],
                Some(&body),
            )
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("spotify play HTTP {}", status.as_u16());
        }
        self.ctrl.unmute.store(true, Ordering::SeqCst);
        self.remember(found, "voice");
        Ok(PlayOutcome::Started(hit.title))
    }

    /// Продолжить воспроизведение на нашей колонке.
    pub async fn resume(&self) -> Result<ControlOutcome> {
        let Some(device_id) = self.find_device_or_restart().await? else {
            return Ok(ControlOutcome::Unavailable);
        };
        let resp = self
            .api_request(
                Method::PUT,
                "/me/player/play",
                &[("device_id", device_id.as_str())],
                None,
            )
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("spotify resume HTTP {}", status.as_u16());
        }
        self.ctrl.unmute.store(true, Ordering::SeqCst);
        Ok(ControlOutcome::Ok)
    }

    /// Пауза.
    pub async fn pause(&self) -> Result<()> {
        let resp = self
            .api_request(Method::PUT, "/me/player/pause", &[], None)
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("spotify pause HTTP {}", status.as_u16());
        }
        Ok(())
    }

    /// Следующий трек.
    pub async fn next(&self) -> Result<()> {
        let resp = self
            .api_request(Method::POST, "/me/player/next", &[], None)
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("spotify next HTTP {}", status.as_u16());
        }
        self.ctrl.unmute.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Предыдущий трек.
    pub async fn previous(&self) -> Result<()> {
        let resp = self
            .api_request(Method::POST, "/me/player/previous", &[], None)
            .await?;
        let status = resp.status();
        if !status.is_success() {
            bail!("spotify previous HTTP {}", status.as_u16());
        }
        self.ctrl.unmute.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Что сейчас играет (GET /v1/me/player/currently-playing).
    pub async fn currently_playing(&self) -> Result<Option<NowTrack>> {
        let resp = self
            .api_request(Method::GET, "/me/player/currently-playing", &[], None)
            .await?;
        let status = resp.status();
        if status == reqwest::StatusCode::NO_CONTENT {
            return Ok(None);
        }
        if !status.is_success() {
            bail!("spotify currently-playing HTTP {}", status.as_u16());
        }
        let v: Value = resp
            .json()
            .await
            .context("spotify currently-playing json")?;
        let Some(item) = v.get("item").filter(|x| x.is_object()) else {
            return Ok(None);
        };
        let title = item
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if title.is_empty() {
            return Ok(None);
        }
        let artist = artists_str(item).or_else(|| {
            item.get("show")
                .and_then(|s| s.get("name"))
                .and_then(|x| x.as_str())
                .map(str::to_string)
        });
        let is_playing = v
            .get("is_playing")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        Ok(Some(NowTrack {
            title,
            artist: artist.unwrap_or_default(),
            is_playing,
        }))
    }
}

/// Самая маленькая обложка не меньше 64 px (Spotify отдаёт от большой к малой).
fn pick_image(v: &Value) -> Option<String> {
    let imgs = v.get("images")?.as_array()?;
    let url = |i: &Value| i.get("url").and_then(|u| u.as_str()).map(str::to_string);
    imgs.iter()
        .rev()
        .find(|i| i.get("width").and_then(|w| w.as_u64()).unwrap_or(0) >= 64)
        .or_else(|| imgs.first())
        .and_then(url)
}

/// Объект поиска -> элемент списка для страницы.
pub fn to_item(v: &Value, kind: &str) -> Option<crate::music_lib::Item> {
    let uri = v.get("uri")?.as_str().filter(|u| !u.is_empty())?.to_string();
    let title = v.get("name")?.as_str()?.trim().to_string();
    if title.is_empty() {
        return None;
    }
    let kind = uri.split(':').nth(1).unwrap_or(kind).to_string();
    let subtitle = match kind.as_str() {
        "track" => {
            let a = artists_str(v).unwrap_or_default();
            let album = v
                .get("album")
                .and_then(|x| x.get("name"))
                .and_then(|x| x.as_str())
                .unwrap_or("");
            if album.is_empty() || album == title {
                a
            } else {
                format!("{a} · {album}")
            }
        }
        "album" => artists_str(v).unwrap_or_default(),
        "playlist" => v
            .get("owner")
            .and_then(|o| o.get("display_name"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    };
    let image = if kind == "track" {
        v.get("album").and_then(pick_image)
    } else {
        pick_image(v)
    };
    Some(crate::music_lib::Item {
        uri,
        kind,
        title,
        subtitle,
        image,
        duration_ms: v.get("duration_ms").and_then(|x| x.as_u64()),
    })
}

/// Все результаты поиска одним списком: треки, исполнители, альбомы, плейлисты.
pub fn search_items_from(v: &Value) -> Vec<crate::music_lib::Item> {
    let mut out = Vec::new();
    for (section, kind) in [
        ("tracks", "track"),
        ("artists", "artist"),
        ("albums", "album"),
        ("playlists", "playlist"),
    ] {
        if let Some(items) = v
            .get(section)
            .and_then(|s| s.get("items"))
            .and_then(|i| i.as_array())
        {
            out.extend(items.iter().filter(|x| x.is_object()).filter_map(|x| to_item(x, kind)));
        }
    }
    out
}

fn first_obj<'a>(root: &'a Value, section: &str) -> Option<&'a Value> {
    root.get(section)?
        .get("items")?
        .as_array()?
        .iter()
        .find(|v| v.is_object())
}

fn artists_str(item: &Value) -> Option<String> {
    let list: Vec<&str> = item
        .get("artists")?
        .as_array()?
        .iter()
        .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
        .filter(|n| !n.is_empty())
        .collect();
    (!list.is_empty()).then(|| list.join(", "))
}

fn item_hit(item: &Value, is_track: bool) -> Option<SearchHit> {
    let uri = item
        .get("uri")
        .and_then(|x| x.as_str())
        .filter(|x| !x.is_empty())?
        .to_string();
    let name = item
        .get("name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    if name.is_empty() {
        return None;
    }
    let title = match artists_str(item) {
        Some(a) if is_track => format!("{name} — {a}"),
        _ => name.to_string(),
    };
    Some(SearchHit {
        uri,
        is_track,
        title,
    })
}

/// Ключ для сравнения: `norm` + русские буквы латиницей, чтобы
/// «карандаш» совпадал с «Karandash».
fn key(s: &str) -> String {
    norm(s)
        .chars()
        .map(|c| match c {
            'а' => "a", 'б' => "b", 'в' => "v", 'г' => "g", 'д' => "d", 'е' => "e",
            'ж' => "zh", 'з' => "z", 'и' => "i", 'й' => "y", 'к' => "k", 'л' => "l",
            'м' => "m", 'н' => "n", 'о' => "o", 'п' => "p", 'р' => "r", 'с' => "s",
            'т' => "t", 'у' => "u", 'ф' => "f", 'х' => "h", 'ц' => "ts", 'ч' => "ch",
            'ш' => "sh", 'щ' => "sch", 'ъ' | 'ь' => "", 'ы' => "y", 'э' => "e",
            'ю' => "yu", 'я' => "ya",
            _ => return c.to_string(),
        }
        .to_string())
        .collect::<String>()
        .replace("kh", "h")
}

/// Пометки неоригинальных версий в названии трека.
const VARIANTS: &[&str] = &[
    "live", "remix", "rmx", "acoustic", "cover", "karaoke", "instrumental", "demo",
    "sped", "slowed", "reverb", "nightcore", "концерт", "концертная", "живой",
    "акустика", "акустическая", "ремикс", "кавер", "караоке", "минус", "минусовка",
];

fn is_variant(name: &str, q: &[String]) -> bool {
    norm(name)
        .split(' ')
        .any(|w| VARIANTS.contains(&w) && !q.iter().any(|x| x == w))
}

/// Лучший трек из выдачи (до 5): больше слов запроса в названии и
/// исполнителях, затем оригинал раньше live/remix/cover, затем порядок Spotify.
fn best_track<'a>(root: &'a Value, query: &str) -> Option<&'a Value> {
    let items = root.get("tracks")?.get("items")?.as_array()?;
    let qn: Vec<String> = norm(query).split(' ').map(String::from).collect();
    let qk: Vec<String> = key(query).split(' ').map(String::from).collect();
    items
        .iter()
        .enumerate()
        .filter(|(_, t)| t.is_object() && item_hit(t, true).is_some())
        .max_by_key(|(i, t)| {
            let name = t.get("name").and_then(|x| x.as_str()).unwrap_or("");
            let mut words: Vec<String> = key(name).split(' ').map(String::from).collect();
            if let Some(a) = artists_str(t) {
                words.extend(key(&a).split(' ').map(String::from));
            }
            let hits = qk.iter().filter(|w| !w.is_empty() && words.contains(w)).count();
            (hits, !is_variant(name, &qn), std::cmp::Reverse(*i))
        })
        .map(|(_, t)| t)
}

/// Выбрать лучший результат из ответа GET /v1/search без опоры на `popularity`
/// (удалён Spotify для Development Mode в феврале 2026).
pub fn pick_search_hit(v: &Value, query: &str, media_type: Option<&str>) -> Option<SearchHit> {
    let best = best_track(v, query);
    let track = best.and_then(|o| item_hit(o, true));
    let artist = first_obj(v, "artists").and_then(|o| item_hit(o, false));
    let album = first_obj(v, "albums").and_then(|o| item_hit(o, false));
    let playlist = first_obj(v, "playlists").and_then(|o| item_hit(o, false));

    match media_type {
        Some("track") => return track,
        Some("artist") => return artist,
        Some("album") => return album,
        Some("playlist") => return playlist,
        _ => {}
    }

    let q = key(query);
    if !q.is_empty() {
        if let Some(a) = &artist
            && key(&a.title) == q
        {
            return artist;
        }
        if let Some(t) = best
            && t.get("name").and_then(|x| x.as_str()).map(key).as_deref() == Some(q.as_str())
        {
            return track;
        }
        if let Some(a) = &album
            && key(&a.title) == q
        {
            return album;
        }
    }
    track.or(artist).or(album).or(playlist)
}

/// Аргументы запуска приёмника Spotify Connect (`soloist-run` или `librespot`).
pub fn command_args(cfg: &SpotifySection) -> Vec<String> {
    if let Some(args) = &cfg.args {
        return args.clone();
    }
    match cfg.backend {
        SpotifyBackend::Soloist => vec![
            "-n".into(),
            cfg.name.clone(),
            "-D".into(),
            cfg.data_dir.clone(),
            "-C".into(),
            cfg.cache_dir.clone(),
            "-z".into(),
            cfg.cache_size_mb.to_string(),
            "-i".into(),
            "100".into(),
            "-w".into(),
            cfg.ws_addr.clone(),
            "-v".into(),
        ],
        SpotifyBackend::Librespot => vec![
            "--name".into(),
            cfg.name.clone(),
            "--backend".into(),
            "pipe".into(),
            "--device".into(),
            cfg.pipe.clone(),
            "--format".into(),
            "S16".into(),
            // Треки к одной громкости (ReplayGain Spotify); остаток доводит
            // crate::loudness.
            "--enable-volume-normalisation".into(),
            "--cache".into(),
            cfg.data_dir.clone(),
            "--zeroconf-port".into(),
            cfg.zeroconf_port.to_string(),
        ],
    }
}

/// Извлечь динамический TCP-порт ZeroConf из строки лога Spotify Soloist:
/// `... Started ZeroConf service on port 36490 path /zc`.
pub fn parse_zeroconf_port(line: &str) -> Option<u16> {
    const MARK: &str = "Started ZeroConf service on port ";
    let rest = line.split_once(MARK)?.1;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    // Порт открывается в файрволе от root: только непривилегированные,
    // чтобы строка лога не открыла, скажем, 22 или 7701 повторно/лишнее.
    digits.parse::<u16>().ok().filter(|&p| p >= 1024)
}

/// Открыть/закрыть порт, не занимая поток tokio: fork+exec iptables с `-w`
/// (ждёт замок xtables, его же берёт сторож каждые 30 с) на Echo идёт десятки
/// миллисекунд, а рабочих потоков 1–2, и на них же тикает звук (21 мс).
fn iptables_tcp_bg(port: u16, add: bool) {
    match tokio::runtime::Handle::try_current() {
        Ok(h) => {
            h.spawn_blocking(move || iptables_tcp(port, add));
        }
        Err(_) => iptables_tcp(port, add),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn iptables_tcp(port: u16, add: bool) {
    use std::process::{Command, Stdio};
    let p = port.to_string();
    if add {
        let ok = Command::new("iptables")
            .args(["-w", "-C", "INPUT", "-p", "tcp", "--dport", &p, "-j", "ACCEPT"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            let _ = Command::new("iptables")
                .args(["-w", "-I", "INPUT", "-p", "tcp", "--dport", &p, "-j", "ACCEPT"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    } else {
        let _ = Command::new("iptables")
            .args(["-w", "-D", "INPUT", "-p", "tcp", "--dport", &p, "-j", "ACCEPT"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn iptables_tcp(_port: u16, _add: bool) {}

/// Главный цикл Spotify: приёмник (Soloist / librespot) -> fifo -> Media.
pub async fn run(cfg: SpotifySection, media: Arc<Media>, ctrl: SpotifyControl) -> Result<()> {
    let active_port = Arc::new(AtomicU16::new(0));
    let child = cfg.command.as_ref().map(|cmd| {
        let is_soloist = cfg.backend == SpotifyBackend::Soloist;
        let on_line: Option<LineCallback> = if is_soloist {
            let ap = Arc::clone(&active_port);
            Some(Arc::new(move |line: &str| {
                if let Some(port) = parse_zeroconf_port(line) {
                    let prev = ap.swap(port, Ordering::SeqCst);
                    if prev != 0 && prev != port {
                        iptables_tcp_bg(prev, false);
                    }
                    iptables_tcp_bg(port, true);
                    tracing::info!(
                        port,
                        "{}",
                        crate::tr!(
                            "Spotify: ZeroConf TCP-порт открыт",
                            "Spotify: ZeroConf TCP port open"
                        )
                    );
                } else if line.contains("ERROR") || line.contains("Error") {
                    tracing::warn!("Spotify: {line}");
                } else {
                    tracing::debug!("Spotify: {line}");
                }
            }))
        } else {
            None
        };
        let on_tick: Option<TickCallback> = if is_soloist {
            let ap = Arc::clone(&active_port);
            Some(Arc::new(move || {
                let p = ap.load(Ordering::SeqCst);
                if p != 0 {
                    iptables_tcp_bg(p, true);
                }
            }))
        } else {
            None
        };
        ChildSpec {
            command: cmd.clone(),
            args: command_args(&cfg),
            env: vec![("PULSE_FIFO_PATH".into(), cfg.pipe.clone())],
            restart: Some(Arc::clone(&ctrl.restart)),
            on_line,
            on_tick,
        }
    });
    run_fifo(
        FifoSource {
            label: "Spotify",
            kind: "spotify",
            title: "Spotify",
            thread_name: "spotify-fifo",
            pipe: cfg.pipe,
            idle_s: cfg.idle_s,
            child,
            unmute: Some(Arc::clone(&ctrl.unmute)),
        },
        media,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zeroconf_port_parsing() {
        assert_eq!(
            parse_zeroconf_port("[2026-12-07 15:20:01] Started ZeroConf service on port 36490 path /zc"),
            Some(36490)
        );
        assert_eq!(
            parse_zeroconf_port("Started ZeroConf service on port 57621"),
            Some(57621)
        );
        assert_eq!(parse_zeroconf_port("Started ZeroConf service on port 0"), None);
        assert_eq!(parse_zeroconf_port("Started ZeroConf service on port 22"), None);
        assert_eq!(parse_zeroconf_port("other log line"), None);
    }

    #[test]
    fn pick_prefers_exact_artist_over_track() {
        let v = json!({
            "artists": { "items": [ { "name": "Queen", "uri": "spotify:artist:1dfeR4HaWDbWqFHLkxsg1d" } ] },
            "tracks": { "items": [ { "name": "Bohemian Rhapsody", "uri": "spotify:track:4u7EnebtmKWzUH433cf5Qv", "artists": [{"name": "Queen"}] } ] }
        });
        let hit = pick_search_hit(&v, "Queen", None).unwrap();
        assert_eq!(hit.uri, "spotify:artist:1dfeR4HaWDbWqFHLkxsg1d");
        assert!(!hit.is_track);
        assert_eq!(hit.title, "Queen");
    }

    #[test]
    fn pick_prefers_track_for_song_query() {
        let v = json!({
            "artists": { "items": [ { "name": "Queen", "uri": "spotify:artist:1dfeR4HaWDbWqFHLkxsg1d" } ] },
            "tracks": { "items": [ { "name": "Bohemian Rhapsody", "uri": "spotify:track:4u7EnebtmKWzUH433cf5Qv", "artists": [{"name": "Queen"}] } ] }
        });
        let hit = pick_search_hit(&v, "Bohemian Rhapsody", None).unwrap();
        assert_eq!(hit.uri, "spotify:track:4u7EnebtmKWzUH433cf5Qv");
        assert!(hit.is_track);
        assert_eq!(hit.title, "Bohemian Rhapsody — Queen");
    }

    #[test]
    fn pick_prefers_studio_over_live_by_artist_and_title() {
        // Как в журнале 07.12: «Включи "Карандаш. Голод"» включало Live-версию.
        let v = json!({
            "artists": { "items": [ { "name": "Karandash", "uri": "spotify:artist:k" } ] },
            "tracks": { "items": [
                { "name": "Голод [Live]", "uri": "spotify:track:live", "artists": [{"name": "Karandash"}, {"name": "Августа Уляндина"}] },
                { "name": "Голод", "uri": "spotify:track:other", "artists": [{"name": "Кто-то другой"}] },
                { "name": "Голод", "uri": "spotify:track:studio", "artists": [{"name": "Karandash"}] }
            ] }
        });
        let hit = pick_search_hit(&v, "карандаш голод", None).unwrap();
        assert_eq!(hit.uri, "spotify:track:studio");
        assert_eq!(hit.title, "Голод — Karandash");
        // Live попросили явно — оставляем live.
        let hit = pick_search_hit(&v, "карандаш голод live", None).unwrap();
        assert_eq!(hit.uri, "spotify:track:live");
    }

    #[test]
    fn pick_artist_matches_across_alphabets() {
        let v = json!({
            "artists": { "items": [ { "name": "Karandash", "uri": "spotify:artist:k" } ] },
            "tracks": { "items": [ { "name": "Голод", "uri": "spotify:track:s", "artists": [{"name": "Karandash"}] } ] }
        });
        assert_eq!(pick_search_hit(&v, "Карандаш", None).unwrap().uri, "spotify:artist:k");
    }

    #[test]
    fn pick_keeps_spotify_order_when_equal() {
        let v = json!({
            "tracks": { "items": [
                { "name": "Song", "uri": "spotify:track:1", "artists": [{"name": "A"}] },
                { "name": "Song", "uri": "spotify:track:2", "artists": [{"name": "A"}] }
            ] }
        });
        assert_eq!(pick_search_hit(&v, "song", None).unwrap().uri, "spotify:track:1");
    }

    #[test]
    fn pick_skips_null_playlist_entries() {
        let v = json!({
            "playlists": { "items": [ null, { "name": "Focus Flow", "uri": "spotify:playlist:123" } ] }
        });
        let hit = pick_search_hit(&v, "focus", Some("playlist")).unwrap();
        assert_eq!(hit.uri, "spotify:playlist:123");
        assert!(!hit.is_track);
    }
}
