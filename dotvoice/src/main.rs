//! dotvoice — голосовой ассистент на самой Echo Dot 2: изображает контроллер
//! EchoMuse для прошивки колонки и ведёт звонок с выбранным движком.
//!
//! Запуск: `dotvoice edge --engine mock` (без аккаунта и конфига) или
//! `dotvoice edge --config dotvoice.toml`.

use dotvoice::{auth, config, control, edge, engine, runtime::Runtime};

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::sync::Arc;

/// Версия и коммит сборки (build.rs): видно, что стоит на колонке.
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("DOTVOICE_GIT"), ")");
/// Модели слова пробуждения, которые мастер EchoMuse кладёт на Echo.
const OWW_DIR: &str = "/data/local/share/echomuse/oww";

#[derive(Parser)]
#[command(
    name = "dotvoice",
    version = VERSION,
    about = "Голосовой ассистент для Echo Dot 2 через контроллер EchoMuse"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Изобразить контроллер EchoMuse для прошивки Echo на этой же машине
    /// (docs/ON-DEVICE.md).
    Edge {
        #[arg(long, short)]
        config: Option<PathBuf>,
        #[arg(long, value_enum)]
        engine: Option<config::EngineKind>,
        /// Перекрыть [edge] listen.
        #[arg(long)]
        listen: Option<String>,
    },
    /// Проверить конфиг и показать, что будет запущено. Секреты не печатаются.
    CheckConfig {
        #[arg(long, short)]
        config: PathBuf,
    },
    /// Напечатать SDP offer, который ушёл бы в ChatGPT. В сеть идёт только STUN.
    OfferDump {
        #[arg(long, default_value = "stun:stun.l.google.com:19302")]
        stun: String,
    },
    /// Проверить файл доступа: сколько живёт токен. Токен не печатается.
    CheckAuth {
        #[arg(long, value_enum, default_value = "web")]
        auth_kind: auth::AuthKind,
        #[arg(long)]
        auth_file: PathBuf,
        /// Если пора — обновить токен (web: /api/auth/session; codex: refresh_token).
        #[arg(long)]
        refresh: bool,
    },
}

fn main() -> Result<()> {
    // Корни для HTTPS до запуска потоков: в emOS их нет (src/certs.rs).
    // SAFETY: рантайм tokio ещё не создан, других потоков нет.
    let ca = unsafe { dotvoice::certs::ensure_bundle(&std::env::temp_dir()) };
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(ca))
}

async fn run(ca: Option<PathBuf>) -> Result<()> {
    // В графе зависимостей одновременно включены ring и aws-lc-rs; фиксируем
    // провайдер до первых wss:// соединений (gemini_live, openai_realtime).
    let _ = rustls::crypto::ring::default_provider().install_default();
    tracing_subscriber::fmt()
        // В файл лога на Echo без цветовых кодов: его читают grep и человек.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,webrtc=warn,rtc=warn".into()),
        )
        .init();
    if let Some(p) = &ca {
        tracing::info!("корней HTTPS в системе нет, встроенные: {}", p.display());
    }
    match Cli::parse().cmd {
        Cmd::Edge {
            config,
            engine,
            listen,
        } => {
            tracing::info!("dotvoice {VERSION}");
            let mut c = load(config.as_deref(), engine)?;
            if let Some(l) = listen {
                c.edge.listen = l;
            }
            let edge_cfg = Arc::new(c.edge.clone());
            // Часы до первых HTTPS-запросов: TLS проверяет даты сертификатов.
            let servers = c.edge.ntp_servers.clone();
            let auto_sync = Runtime::saved_clock_auto_sync(&c).unwrap_or(!servers.is_empty());
            let clock = Arc::new(dotvoice::clock::Clock::new(
                servers.clone(),
                true,
                auto_sync,
            ));
            if auto_sync && !servers.is_empty() {
                match tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    clock.sync_now(false),
                )
                .await
                {
                    Ok(Err(e)) => tracing::warn!("часы: {e:#}"),
                    Err(_) => tracing::warn!("часы: нет ответа за 10 с, пробую в фоне"),
                    Ok(Ok(_)) => {}
                }
            }
            let rt = start(c, clock)?;
            if let Ok(path) = std::env::var("DOTVOICE_HEARTBEAT") {
                tokio::spawn(heartbeat(path.into()));
            }
            edge::serve(edge_cfg, rt).await
        }
        Cmd::CheckConfig { config } => {
            let c = config::Config::load(&config)?;
            let no_session = chatgpt_session_missing(&c);
            if no_session.is_some()
                && c.engine == config::EngineKind::ChatgptDot
                && c.chatgpt.dot_id.is_none()
            {
                anyhow::bail!("[chatgpt] dot_id не задан");
            }
            let name = match no_session {
                Some(_) => c.engine.as_str(),
                None => engine::Engine::from_config(&c)?.name(),
            };
            let onoff = |b: bool| {
                if b {
                    "включено"
                } else {
                    "выключено"
                }
            };
            println!(
                "конфиг в порядке: движок {}, жду Echo на {}",
                name, c.edge.listen
            );
            if let Some(p) = no_session {
                println!(
                    "  ВНИМАНИЕ: нет сессии ChatGPT ({}): tools/chatgpt-login.sh; до неё звонок скажет, что ассистент недоступен",
                    p.display()
                );
            }
            println!(
                "язык: {} ({})",
                c.language,
                c.assistant.languages.join(", ")
            );
            let fb: Vec<_> = c.fallback.iter().map(|k| k.as_str()).collect();
            println!(
                "запасные: {}",
                if fb.is_empty() {
                    "нет".into()
                } else {
                    fb.join(" -> ")
                }
            );
            let rt = Runtime::in_memory(c.clone());
            for k in c
                .fallback
                .iter()
                .copied()
                .chain(c.routes.button)
                .chain(c.routes.wake.values().copied())
                .chain(c.routes.device.values().copied())
            {
                if let Err(err) = rt.engine(k) {
                    println!("  ВНИМАНИЕ: {} не собирается: {err:#}", k.as_str());
                }
            }
            if let Some(b) = c.routes.button {
                println!("кнопка: {}", b.as_str());
            }
            for (w, k) in &c.routes.wake {
                println!("слово {w}: {}", k.as_str());
            }
            for (d, k) in &c.routes.device {
                println!("колонка {d}: {}", k.as_str());
            }
            println!("home assistant: {}", onoff(c.home_assistant.enabled));
            println!("музыка: {}", onoff(c.music.enabled));
            println!(
                "spotify: {} ({}, web api: {})",
                onoff(c.spotify.enabled),
                c.spotify.backend.as_str(),
                if rt.spotify.is_some() {
                    "да"
                } else {
                    "нет"
                }
            );
            println!(
                "лимит трат: {} (день ${}, месяц ${})",
                onoff(c.budget.enabled),
                c.budget.daily_usd,
                c.budget.monthly_usd
            );
            println!("оповещения: {:?}", c.notify.provider);
            println!(
                "управление по HTTP: {} ({})",
                onoff(c.control.enabled),
                c.control.listen
            );
            println!("папка состояния: {}", c.assistant.state_dir.display());
            let mut problems = Vec::new();
            // Модель слова: прошивка молча не проснётся, если файла нет.
            let oww = std::env::var("DOTVOICE_OWW_DIR").unwrap_or_else(|_| OWW_DIR.into());
            let oww = std::path::Path::new(&oww);
            if oww.is_dir() {
                let model = oww.join(format!("{}.onnx", c.edge.wake_model));
                if model.is_file() {
                    println!("слово пробуждения: {}", c.edge.wake_model);
                } else {
                    let mut have: Vec<String> = std::fs::read_dir(oww)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .filter_map(|e| {
                            let n = e.file_name().to_string_lossy().into_owned();
                            let m = n.strip_suffix(".onnx")?.to_string();
                            let aux = [
                                "embedding_model",
                                "embedding_stream",
                                "melspectrogram",
                                "silero_vad",
                            ];
                            (!aux.contains(&m.as_str())).then_some(m)
                        })
                        .collect();
                    have.sort();
                    problems.push(format!(
                        "нет модели слова {} в {} (есть: {})",
                        c.edge.wake_model,
                        oww.display(),
                        if have.is_empty() {
                            "ничего".into()
                        } else {
                            have.join(", ")
                        }
                    ));
                }
            } else {
                println!(
                    "слово пробуждения: {} (папку {} не проверял)",
                    c.edge.wake_model,
                    oww.display()
                );
            }
            // Внешние программы: без них функция просто не работает.
            for (on, cmd, what) in [
                (c.airplay.enabled, &c.airplay.command, "AirPlay"),
                (c.spotify.enabled, &c.spotify.command, "Spotify"),
            ] {
                if let Some(cmd) = cmd.as_deref().filter(|p| on && p.starts_with('/'))
                    && !std::path::Path::new(cmd).exists()
                {
                    println!("  ВНИМАНИЕ: {what} включён, но нет {cmd}");
                }
            }
            if let Some(p) = &c.chatgpt.auth_file
                && let Ok(a) = auth::Auth::load(c.chatgpt.auth_kind, p)
            {
                match a.seconds_left() {
                    Some(s) if s > 0 => println!("сессия ChatGPT: ещё {} ч", s / 3600),
                    _ => println!("сессия ChatGPT: токен истёк, обновится при звонке"),
                }
            }
            if !problems.is_empty() {
                for p in &problems {
                    println!("ОШИБКА: {p}");
                }
                anyhow::bail!("конфиг не подходит для этой колонки");
            }
            Ok(())
        }
        Cmd::OfferDump { stun } => {
            let mut peer = engine::chatgpt::Peer::new(&stun).await?;
            println!("{}", peer.offer().await?);
            Ok(())
        }
        Cmd::CheckAuth {
            auth_kind,
            auth_file,
            refresh,
        } => {
            let mut a = auth::Auth::load(auth_kind, &auth_file)?;
            match a.seconds_left() {
                Some(s) => println!(
                    "access_token: осталось {s} с ({})",
                    if a.is_fresh() {
                        "свежий"
                    } else {
                        "истёк"
                    }
                ),
                None => println!("access_token: exp не читается"),
            }
            if refresh && !a.is_fresh() {
                let http = reqwest::Client::new();
                a.refresh(&http).await?;
                println!("обновлён, осталось {:?} с", a.seconds_left());
            }
            Ok(())
        }
    }
}

/// Основной движок ChatGPT, а файла сессии ещё нет (chatgpt-login.sh не запускали).
fn chatgpt_session_missing(c: &config::Config) -> Option<&std::path::Path> {
    let chatgpt = matches!(
        c.engine,
        config::EngineKind::Chatgpt | config::EngineKind::ChatgptDot
    );
    c.chatgpt
        .auth_file
        .as_deref()
        .filter(|p| chatgpt && !p.exists())
}

/// Общее состояние + фоновые задачи (таймеры, HTTP-управление).
fn start(c: config::Config, clock: Arc<dotvoice::clock::Clock>) -> Result<Arc<Runtime>> {
    // Проверяем основной движок сразу, чтобы не узнать об ошибке на звонке.
    // Нет сессии ChatGPT — не ошибка конфига: колонка и страница работают,
    // ключ или сессию добавляют после установки (страница, chatgpt-login.sh).
    if let Some(p) = chatgpt_session_missing(&c) {
        tracing::warn!(
            "нет сессии ChatGPT ({}): звонки ждут tools/chatgpt-login.sh",
            p.display()
        );
    } else {
        engine::Engine::from_config(&c)?;
    }
    if c.chatgpt.auth_kind == auth::AuthKind::Codex
        && let Some(p) = c.chatgpt.auth_file.clone()
    {
        tokio::spawn(keep_chatgpt_session(p));
    }
    let rt = Runtime::new_with_clock(c, clock)?;
    rt.start();
    if rt.cfg.airplay.enabled {
        let (a, m) = (rt.cfg.airplay.clone(), Arc::clone(&rt.media));
        tokio::spawn(async move {
            if let Err(e) = dotvoice::airplay::run(a, m).await {
                tracing::error!("AirPlay не запущен: {e:#}");
            }
        });
    }
    if rt.cfg.spotify.enabled {
        let (s, m, ctrl) = (
            rt.cfg.spotify.clone(),
            Arc::clone(&rt.media),
            rt.spotify_ctrl.clone(),
        );
        tokio::spawn(async move {
            if let Err(e) = dotvoice::spotify::run(s, m, ctrl).await {
                tracing::error!("Spotify не запущен: {e:#}");
            }
        });
    }
    if rt.cfg.control.enabled {
        let r = Arc::clone(&rt);
        tokio::spawn(async move {
            if let Err(e) = control::serve(r).await {
                tracing::error!("управление по HTTP не запущено: {e:#}");
            }
        });
    }
    Ok(rt)
}

/// Конфиг из файла; без файла — только `--engine mock`.
fn load(
    path: Option<&std::path::Path>,
    engine: Option<config::EngineKind>,
) -> Result<config::Config> {
    let mut c = match path {
        Some(p) => config::Config::load(p)?,
        None => {
            let e = engine.ok_or_else(|| anyhow::anyhow!("нужен --config или --engine mock"))?;
            config::Config::parse(&format!(
                "engine = \"{}\"",
                serde_json::to_value(e)?.as_str().unwrap_or("mock")
            ))?
        }
    };
    if let Some(e) = engine {
        c.engine = e;
        c.validate()?;
    }
    Ok(c)
}

/// Держать сессию ChatGPT живой, даже если колонкой неделями не пользуются:
/// раз в 6 часов обновить токен, если до конца меньше 2 дней.
async fn keep_chatgpt_session(path: PathBuf) {
    tokio::time::sleep(std::time::Duration::from_secs(120)).await;
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build();
    let Ok(http) = http else { return };
    loop {
        if path.is_file() {
            match auth::refresh_if_needed(auth::AuthKind::Codex, &path, &http).await {
                Ok(Some(s)) => tracing::debug!("сессия ChatGPT: ещё {} ч", s / 3600),
                Ok(None) => {}
                Err(e) => tracing::warn!("сессия ChatGPT: {e:#}"),
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(6 * 3600)).await;
    }
}

/// Пульс для сторожа (edge-autostart.sh): раз в 10 с пишет секунды с загрузки
/// (/proc/uptime, не настенные часы: SNTP их переставляет). Если рантайм
/// завис, файл стареет, и сторож перезапускает процесс. Файл в /tmp (ОЗУ).
async fn heartbeat(path: std::path::PathBuf) {
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(10));
    loop {
        tick.tick().await;
        let up = std::fs::read_to_string("/proc/uptime").unwrap_or_default();
        if let Some(sec) = up.split(['.', ' ']).next().filter(|s| !s.is_empty()) {
            let _ = tokio::fs::write(&path, sec).await;
        }
    }
}
