//! dotvoice — голосовой ассистент на самой Echo Dot 2: изображает контроллер
//! EchoMuse для прошивки колонки и ведёт звонок с выбранным движком.
//!
//! Запуск: `dotvoice edge --engine mock` (без аккаунта и конфига) или
//! `dotvoice edge --config dotvoice.toml`.

use dotvoice::{auth, config, control, edge, engine, grok, runtime::Runtime, tr};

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
    about = "A voice assistant for the Echo Dot 2 through the EchoMuse controller"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Act as the EchoMuse controller for the Echo firmware on this machine
    /// (docs/ON-DEVICE.md).
    Edge {
        #[arg(long, short)]
        config: Option<PathBuf>,
        #[arg(long, value_enum)]
        engine: Option<config::EngineKind>,
        /// Override [edge] listen.
        #[arg(long)]
        listen: Option<String>,
    },
    /// Check the config and show what will run. Secrets are not printed.
    CheckConfig {
        #[arg(long, short)]
        config: PathBuf,
    },
    /// Print the SDP offer that would go to ChatGPT. Only STUN goes to the network.
    OfferDump {
        #[arg(long, default_value = "stun:stun.l.google.com:19302")]
        stun: String,
    },
    /// Check the access file: how long the token lives. The token is not printed.
    CheckAuth {
        #[arg(long, value_enum, default_value = "web")]
        auth_kind: auth::AuthKind,
        #[arg(long)]
        auth_file: PathBuf,
        /// Refresh the token if it is time (web: /api/auth/session; codex: refresh_token).
        #[arg(long)]
        refresh: bool,
    },
    /// Sign in to Grok Bot in a browser and save the sign-in file.
    GrokLogin {
        #[arg(long)]
        auth_file: PathBuf,
    },
    /// List your Grok Bots and their ids for [grok_bot] agent_id.
    GrokBots {
        #[arg(long)]
        auth_file: PathBuf,
        /// Override the client version sent to the service.
        #[arg(long)]
        client_version: Option<String>,
    },
    /// One short live call to the Bot from [grok_bot]: say a recorded phrase, save
    /// the reply. The Bot's tools do run.
    GrokCall {
        #[arg(long, short)]
        config: PathBuf,
        /// The phrase, 16-bit PCM WAV, up to 10 s.
        #[arg(long)]
        input: PathBuf,
        /// Where to save the reply (WAV).
        #[arg(long)]
        output: PathBuf,
        /// Stay on the line this long after a reply; empty = as the speaker does.
        #[arg(long)]
        wait_s: Option<u64>,
    },
    /// Check the Grok Bot sign-in file. Without --renew nothing goes to the network.
    GrokCheck {
        #[arg(long)]
        auth_file: PathBuf,
        /// Renew the sign-in now, even if it is not time yet.
        #[arg(long)]
        renew: bool,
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
    // Язык сообщений: по окружению, после чтения конфига — по языку колонки.
    dotvoice::lang::messages_from_env();
    if let Some(p) = &ca {
        tracing::info!(
            "{}",
            tr!(
                "корней HTTPS в системе нет, встроенные: {}",
                "no HTTPS roots in the system, using the built-in ones: {}",
                p.display()
            )
        );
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
                    Ok(Err(e)) => tracing::warn!("{}", tr!("часы: {e:#}", "clock: {e:#}")),
                    Err(_) => tracing::warn!(
                        "{}",
                        tr!(
                            "часы: нет ответа за 10 с, пробую в фоне",
                            "clock: no answer in 10 s, trying in the background"
                        )
                    ),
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
            if let Ok(t) = std::fs::read_to_string(&config) {
                dotvoice::lang::messages_from_config_text(&t);
            }
            let c = config::Config::load(&config)?;
            let no_session = chatgpt_session_missing(&c).or(grok_session_missing(&c));
            if no_session.is_some()
                && c.engine == config::EngineKind::ChatgptDot
                && c.chatgpt.dot_id.is_none()
            {
                anyhow::bail!(tr!(
                    "[chatgpt] dot_id не задан",
                    "[chatgpt] dot_id is not set"
                ));
            }
            let name = match no_session {
                Some(_) => c.engine.as_str(),
                None => engine::Engine::from_config(&c)?.name(),
            };
            let onoff = |b: bool| match (b, dotvoice::lang::messages_ru()) {
                (true, true) => "включено",
                (false, true) => "выключено",
                (true, false) => "on",
                (false, false) => "off",
            };
            println!(
                "{}",
                tr!(
                    "конфиг в порядке: движок {}, жду Echo на {}",
                    "config OK: engine {}, waiting for the Echo on {}",
                    name,
                    c.edge.listen
                )
            );
            if let Some(p) = grok_session_missing(&c) {
                println!("  {}", no_grok_session(p));
            } else if let Some(p) = no_session {
                println!(
                    "{}",
                    tr!(
                        "  ВНИМАНИЕ: нет сессии ChatGPT ({}): tools/chatgpt-login.sh; до неё звонок скажет, что ассистент недоступен",
                        "  WARNING: no ChatGPT session ({}): tools/chatgpt-login.sh; until then a call says the assistant is unavailable",
                        p.display()
                    )
                );
            }
            println!(
                "{}",
                tr!(
                    "язык: {} ({})",
                    "language: {} ({})",
                    c.language,
                    c.assistant.languages.join(", ")
                )
            );
            let fb: Vec<_> = c.fallback.iter().map(|k| k.as_str()).collect();
            let fb = if fb.is_empty() {
                tr!("нет", "none")
            } else {
                fb.join(" -> ")
            };
            println!("{}", tr!("запасные: {fb}", "fallbacks: {fb}"));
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
                    println!(
                        "{}",
                        tr!(
                            "  ВНИМАНИЕ: {} не собирается: {err:#}",
                            "  WARNING: {} does not build: {err:#}",
                            k.as_str()
                        )
                    );
                }
            }
            if let Some(b) = c.routes.button {
                println!("{}", tr!("кнопка: {}", "button: {}", b.as_str()));
            }
            for (w, k) in &c.routes.wake {
                println!("{}", tr!("слово {w}: {}", "wake word {w}: {}", k.as_str()));
            }
            for (d, k) in &c.routes.device {
                println!("{}", tr!("колонка {d}: {}", "speaker {d}: {}", k.as_str()));
            }
            println!("home assistant: {}", onoff(c.home_assistant.enabled));
            println!("{}", tr!("музыка: {}", "music: {}", onoff(c.music.enabled)));
            println!(
                "spotify: {} ({}, web api: {})",
                onoff(c.spotify.enabled),
                c.spotify.backend.as_str(),
                match (rt.spotify.is_some(), dotvoice::lang::messages_ru()) {
                    (true, true) => "да",
                    (false, true) => "нет",
                    (true, false) => "yes",
                    (false, false) => "no",
                }
            );
            println!(
                "{}",
                tr!(
                    "лимит трат: {} (день ${}, месяц ${})",
                    "spending limit: {} (day ${}, month ${})",
                    onoff(c.budget.enabled),
                    c.budget.daily_usd,
                    c.budget.monthly_usd
                )
            );
            println!(
                "{}",
                tr!("оповещения: {:?}", "notifications: {:?}", c.notify.provider)
            );
            println!(
                "{}",
                tr!(
                    "управление по HTTP: {} ({})",
                    "HTTP control: {} ({})",
                    onoff(c.control.enabled),
                    c.control.listen
                )
            );
            println!(
                "{}",
                tr!(
                    "папка состояния: {}",
                    "state folder: {}",
                    c.assistant.state_dir.display()
                )
            );
            let mut problems = Vec::new();
            // Модель слова: прошивка молча не проснётся, если файла нет.
            let oww = std::env::var("DOTVOICE_OWW_DIR").unwrap_or_else(|_| OWW_DIR.into());
            let oww = std::path::Path::new(&oww);
            if oww.is_dir() {
                let model = oww.join(format!("{}.onnx", c.edge.wake_model));
                if model.is_file() {
                    println!(
                        "{}",
                        tr!("слово пробуждения: {}", "wake word: {}", c.edge.wake_model)
                    );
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
                    let have = if have.is_empty() {
                        tr!("ничего", "nothing")
                    } else {
                        have.join(", ")
                    };
                    problems.push(tr!(
                        "нет модели слова {} в {} (есть: {have})",
                        "no wake word model {} in {} (there is: {have})",
                        c.edge.wake_model,
                        oww.display()
                    ));
                }
            } else {
                println!(
                    "{}",
                    tr!(
                        "слово пробуждения: {} (папку {} не проверял)",
                        "wake word: {} (did not check the folder {})",
                        c.edge.wake_model,
                        oww.display()
                    )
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
                    println!(
                        "{}",
                        tr!(
                            "  ВНИМАНИЕ: {what} включён, но нет {cmd}",
                            "  WARNING: {what} is on, but there is no {cmd}"
                        )
                    );
                }
            }
            if let Some(p) = &c.chatgpt.auth_file
                && let Ok(a) = auth::Auth::load(c.chatgpt.auth_kind, p)
            {
                match a.seconds_left() {
                    Some(s) if s > 0 => println!(
                        "{}",
                        tr!(
                            "сессия ChatGPT: ещё {} ч",
                            "ChatGPT session: {} h left",
                            s / 3600
                        )
                    ),
                    _ => println!(
                        "{}",
                        tr!(
                            "сессия ChatGPT: токен истёк, обновится при звонке",
                            "ChatGPT session: the token expired, it is refreshed on the next call"
                        )
                    ),
                }
            }
            if !problems.is_empty() {
                for p in &problems {
                    println!("{}", tr!("ОШИБКА: {p}", "ERROR: {p}"));
                }
                anyhow::bail!(tr!(
                    "конфиг не подходит для этой колонки",
                    "the config does not fit this speaker"
                ));
            }
            Ok(())
        }
        Cmd::GrokLogin { auth_file } => grok::cli::login(&auth_file).await,
        Cmd::GrokBots {
            auth_file,
            client_version,
        } => grok::cli::bots(auth_file, client_version.as_deref()).await,
        Cmd::GrokCall {
            config,
            input,
            output,
            wait_s,
        } => grok::cli::call(&config, &input, &output, wait_s).await,
        Cmd::GrokCheck { auth_file, renew } => grok::cli::check(auth_file, renew).await,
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
                    "{}",
                    if a.is_fresh() {
                        tr!(
                            "access_token: осталось {s} с (свежий)",
                            "access_token: {s} s left (fresh)"
                        )
                    } else {
                        tr!(
                            "access_token: осталось {s} с (истёк)",
                            "access_token: {s} s left (expired)"
                        )
                    }
                ),
                None => println!(
                    "{}",
                    tr!(
                        "access_token: exp не читается",
                        "access_token: exp is unreadable"
                    )
                ),
            }
            if refresh && !a.is_fresh() {
                let http = reqwest::Client::new();
                a.refresh(&http).await?;
                println!(
                    "{}",
                    tr!(
                        "обновлён, осталось {:?} с",
                        "refreshed, {:?} s left",
                        a.seconds_left()
                    )
                );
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

/// Grok Bot is the main engine, but nobody has signed in yet.
fn grok_session_missing(c: &config::Config) -> Option<&std::path::Path> {
    c.grok_bot
        .auth_file
        .as_deref()
        .filter(|p| c.engine == config::EngineKind::GrokBot && !p.exists())
}

fn no_grok_session(p: &std::path::Path) -> String {
    tr!(
        "нет входа Grok Bot ({}): звонки ждут dotvoice grok-login",
        "no Grok Bot sign-in ({}): calls wait for dotvoice grok-login",
        p.display()
    )
}

/// Общее состояние + фоновые задачи (таймеры, HTTP-управление).
fn start(c: config::Config, clock: Arc<dotvoice::clock::Clock>) -> Result<Arc<Runtime>> {
    // Проверяем основной движок сразу, чтобы не узнать об ошибке на звонке.
    // Нет сессии ChatGPT — не ошибка конфига: колонка и страница работают,
    // ключ или сессию добавляют после установки (страница, chatgpt-login.sh).
    if let Some(p) = chatgpt_session_missing(&c) {
        tracing::warn!(
            "{}",
            tr!(
                "нет сессии ChatGPT ({}): звонки ждут tools/chatgpt-login.sh",
                "no ChatGPT session ({}): calls wait for tools/chatgpt-login.sh",
                p.display()
            )
        );
    } else if let Some(p) = grok_session_missing(&c) {
        tracing::warn!("{}", no_grok_session(p));
    } else {
        engine::Engine::from_config(&c)?;
    }
    if let Some(p) = c.grok_bot.auth_file.clone() {
        let base = c.grok_bot.upstream.clone().unwrap_or_else(|| grok::API.into());
        tokio::spawn(keep_grok_session(p, base));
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
                tracing::error!(
                    "{}",
                    tr!("AirPlay не запущен: {e:#}", "AirPlay did not start: {e:#}")
                );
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
                tracing::error!(
                    "{}",
                    tr!("Spotify не запущен: {e:#}", "Spotify did not start: {e:#}")
                );
            }
        });
    }
    if rt.cfg.control.enabled {
        let r = Arc::clone(&rt);
        tokio::spawn(async move {
            if let Err(e) = control::serve(r).await {
                tracing::error!(
                    "{}",
                    tr!(
                        "управление по HTTP не запущено: {e:#}",
                        "HTTP control did not start: {e:#}"
                    )
                );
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
        Some(p) => {
            if let Ok(t) = std::fs::read_to_string(p) {
                dotvoice::lang::messages_from_config_text(&t);
            }
            config::Config::load(p)?
        }
        None => {
            let e = engine.ok_or_else(|| {
                anyhow::anyhow!(tr!(
                    "нужен --config или --engine mock",
                    "needs --config or --engine mock"
                ))
            })?;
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
                Ok(Some(s)) => tracing::debug!(
                    "{}",
                    tr!(
                        "сессия ChatGPT: ещё {} ч",
                        "ChatGPT session: {} h left",
                        s / 3600
                    )
                ),
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!("{}", tr!("сессия ChatGPT: {e:#}", "ChatGPT session: {e:#}"))
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(6 * 3600)).await;
    }
}

/// The same for Grok Bot: a sign-in left unused must not run out. A test
/// config renews against its test address, never the real service.
async fn keep_grok_session(path: PathBuf, base: String) {
    tokio::time::sleep(std::time::Duration::from_secs(120)).await;
    let Ok(http) = grok::http() else { return };
    loop {
        if path.is_file()
            && let Err(e) = grok::auth::fresh(&path, &http, &base).await
        {
            tracing::warn!("{e:#}");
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
