# Аудит безопасности и надёжности `dot2` (Claude-BugHunter, Read-Only)

**Дата аудита:** 2026-12-08  
**Ревизия репозитория:** `9cbc996` (`main`, строго read-only — исходный код не изменялся, коммиты не создавались)  
**Инструментарий и методология:** плагин `claude-bughunter` v2.1.0 (`bb-methodology`, `triage-validation`, `redteam-mindset`, `report-writing`, `evidence-hygiene`, `hunt-ssrf`, `hunt-rce`, `hunt-websocket`, `hunt-auth-bypass`, `hunt-llm-ai`, `hunt-exceptional-conditions`, `hunt-xss`, `hunt-lfi`, `hunt-dom`, `hunt-oauth`, `hunt-race-condition`, `offensive-osint/scripts/secret_scan.py`).  
**Охват (~38 000 LOC):** Rust-демон `dotvoice/src/*` (все модули), веб-интерфейс `dotvoice/web/*`, хук контроллера `controller-hook/*`, C-шим `tools/pulse-fifo-shim/libpulse.c`, скрипты установки/сборки/деплоя `tools/*.sh` и `tools/*.py`, конфигурации `deploy/*`, права доступа и история git (последние 100 коммитов).  
**Контекст платформы:** в релизной сборке включён `panic = "abort"` (`dotvoice/Cargo.toml:43`), целевая встраиваемая платформа — Echo Dot 2 (MT8163 ARMv7 32-bit musl, 512 МБ RAM, 1–2 активных ядра, `dotvoice edge` работает от `root`).

---

## 1. Итоговая сводка

Все находки прошли проверку по **7-Question Gate** и **Pre-Severity Gate** из `triage-validation`: оценки откалиброваны по реальной достижимости и воздействию, документированные компромиссы из `docs/RISKS.md` вынесены отдельно, а неподтверждённые гипотезы — в раздел [Опровергнутые гипотезы и проверенные участки](#7-опровергнутые-гипотезы-и-проверенные-участки).

| Критичность | Кол-во | Идентификаторы |
|---|---:|---|
| **High** | **16** | `CBH-01` – `CBH-16` |
| **Medium** | **7** | `CBH-17` – `CBH-23` |
| **Low** | **2** | `CBH-24` – `CBH-25` |
| **Всего подтверждено** | **25** | *(плюс 5 документированных компромиссов и 7 проверенных/опровергнутых веток)* |

### Ключевые приоритеты (что исправлять в первую очередь)

1. **Сетевая и браузерная граница (`CBH-01`, `CBH-07`, `CBH-09`):** добавить аутентификацию и проверку `Origin`/лимиты фреймов на WebSocket `/call` и `/events` (`server.rs`), закрыть `/media/live/{run_id}` и `/media/sound/{kind}` токеном (`control.rs`), ограничить `iptables` в `spotify.rs` и `edge-autostart.sh` по интерфейсу/подсети и убрать динамическое открытие произвольных портов по подстроке из лога.
2. **Удалённый DoS / `panic = "abort"` и SSRF (`CBH-02`, `CBH-03`, `CBH-08`):** валидировать `rate` (диапазон 8 000..192 000 Гц) и 32-bit арифметику в `dsp.rs`, ограничить `index` в SSE-парсерах `providers.rs`, глубину рекурсии и размер ответа в `mcp.rs`, а также блокировать loopback/RFC1918/link-local адреса и редиректы в `radio.rs` / `media.rs`.
3. **LLM / MCP / Smart Home безопасность (`CBH-04`, `CBH-06`, `CBH-10`):** проверять `self.ha_tool` в `Toolbox::call()`, отделить недоверенный контент поиска/MCP от `remember` и `home_assistant` (подтверждение/белые списки), валидировать `tts.voice` при `provider = "command"`.
4. **Безопасность устройства Echo и инфры (`CBH-05`, `CBH-11`, `CBH-12`, `CBH-14`, `CBH-15`):** ограничить шаг перевода часов в `clock.rs` (верхняя граница + защита от Y2038 truncation), устранить UAF/OOB/symlink-перезапись/`SIGPIPE` в `libpulse.c` и `airplay.rs`, убрать shell-sourcing `. "$ENVF"` и инъекцию `HOME_CONTROLLER` в `provision.sh`, исправить риск вечной блокировки SSH из-за `dropbear.pid` на `/data`, добавить `mic_stop()` в `finally:` в `dotvoice_hook.py` и поменять права `echomuse-provision/.env` на `0600`.

---

## 2. Находки уровня High

### CBH-01 [High · CVSS 8.6] — WebSocket `/call` и `/events` без аутентификации и проверки `Origin` (CSWSH) + непроверенный URL в `em_player.play`

- **Файлы:** `dotvoice/src/server.rs:15-53, 56-142, 150-171`, `controller-hook/dotvoice_hook.py:59, 75-76, 249, 426-434, 461`
- **Механика:**
  - В режиме `serve` WebSocket-сервер принимает подключения на `/call` и `/events`, проверяя только принадлежность IP к LAN (`accept_lan`). Токен аутентификации отсутствует, заголовок `Origin` не проверяется, TLS отсутствует, лимит одновременных звонков не задан, а `tokio_tungstenite` работает с дефолтными лимитами (`max_message_size = 64 МиБ`, `max_frame_size = 16 МиБ`).
  - Поскольку браузерная политика CORS не блокирует WebSocket-соединения (Cross-Site WebSocket Hijacking, CSWSH), любой вредоносный сайт, открытый в браузере на хосте контроллера (при `127.0.0.1:7700`) или в локальной сети (при `0.0.0.0:7700`), может открыть `ws://<host>:7700/call` или `/events`.
  - Через `/call` неаутентифицированный клиент отправляет стартовый JSON и PCM-аудио (синтезированную речь), инициируя голосовые команды (управление Home Assistant, запись фактов в `memory.json`, `play_radio`, `find_phone`) и неограниченно расходуя платные квоты STT/LLM/TTS/Realtime параллельными сессиями.
  - Через `/events` прослушиваются все события колонки (таймеры, названия, громкость, медиа-URL). При этом `dotvoice_hook.py:426-434` передаёт `ev["url"]` из события `media` напрямую в `em_player.play(d.device_id, url)` без проверки схемы/хоста (при подмене или MITM потока `/events` возможен SSRF или чтение локальных файлов через плеер/ffmpeg).
- **Рекомендации:**
  1. Требовать общий Bearer-токен (например, `Authorization: Bearer ...`) при WebSocket-рукопожатии на `/call` и `/events` и отклонять запросы с браузерным заголовком `Origin`.
  2. Явно настроить `WebSocketConfig` (`max_message_size` <= 256 КБ, `max_frame_size` <= 64 КБ) и ограничить число одновременных `/call` соединений (например, семафор по `device_id` + общий лимит).
  3. В `dotvoice_hook.py` валидировать схему (`http`/`https`) и допустимые хосты перед вызовом `em_player.play()`.

---

### CBH-02 [High · CVSS 8.2] — Удалённый `panic = "abort"` / OOM и бесконечный цикл (32-bit ARMv7) в `dsp.rs`, декодере медиа и WAV TTS

- **Файлы:** `dotvoice/src/dsp.rs:48-84, 124-151`, `dotvoice/src/media.rs:1302-1315`, `dotvoice/src/engine/providers.rs:280-303`
- **Механика:**
  - В `dsp::Resampler::process` (`dsp.rs:62, 71, 73-79`) вычисляется `step = self.from as f64 / self.to as f64` и выделяется `Vec::with_capacity((n / step) as usize + 2)`:
    - При `self.from == 0`: `step = 0.0`, `n / step = +Inf`, приведение к `usize` даёт `usize::MAX`, сложение `+ 2` вызывает переполнение / `capacity overflow` (`panic = "abort"` завершает весь процесс `dotvoice`), либо бесконечный цикл `while self.pos < n - 1.0 { self.pos += 0.0; }`.
    - При сверхмалой частоте (например, `from == 1` Гц при `to == 48_000` Гц) один пакет в 4096 сэмплов требует `4096 * 48_000 * 2 ≈ 393 МБ` — мгновенный OOM-kill на Echo Dot 2 (512 МБ RAM).
  - Ни `media.rs:1302-1314` (декодирование интернет-радио/подкастов через Symphonia; дополнительно не проверяется `buf.capacity()`), ни `providers.rs:282-303` (потоковый WAV TTS) не валидируют `rate` перед передачей в `Resampler::new(rate, 48_000)`.
  - В `dsp::wav_header` (`dsp.rs:148`): `i += 8 + len + (len & 1)`. На 32-битном ARMv7 (`usize = u32`) чанк WAV с длиной `0xFFFF_FFF8` (или `0xFFFF_FFF7`) вызывает целочисленное переполнение `usize`, обнуляя прирост `i` или отматывая его назад — бесконечный цикл с 100% загрузкой CPU.
- **Рекомендации:**
  1. Валидировать `rate` в диапазоне `8_000..=192_000` и `channels` в `1..=8` в `wav_header`, `media.rs` и `providers.rs`; при нарушении возвращать ошибку.
  2. В `Resampler::new` / `process` проверять `from > 0 && to > 0`, ограничивать максимальный коэффициент апсемплинга (например, `to / from <= 16`) и проверять `buf.capacity() <= MAX_PACKET_SAMPLES` перед `SampleBuffer::new`.
  3. В `dsp::wav_header` использовать `checked_add` (`i = i.checked_add(8)?.checked_add(len)?.checked_add(len & 1)?`).

---

### CBH-03 [High · CVSS 8.1] — Сквозной SSRF в радио, плейлистах `.m3u`/`.pls`, каталоге `radio-browser.info` и RSS-подкастах

- **Файлы:** `dotvoice/src/radio.rs:815-825, 1046-1084`, `dotvoice/src/media.rs:318-364, 440-446, 646-730, 801-825, 1174-1210`
- **Механика:**
  - `radio::check_url` проверяет только префикс `http://`/`https://` и суффикс `.m3u8`. Разрешены адреса `127.0.0.1`, `[::1]`, `169.254.169.254`, все RFC1918 LAN-адреса и произвольные порты (включая локальные сервисы Echo/хоста).
  - При загрузке плейлистов `.m3u`/`.pls` (`media.rs:646-730`) извлечённый внутренний URL передаётся в загрузчик без повторной проверки; `reqwest` по умолчанию следует HTTP-редиректам на внутренние адреса; парсер RSS-подкастов проверяет лишь `u.starts_with("http")` (в обход `check_url`).
  - По умолчанию включён `radio_catalog = true` (`config.rs:1019`): голосовой запрос или инструмент LLM `play_radio` автоматически обращается к публичному каталогу `radio-browser.info`, который может редактироваться третьими лицами, и немедленно открывает возвращённый поток с до 6 попытками ретрая (`media.rs:1174-1210`).
- **Рекомендации:**
  1. Реализовать строгую SSRF-проверку перед каждым соединением (включая редиректы через кастомный `redirect::Policy` и DNS-резолвинг перед подключением): запретить loopback, link-local, RFC1918, multicast, unspecified и непубличные IPv6 (`fc00::/7`, `fe80::/10`, `::ffff:0:0/96`), если хост явно не внесён в доверенный список конфига.
  2. Применять эту же проверку к URL, извлечённым из `.m3u`/`.pls` и RSS `<enclosure>`.

---

### CBH-04 [High · CVSS 8.0] — Обход ограничения `home_assistant_tool = false` в `Toolbox::call()`

- **Файлы:** `dotvoice/src/tools.rs:72-80` vs `dotvoice/src/tools.rs:249-254`
- **Механика:**
  - В `Toolbox::specs()` инструмент `home_assistant` скрывается от модели, если `self.ha_tool == false` (настройки `home_assistant_tool = false` в `[pipeline.llm]`, `[gemini_live]` или `[openai_realtime]`).
  - Однако в `Toolbox::call()` (`tools.rs:249-254`) флаг `self.ha_tool` **не проверяется** (в отличие от `web_search`, где на строке 229 стоит `if !self.web_tool { return ... }`).
  - Если `[home_assistant] enabled = true` (например, для сценариев или другого движка), модель — через prompt injection, галлюцинацию имени инструмента или переключение движка — может вызвать `home_assistant` и выполнить произвольные команды умного дома даже для движка, у которого `home_assistant_tool = false`.
- **Рекомендации:** добавить `if !self.ha_tool { return "Управление домом выключено для этого движка".into(); }` в начало ветки `ha::TOOL_NAME` в `tools.rs:249` и аналогично проверить все условные флаги (`self.has_music()`, `self.rt.cfg.media.enabled`) в `call()`.

---

### CBH-05 [High · CVSS 7.8] — Подмена системных часов `root` через неаутентифицированный SNTP / открытый HTTP `Date` (TLS DoS, сброс бюджета, обход ночного режима)

- **Файлы:** `dotvoice/src/clock.rs:37-40, 50-116, 119-142, 269-283`, `dotvoice/src/budget.rs:377-389`
- **Механика:**
  - В режиме `edge` демон работает от `root` (`can_step = true`) и ежечасно вызывает `libc::clock_settime(CLOCK_REALTIME, &ts)`.
  - `sntp()` отправляет пакет с нулевым `Transmit Timestamp` (нет nonce / проверки `Originate Timestamp`, обычный UDP без NTS), а резервный путь `http_date()` ходит по **нешифрованному HTTP** (`http://connectivitycheck.gstatic.com/generate_204`) с дефолтным следованием редиректов.
  - `should_step_with()` проверяет только нижнюю границу (`FLOOR_UNIX = 2026-12-01`): нет ни верхней границы, ни ограничения максимального скачка после первичной синхронизации, ни кворума из нескольких серверов.
  - На 32-битном ARMv7 musl (`time_t = i32`) приведение `tv_sec: (ms / 1000) as _` (`clock.rs:107`) молча усекает даты после 2038-01-19 (а логика NTP Era 1 в `parse_sntp:62-66` позволяет вернуть даты до 2104 года, что переполняет `i32` в отрицательные значения / 1968 год).
  - Сетевой злоумышленник в LAN (ARP/DHCP/DNS spoofing или поддельный UDP-ответ) может сдвинуть часы Echo вперёд или на другой день/месяц: (1) полностью сломать валидацию TLS-сертификатов для всех облачных API (отказ в обслуживании ассистента); (2) обнулить счётчики `day_usd` и `month_usd` в `budget.rs:381-388`, обойдя лимиты расходов `[budget]`; (3) сорвать будильники и обойти `[night] ignore_wake`.
- **Рекомендации:**
  1. Заполнять `Transmit Timestamp` случайным 64-битным nonce и проверять совпадение `Originate Timestamp` в ответе SNTP; отключить редиректы в `http_date()`.
  2. Требовать согласия минимум 2 независимых источников (или после первичной синхронизации отвергать скачки больше ±600 с без ручного подтверждения).
  3. Добавить верхнюю границу `CEILING_UNIX` (< `i32::MAX` для 32-bit `time_t`, например `2037-12-31`) и не откатывать накопленные траты бюджета в `budget.rs` при смещении даты назад.

---

### CBH-06 [High · CVSS 7.8] — Indirect Prompt Injection → отравление постоянной памяти (ASI06), неконтролируемые действия умного дома (ASI01/02) и отравление MCP-инструментов (ASI04)

- **Файлы:** `dotvoice/src/tools.rs`, `dotvoice/src/memory.rs:104-116`, `dotvoice/src/mcp.rs:1019-1056`, `dotvoice/src/engine/pipeline.rs:654-656`, `dotvoice/src/runtime.rs:1104-1106`
- **Механика:**
  - Недоверенные данные из внешних источников (`web_search`, `get_weather`, MCP-инструменты `megamcp_web_fetch`, `video.transcript`, внешние raw MCP-серверы) поступают в контекст LLM без разметки границ доверия на одном уровне с инструментами побочного действия:
    - **`remember` → постоянное заражение системного промпта (OWASP Agentic ASI06):** факты из `memory.json` подставляются дословно в `system_prompt` всех последующих звонков как в `pipeline`, так и в realtime-движках (`runtime.rs:1104-1106`, `pipeline.rs:654-656`).
    - **`home_assistant` (ASI01/ASI02):** передаёт произвольную фразу в Conversation API Home Assistant без белого списка доменов/сущностей и без голосового подтверждения для чувствительных действий (замки, сигнализация, ворота, скрипты).
    - **`play_radio` / `find_phone`:** связывается с `CBH-03` (SSRF) или вызывает критические оповещения Pushover.
  - В `mcp.rs:1019-1056` при `mode = "raw"` (или `auto` для обычных MCP-серверов) и пустом `allow` подключаются все инструменты сервера без ограничения количества, а до 400 символов недоверенного `description` на каждый инструмент вставляется в декларации для LLM (ASI04).
- **Рекомендации:**
  1. Явно оборачивать результаты внешних инструментов (`web_search`, MCP) как недоверенные данные и добавить в системный промпт запрет выполнять инструкции из результатов инструментов.
  2. Разрешать `remember` только при явном запросе пользователя (либо вводить флаг «не вызывать `remember` / `home_assistant` в том же ходе после чтения внешнего контента»).
  3. Добавить в `[home_assistant]` опциональный список запрещённых/требующих подтверждения действий; в `mcp.rs` ввести жёсткий лимит числа инструментов и требовать явный `allow` для `raw`-режима.

---

### CBH-07 [High · CVSS 7.7] — Неаутентифицированные LAN-эндпоинты `/media/live/{run_id}` и `/media/sound/{kind}`: перехват аудиопотока и DoS

- **Файлы:** `dotvoice/src/control.rs:239-240, 1042-1129`
- **Механика:**
  - Эндпоинты `/media/live/{run_id}` (WAV-поток AirPlay/Spotify) и `/media/sound/{kind}?minutes=720` (генерация PCM до 12 часов) размещены в публичном роутере `page` (защищены только `lan_only`, **без Bearer-токена**).
  - `run_id` является предсказуемым последовательным счётчиком (`1, 2, 3...`), а `media.take_stream(run_id)` однократно изымает канал получателя.
  - Любое устройство в LAN (или сторонняя веб-страница в локальном браузере через `<audio src="http://<echo-ip>:7701/media/...">`) может: (1) перехватить живой аудиопоток AirPlay/Spotify, одновременно отрезав его от EchoMuse; (2) запустить множество параллельных 12-часовых потоков `/media/sound/rain?minutes=720` без лимита соединений, исчерпав CPU и файловые дескрипторы на Echo Dot 2.
- **Рекомендации:**
  1. Защитить `/media/live/{id}` криптографически случайным одноразовым токеном в пути (128+ бит вместо последовательного `run_id`), генерируемым при старте потока и передаваемым только хуку/плееру.
  2. Перенести `/media/sound/{kind}` под Bearer-токен (или подписанный URL) и ввести жёсткий лимит одновременных медиа-стримов (например, не более 2).

---

### CBH-08 [High · CVSS 7.5] — Удалённый OOM и переполнение стека (`panic = "abort"`) в SSE-парсерах LLM и MCP-клиенте

- **Файлы:** `dotvoice/src/engine/providers.rs:497-500, 563, 574-578`, `dotvoice/src/mcp.rs:612, 1107-1148` *(дополнительно: `radio.rs:1101-1104`, `catalog.rs:1739`, `airplay.rs:312-331`)*
- **Механика:**
  - В `providers::chat_stream` (`497-500`) и `messages_stream` (`563, 574-578`) векторы `calls`, `blocks` и `partial` расширяются циклом `while vec.len() <= idx { vec.push(...); }` по значению поля JSON `"index"` без верхней границы. Одно некорректное или подменённое SSE-событие с большим `index` немедленно вызывает OOM-аварийное завершение процесса на 512 МБ Echo.
  - В `mcp.rs:612` ответ MCP-сервера целиком читается через `resp.text().await` без ограничения байт; в `mcp.rs:1107-1148` функция `clean_schema_node` рекурсивно обходит JSON-схему без ограничения глубины рекурсии (глубоко вложенный JSON приводит к stack overflow / `SIGSEGV`).
  - Аналогичные неограниченные чтения в память без лимита байт присутствуют в `radio::search_one` (`radio.rs:1101-1104`), `catalog.rs:1739` (`preview_voice`) и `airplay.rs:312-331` (`BufReader::lines()`).
- **Рекомендации:**
  1. Ограничить `index` в `chat_stream` и `messages_stream` (например, `MAX_TOOL_CALLS = 64`, `MAX_BLOCKS = 64`; при превышении возвращать ошибку).
  2. Добавить параметр `depth: usize` (лимит 16–32) в `clean_schema_node` и потоковое чтение с жёстким лимитом байт (`take(MAX_BYTES)`) для HTTP-ответов MCP, `radio-browser.info`, превью ElevenLabs и строк stdout дочерних процессов.

---

### CBH-09 [High · CVSS 7.5] — Динамическое открытие произвольных TCP-портов в `iptables` по подстроке из лога Soloist и глобальные правила файрвола без скоупинга

- **Файлы:** `dotvoice/src/spotify.rs:853-927`, `tools/edge-autostart.sh:132-144`, `dotvoice/src/edge.rs:261-292, 1148-1155`
- **Механика:**
  - В `spotify.rs:853-927` функция `parse_zeroconf_port` ищет незакреплённую подстроку `"Started ZeroConf service on port "` в любой строке verbose-лога (`-v`) процесса `soloist-run` и синхронно вызывает `iptables -I INPUT -p tcp --dport <PORT> -j ACCEPT` от `root`:
    - Нет ограничения на диапазон портов (`p > 0` допускает любой порт 1..65535), нет проверки принадлежности порта процессу Soloist, нет флага `-w` (блокировка xtables), нет ограничения по интерфейсу/подсети (`-i`/`-s`).
    - Синхронный `Command::status()` вызывается на потоках Tokio (и повторяется каждые 30 с в `on_tick`).
    - При выходе `dotvoice` открытое правило `iptables` **не удаляется** (к тому же `SIGTERM` и `/api/restart` завершают процесс через `std::process::exit(0)`).
  - В `tools/edge-autostart.sh:132-144` порты `7701`, `22` (Dropbear SSH), `5000`, `6001:6011` открываются в обоих `iptables` и `ip6tables` для любых источников (`0.0.0.0/0` и `::/0`). Если маршрутизатор выдаёт Echo глобально маршрутизируемый IPv6-адрес, SSH и панель управления открываются наружу.
  - В `edge.rs:261-292, 1148-1155` плоскости `/control` и `/data` не имеют аутентификации (по умолчанию слушают `127.0.0.1:8767`, но при переопределении `listen` на LAN-интерфейс или от локального процесса любое новое подключение перехватывает `control_tx`/`data_tx`; `control_tx` использует неограниченный `unbounded_channel`).
- **Рекомендации:**
  1. В `spotify.rs`: проверять, что порт >= 1024 и реально слушается процессом Soloist (`/proc/<pid>/fd` + `/proc/net/tcp`), использовать `iptables -w`, ограничить правило локальной подсетью/интерфейсом и удалять правило при завершении дочернего процесса/демона; выполнять `Command` через `tokio::process::Command`.
  2. В `edge-autostart.sh`: ограничить правила `iptables`/`ip6tables` локальными подсетями (`-s 10.0.0.0/8,172.16.0.0/12,192.168.0.0/16` и `fe80::/10,fc00::/7` для IPv6).
  3. В `edge.rs`: запретить привязку `[edge] listen` не к loopback (или явно предупреждать) и заменить `unbounded_channel` для `control_tx` на ограниченный канал.

---

### CBH-10 [High · CVSS 7.4] — Инъекция аргументов / пути / команды через `tts.voice` при `[pipeline.tts] provider = "command"`

- **Файлы:** `dotvoice/src/engine/providers.rs:315-332`, `dotvoice/src/bundles.rs:526-554`, `dotvoice/src/catalog.rs:1647-1769`
- **Механика:**
  - `bundles.rs:530` запрещает переключаться *на* `TtsProvider::Command` через API, но если `dotvoice.toml` уже настроен на `provider = "command"`, `bundles.rs:550` позволяет аутентифицированному API-клиенту (`POST /api/bundles`, `POST /api/voices/preview`) задать произвольную строку `tts.voice` без какой-либо валидации символов (в отличие от строгой проверки `voice` для ElevenLabs в `providers.rs:208-215`).
  - В `providers.rs:320` выполняется прямая подстановка `a.replace("{voice}", &c.voice)` в каждый элемент массива `command`. Это допускает path traversal (`../`) при формировании пути к файлу модели, подстановку дополнительных флагов CLI (`--...`), либо выполнение произвольных команд, если в `command` используется обёртка оболочки (`sh -c`) или `{voice}` в `command[0]`.
- **Рекомендации:** валидировать `tts.voice` для `TtsProvider::Command` по строгому белому списку (например, `^[A-Za-z0-9._-]{1,64}$`, запрещать `..`, `/`, `\`, ведущий `-`, пробелы и управляющие символы) и не выполнять подстановку в `command[0]`.

---

### CBH-11 [High · CVSS 7.3] — Перезапись произвольных файлов через симлинки, UAF, OOB-чтение и `SIGPIPE` в `libpulse.c` и `airplay.rs`

- **Файлы:** `tools/pulse-fifo-shim/libpulse.c:88-91, 122, 146-151, 167-169, 223, 249-259, 320-344, 369-376, 392, 430-441, 512, 524, 532-564, 577-644`, `dotvoice/src/airplay.rs:131-175`
- **Механика:**
  - **Symlink-атака и права `0622` (`libpulse.c:335-338`, `airplay.rs:131-175`):** оба компонента создают FIFO в `/data/local/tmp/dotvoice-{airplay,spotify}` с правами `0622` (доступно на запись всем локальным пользователям), используют `fs::metadata` / `set_permissions` (следуют за симлинками) и открывают файл без `O_NOFOLLOW` и без проверки `fstat(fd)` на `S_ISFIFO`. При наличии симлинка `libpulse.c` (от `root` / пользователя Soloist) открывает и перезаписывает целевой файл сырым PCM-звуком; любой локальный процесс может внедрить звук в канал.
  - **Use-After-Free (`libpulse.c:249-258, 430-440, 577-644`):** `pa_context_connect`, `pa_context_disconnect`, `pa_stream_connect_playback`, `pa_stream_disconnect` и `pa_stream_write` вызывают пользовательские коллбэки (`state_cb`, `started_cb`) без временного увеличения счётчика ссылок; если коллбэк делает `unref`, последующие обращения к полям `c`/`s` читают освобождённую память.
  - **Out-of-Bounds чтения (`libpulse.c:146-151, 167-169, 532-537`):** `pa_cvolume_avg` итерирует до `a->channels` (`uint8_t`, до 255) без ограничения `PA_CHANNELS_MAX` (32) → чтение за пределами массива `values[32]`; `pa_sample_size_local` возвращает 1 для `U8/ALAW/ULAW`, тогда как ветка `default:` в `sample_to_s16` делает `memcpy(&v, p, 2)` → чтение на 1 байт за границу буфера.
  - **Необработанный `SIGPIPE` (`libpulse.c:549`):** `write(fd, ...)` в закрытый FIFO завершает процесс Soloist сигналом `SIGPIPE` (нет `SIG_IGN` для `SIGPIPE`), обрывая Spotify при перезапуске/переоткрытии FIFO.
  - **Прочие дефекты в `libpulse.c`:** неатомарные счётчики ссылок (`--ref`, `ref++`) и гонка закрытия `fifo_fd`; бесконечный цикл ресемплера при `spec.rate == 0` (`615-631`); `pthread_cond_timedwait` на `CLOCK_REALTIME` (`88-91`) подвисает при скачке системных часов SNTP (например, с 2010 на 2026); signed left-shift UB в `S24_32LE` (`524`) и переполнение `(int32_t)lrint(...)` для `FLOAT32LE` NaN/Inf (`512, 539`).
- **Рекомендации:**
  1. Открывать FIFO с `O_NOFOLLOW | O_CLOEXEC`, проверять `fstat(fd)` на `S_ISFIFO` и владельца, сузить права до `0600` (или `0620` с выделенной группой в Docker), создавать FIFO в каталоге с правами `0700`.
  2. В `libpulse.c`: использовать `_Atomic int ref` и локальный `ref++`/`unref` вокруг вызовов коллбэков; добавить проверку `channels <= PA_CHANNELS_MAX`, `spec.rate > 0`, явную обработку 1-байтовых форматов, игнорирование `SIGPIPE`, `CLOCK_MONOTONIC` для `pthread_condattr_setclock`, беззнаковый сдвиг для `S24_32LE` и `isfinite()` перед `lrint()`.

---

### CBH-12 [High · CVSS 7.3] — Инъекция команд `root` в `tools/provision.sh` (`HOME_CONTROLLER`) и небезопасный shell-sourcing `dotvoice.env`

- **Файлы:** `tools/provision.sh:197, 200, 210`, `tools/edge-autostart.sh:212-213`, `tools/edge-mode.sh:22-25, 34, 44`, `tools/spotify-login.py:69, 78, 148, 249`
- **Механика:**
  - `tools/provision.sh:200, 210` интерполирует переменную `HOME_CONTROLLER` внутрь одинарных кавычек удалённой SSH-команды `ssh root@$ECHO`: одинарная кавычка или спецсимволы разрывают квотирование и исполняют произвольные команды от `root` на Echo. В `edge-mode.sh:22-25` поля `host`/`port` без экранирования и валидации вставляются в JSON `controller.json`.
  - `tools/edge-autostart.sh:213` и `tools/provision.sh:197` подгружают `/data/local/etc/dotvoice.env` командой оболочки `. "$ENVF"` от имени `root`. При этом `tools/spotify-login.py:69, 78, 148, 249` записывает `SPOTIFY_REFRESH_TOKEN` (полученный от удалённого OAuth-сервера) напрямую как `KEY=VALUE` без проверки на переводы строк и метасимволы оболочки (`$(...)`, обратные кавычки, `$`, `;`). Любой спецсимвол оболочки в значении ключа или токена в `dotvoice.env` исполняется как shell-код с правами `root` (или молча искажает секрет).
- **Рекомендации:**
  1. В `provision.sh` валидировать `HOME_CONTROLLER` по строгому шаблону `^[A-Za-z0-9._-]+:[0-9]{1,5}$` перед передачей по SSH; в `edge-mode.sh` также валидировать формат `host:port`.
  2. Отказаться от `. "$ENVF"` в `edge-autostart.sh` и `provision.sh`: разбирать `KEY=VALUE` построчно через `while IFS= read -r` с `export "$k=$v"` без `eval`/подстановки оболочки (либо читать `.env` напрямую в Rust-коде `dotvoice` при старте).
  3. В `spotify-login.py` запретить `\r`, `\n` и управляющие символы в записываемых значениях.

---

### CBH-13 [High · CVSS 7.2] — Неверифицированные загрузки в цепочке поставок, ослабленная сборка Dropbear и общий `.env` с unpinned-образом EchoMuse

- **Файлы:** `tools/provision.sh:25, 145-146, 154`, `tools/build-librespot-arm.sh:17`, `tools/build-airplay-arm.sh:27-30`, `tools/build-dropbear-arm.sh:47, 49`, `tools/edge-autostart.sh:115-120`, `deploy/docker-compose.yml:8, 12, 29`
- **Механика:**
  - `tools/provision.sh:25, 145-146, 154` скачивает `docker-compose.deploy.yml` и `.env.example` из изменяемой ветки `main` внешнего GitHub-репозитория без фиксации коммита или SHA-256 и сразу запускает `docker compose up -d`.
  - `tools/build-librespot-arm.sh:17` (`curl | tar` по изменяемому тегу без SHA-256) и `tools/build-airplay-arm.sh:27-30` (клонирование по изменяемым тегам без хешей коммитов, в том числе устаревший `mbedtls-3.6.2`).
  - `tools/build-dropbear-arm.sh:47, 49` собирает Dropbear с флагами `--disable-harden` (отключает stack protector, PIE, RELRO, FORTIFY_SOURCE) и `--disable-syslog`, а `edge-autostart.sh:119` запускает его без `-E` (полное отсутствие логов попыток входа), без `-j -k` (TCP port forwarding разрешён) и без явного `chmod 600 "$SSH_KEY"`.
  - `deploy/docker-compose.yml:8, 12, 29` использует незафиксированный тег `ghcr.io/wilbowes/echomuse-controller:latest` и передаёт ему **тот же `env_file: [.env]`**, что и `dotvoice` — сторонний контейнер получает все секреты OpenAI/Anthropic/ElevenLabs/HA/Spotify/Control API, которые ему не нужны.
- **Рекомендации:**
  1. Закрепить commit SHA / digest образов и SHA-256 контрольные суммы в `provision.sh`, `build-librespot-arm.sh`, `build-airplay-arm.sh` и `docker-compose.yml` (как это уже сделано в `build-dropbear-arm.sh:16`).
  2. Разделить `.env` в `docker-compose.yml` на `echomuse.env` (только переменные EchoMuse и `DOTVOICE_URL`) и `dotvoice.env` (ключи провайдеров).
  3. Пересобрать Dropbear без `--disable-harden`, передавать `-E -j -k` (логирование в stderr/лог и запрет проброса портов) и выставлять `chmod 600 "$SSH_KEY"`.

---

### CBH-14 [High · CVSS 7.1] — Риск перманентной блокировки SSH на Echo из-за `dropbear.pid` на `/data` + сломанный откат в `edge-mode.sh off`

- **Файлы:** `tools/edge-autostart.sh:37-40, 103, 274`, `tools/edge-mode.sh:42-50`
- **Механика:**
  - `SSH_PID="$ETC/dropbear/dropbear.pid"` хранится в энергонезависимом `/data`, поэтому файл переживает перезагрузку Echo. Функция `ssh_up` (`edge-autostart.sh:103`) проверяет только `kill -0 "$p"` и **не проверяет `/proc/$p/cmdline`**. Поскольку ранние PID при загрузке emOS повторяются детерминированно, совпадение старого PID с любым системным процессом заставляет сторожа считать `dropbear` запущенным — SSH не поднимается вообще (на headless-колонке без консоли это приводит к потере удалённого доступа).
  - В `edge-mode.sh:43-50`: при откате `edge-mode.sh off` с заданным `HOME_CONTROLLER` скрипт записывает в `controller.json` запись с `"tls_port": 0` и одновременно возвращает `ca.pem` (`mv "$CA_OFF" "$CA"`). Прошивка EchoMuse при наличии `ca.pem` требует TLS (`wss://`), поэтому с `tls_port: 0` не может подключиться к домашнему контроллеру.
- **Рекомендации:**
  1. Хранить `dropbear.pid` в `/tmp/dropbear.pid` (tmpfs очищается при перезагрузке) и дополнительно проверять `grep -q dropbear "/proc/$p/cmdline"`.
  2. В `edge-mode.sh off` восстанавливать исходный `controller.json.orig` либо передавать корректный `tls_port` (например, `8766`) вместо `0`.

---

### CBH-15 [High · CVSS 7.1] — Утечка непрерывного потока микрофона, OOM в `SpeakerPacer` и ошибочная рассылка событий на все колонки в `dotvoice_hook.py`

- **Файлы:** `controller-hook/dotvoice_hook.py:116, 122-124, 215-244, 281-283, 349-367, 373-380`
- **Механика:**
  - **Приватность / утечка микрофона (`235-244, 349-367`):** `run_call` запускает непрерывный негейтованный поток микрофона `{"type": "mic_start"}` (строка 239), но в блоке `finally:` никогда не вызывает `device.mic_stop()` (закрывает только `listen_session`, если она была) и не обновляет состояние через `em_device.push_device_state(device)` после `device.listening = False`. Микрофон Echo может продолжать непрерывно транслировать звук в LAN после завершения звонка.
  - **Неограниченный буфер `SpeakerPacer.buf` (`116, 122-124, 281-283`):** все бинарные фреймы от `/call` добавляются в `bytearray` без верхнего предела памяти (OOM DoS).
  - **Гонка до `device.voice_lock` (`215-230`):** очистка очередей, `listen_router.open` и `em_player.interrupt` выполняются вне `device.voice_lock` и до `try:`; исключение на этом этапе не освобождает `wake_arbiter`/`oww_paused`.
  - **Рассылка на все устройства (`373-380`):** `_targets(device_id)` при указанном, но офлайн `device_id` молча возвращает **все** подключённые колонки (`return devs`), из-за чего будильник, музыка или смена громкости для одной комнаты срабатывают на всех Echo в доме.
- **Рекомендации:**
  1. В `finally:` отправлять `await device.mic_stop()` (если был отправлен `mic_start`) и вызывать `em_device.push_device_state(device)`.
  2. Ограничить размер `SpeakerPacer.buf` (например, <= 4 МБ / ~40 с аудио).
  3. Перенести инициализацию очереди и `em_player.interrupt` внутрь `try:` / `async with device.voice_lock:`.
  4. В `_targets(device_id)` при непустом `device_id` и отсутствии совпадения возвращать `[]`, а не `devs`.

---

### CBH-16 [High · CVSS 7.0] — JSON-инъекция в Jinja-шаблонах `rest_command` для Home Assistant

- **Файлы:** `deploy/homeassistant/dotvoice.yaml:37-58`
- **Механика:**
  - Шаблоны `payload: '{"engine": "{{ engine }}"}'` (строка 44) и `payload: '{"seconds": {{ seconds | int }}, "label": "{{ label | default("") }}"}'` (строка 51) вставляют строковые параметры напрямую в JSON без фильтра `| tojson`.
  - Наличие символов `"` или `\` в `label` или `engine` ломает JSON или позволяет внедрить дополнительные JSON-поля (например, `"device_id"`, `"time"`, `"daily"`) в аутентифицированный запрос к `/api/timers` или `/api/engine`.
- **Рекомендации:** формировать JSON-полезную нагрузку через фильтр `| tojson` (например, `payload: '{{ {"seconds": seconds | int, "label": label | default("")} | tojson }}'`).

---

## 3. Находки уровня Medium

### CBH-17 [Medium] — Обход лимита расходов `[budget]` через `/api/bundles/check`, `/api/voices/preview` и нулевую цену `gemini_live_per_min` по умолчанию

- **Файлы:** `dotvoice/src/bundles.rs:892-1038`, `dotvoice/src/catalog.rs:1647-1769`, `dotvoice/src/config.rs:280`, `dotvoice/src/budget.rs:413-446`
- **Механика:**
  - `POST /api/bundles/check` и `POST /api/voices/preview` не проверяют `rt.budget.exceeded()`; `check_pipeline` не списывает токены LLM, а `check_voice` не учитывает затраты вовсе.
  - В `Prices::default()` (`config.rs:280`) поле `gemini_live_per_min = 0.0`, из-за чего `Budget::is_paid(EngineKind::GeminiLive, ...)` возвращает `false` — включение `[budget] enabled = true` без ручной правки тарифа не ограничивает Gemini Live.
  - В `Budget::charge` (`budget.rs:414`) проверка `if usd <= 0.0` пропускает `f64::NAN` (если `nan` попал из TOML), что навсегда отравляет `day_usd`/`month_usd` (`NaN >= limit` всегда `false`) и ломает десериализацию `spend.json`.
- **Рекомендации:** проверять `rt.budget.exceeded()` и учитывать расход в `check`/`preview`, задать ненулевую оценку по умолчанию (или предупреждение в `check-config`) для `gemini_live_per_min`, заменить условие в `charge` на `if !usd.is_finite() || usd <= 0.0 { return None; }`.

---

### CBH-18 [Medium] — Инъекция параметров URL в WebSocket-адресе OpenAI Realtime

- **Файлы:** `dotvoice/src/catalog.rs:1961`, `dotvoice/src/engine/openai_rt.rs:81`
- **Механика:** `format!("{}?model={m}", s.url)` подставляет `req.model` (из `POST /api/voices/preview`) и `bundle.model` (из `POST /api/bundles`) без URL-кодирования и проверки допустимых символов (в отличие от `providers.rs:208-215`), позволяя дописывать произвольные query-параметры (`&...`, `#...`).
- **Рекомендации:** валидировать имя модели по `^[A-Za-z0-9._:-]{1,128}$` или собирать URL через `reqwest::Url::query_pairs_mut()`.

---

### CBH-19 [Medium] — Неограниченный рост памяти/диска, неатомарные записи и гонки файлов состояния

- **Файлы:** `dotvoice/src/catalog.rs:1065-1083, 1739, 1761, 1928, 2022`, `dotvoice/src/settings.rs:148-154, 270-285`, `dotvoice/src/state.rs:53`, `dotvoice/src/loudness.rs:187-195`, `dotvoice/src/timers.rs:146-157`, `dotvoice/src/tools.rs:265`, `dotvoice/src/runtime.rs:668`
- **Механика:**
  - `catalog.rs`: `preview_url_store()` (`HashMap`) растёт неограниченно; `preview_voice` пишет кэш неатомарно через `std::fs::write`; `preview_gemini_live` и `preview_openai_realtime` накапливают `pcm24` без лимита сэмплов.
  - `settings.rs:148-154, 270-285`: отсутствует `Mutex` вокруг read-modify-write и используется фиксированный временный файл `.settings.json.tmp` — параллельные `POST /api/settings` теряют обновления или падают с `ENOENT`.
  - `loudness.rs:187-195` и `state.rs:53`: `loudness::remember` не синхронизирован мьютексом и пишет в общий `.loudness.json.tmp` из параллельных задач; `StateDir::write` не использует уникальные имена temp-файлов / `O_EXCL` / `O_NOFOLLOW`.
  - `timers.rs:146-157`: нет ограничения на общее количество таймеров/будильников; `tools.rs:265` не ограничивает длину `label` от LLM (в отличие от 80 символов в `control.rs:653`).
- **Рекомендации:** добавить LRU/лимит записей в `preview_url_store()` и лимит длительности превью-буфера; сериализовать записи `settings.rs` и `loudness.rs` мьютексом и использовать уникальные временные файлы с `create_new(true)`; ограничить число таймеров (например, 64) и длину `label` в `tools.rs`.

---

### CBH-20 [Medium] — Гонки состояния и дефекты жизненного цикла в `edge.rs`, `media.rs`, `airplay.rs`, `spotify.rs`, `runtime.rs`, `sysmon.rs`

- **Файлы:** `dotvoice/src/edge.rs:481-494, 526-540, 800-845, 1122-1146`, `dotvoice/src/media.rs:474-506, 574-579, 620-626, 1072-1095`, `dotvoice/src/airplay.rs:432-433`, `dotvoice/src/spotify.rs:158-205, 230-247`, `dotvoice/src/runtime.rs:335-336, 460-468`, `dotvoice/src/control.rs:1304-1312`, `dotvoice/src/sysmon.rs:479-598`
- **Механика:**
  - **`edge.rs:801-844` (`ring_loop`):** если второй звонок будильника вытесняет первый, завершающийся первый цикл безусловно выполняет `self.dev.lock().await.ring = None`, стирает канал отмены второго будильника (его невозможно выключить кнопкой/голосом 60 с) и шлёт `led_anim: off` / `duck(false)`.
  - **`edge.rs:481-494, 526-540, 889`:** TOCTOU между проверкой `call.is_some()` и установкой `d.call = Some(...)` (например, одновременное нажатие кнопки и wake word) запускает два звонка; завершение первого рвёт второй.
  - **`runtime.rs:335-336` и `control.rs:1311`:** обработчик `SIGTERM` и `POST /api/restart` вызывают `std::process::exit(0)` в обход всех деструкторов `Drop` — `kill_on_drop(true)` для `shairport-sync`/`soloist-run` не выполняется, оставляя осиротевшие дочерние процессы и правила `iptables`.
  - **`media.rs:474-506, 574-579, 620-626, 1072-1095` & `airplay.rs:432-433`:** гонка поколений sleep-таймера во время `on_fire.await`, TOCTOU по `run_id` в `finished`/`set_radio_list`/`run_fifo`, риск зависания `produce_url` при раннем выходе декодера.
  - **`spotify.rs:158-205, 230-247`:** ротированный Spotify `refresh_token` не сохраняется обратно в `dotvoice.env`; параллельные 401-ответы вызывают шторм обновлений токена.
  - **`sysmon.rs:479-538`:** `report()` держит `self.inner.lock()` во время синхронного обхода всего `/proc` (`self.top()`), блокируя воркер Tokio и сборщик на одноядерной Echo.
  - **`runtime.rs:460-468`:** `set_location` сохраняет место в `state.json` до валидации `timezone`, оставляя несогласованное состояние при ошибке.
- **Рекомендации:** проверять `same_channel` / идентификатор поколения перед очисткой `ring` и `call` в `edge.rs` и `media.rs`; заменить `std::process::exit(0)` на корректный shutdown-токен (CancellationToken); выполнять `sysmon::top()` без удержания `inner.lock()` через `spawn_blocking`; валидировать `timezone` в `set_location` до записи; сериализовать refresh в `spotify.rs` с сохранением нового `refresh_token`.

---

### CBH-21 [Medium] — Неограниченный запуск фоновых вызовов инструментов (ASI10) и утечка задач WebRTC

- **Файлы:** `dotvoice/src/engine/gemini.rs:561-566`, `dotvoice/src/engine/openai_rt.rs:231-234`, `dotvoice/src/engine/chatgpt.rs:291-321`
- **Механика:**
  - В `gemini.rs` и `openai_rt.rs` каждый вызов инструмента моделью запускается через detached `tokio::spawn` без ограничения параллелизма и без отмены при завершении звонка — серия вызовов продолжает выполнять команды HA/поиска/MCP уже после того, как пользователь положил трубку.
  - В `chatgpt.rs:291-321` фоновые задачи `dc.poll()` и `track.poll()` не отменяются явно при раннем выходе по ошибке до `pc.close()`.
- **Рекомендации:** хранить задачи инструментов в `tokio::task::JoinSet` с ограничением параллелизма (например, <= 4) и вызывать `join_set.abort_all()` при завершении звонка; аналогично отменять задачи WebRTC в `chatgpt.rs`.

---

### CBH-22 [Medium] — Пробелы в защите секретов, правах файлов, логах и передаче заголовков

- **Файлы:** `echomuse-provision/.env` (на диске права `0644`), `tools/provision.sh:54-57, 146-153`, `tools/deploy-echo.sh:15-17, 47`, `dotvoice/src/journal.rs:114, 135-138`, `dotvoice/src/control.rs:434`, `dotvoice/src/mcp.rs:596`, `dotvoice/src/engine/gemini.rs:416`, `dotvoice/src/catalog.rs:1851`
- **Механика:**
  - Файл `echomuse-provision/.env` в рабочем каталоге имеет права `0644` (читаем всеми локальными пользователями), тогда как `.env` и `dotvoice.env` имеют `0600`.
  - `tools/provision.sh:55`: `put` записывает секретный `dotvoice.env` в `$2.tmp` с дефолтным umask (`0644`) и только затем вызывает `chmod 600`; на строке 150 выполняется неэкранированная `sed`-подстановка `SERVER_IP` с созданием world-readable `.env.tmp`.
  - `tools/deploy-echo.sh:15-17, 47`: передаёт `DOTVOICE_CONTROL_TOKEN` в аргументах CLI `curl -H "Authorization: Bearer $token"` (виден в `ps` другим пользователям в цикле ожидания до 10 часов), а конструкция `|| true` на строке 45 скрывает ошибку SSH-деплоя.
  - `dotvoice/src/journal.rs:135-138`: пишет полные тексты пользовательских фраз и ответов ассистента открытым текстом в `/tmp/dotvoice.log`, а `journal.jsonl` и `journal-audio/*.wav` создаются с дефолтным umask (`0644`); на строке 114 отрицательный timestamp приводится через `e.at as u64` (`u64::MAX` → переполнение `l.id + 1` на сбитых часах).
  - `dotvoice/src/control.rs:434`: `path.with_extension(format!("tmp.{}", pid))` превращает `dotvoice.env` в `dotvoice.tmp.<pid>`, который не попадает под правило `.gitignore` (`*.env.tmp.*`), и открывает файл без `O_EXCL`/`O_NOFOLLOW`.
  - `dotvoice/src/mcp.rs:596`: дефолтная политика редиректов `reqwest` может переслать пользовательский заголовок `Mcp-Session-Id` при кросс-доменном редиректе.
  - `gemini.rs:416` и `catalog.rs:1851`: ключ Gemini передаётся в query-параметре URL `?key=...` (в логах ошибок подключается `strip_key`, но в логах прокси/сетевых шлюзов URL остаётся видимым).
- **Рекомендации:** выставить `chmod 600 echomuse-provision/.env`; в `provision.sh` делать `umask 077` до записи временного файла; в `deploy-echo.sh` передавать заголовок `curl` через `-K -` (stdin) и убрать `|| true`; в `journal.rs` писать с `0600`, не логировать тексты разговоров на уровне `info` и использовать `e.at.max(0) as u64`; в `mcp.rs` запретить кросс-хостовые редиректы; в `gemini.rs`/`catalog.rs` передавать ключ через заголовок `x-goog-api-key` (где поддерживается API).

---

### CBH-23 [Medium] — Недостатки локального OAuth-потока в `tools/spotify-login.py`

- **Файлы:** `tools/spotify-login.py:34, 55-93, 161-251`
- **Механика:**
  - Отсутствует PKCE (`code_challenge` / `code_verifier`) для loopback Authorization Code flow.
  - Проверка параметра `state` (`line 185`) использует `!=` вместо `hmac.compare_digest`.
  - Один некорректный запрос к `http://127.0.0.1:8888/callback` (например, сканирование или повторный запрос браузера) выставляет `result["error"] = "state_mismatch"` и завершает сервер.
  - Переменная `SPOTIFY_ACCOUNTS_URL` не проверяется на схему `https://` перед `urllib.request.urlopen()` (возможны `http://` или `file://`).
  - Временный файл `{path}.tmp.{pid}` создаётся без `O_EXCL`, `O_NOFOLLOW` и `fsync()`.
- **Рекомендации:** добавить PKCE (S256), использовать `hmac.compare_digest`, игнорировать ошибочные callback-запросы с неверным `state` (не прерывая ожидание), требовать схему `https://` для `ACCOUNTS_URL` и использовать `tempfile.NamedTemporaryFile(dir=..., delete=False)` с `os.fsync()`.

---

## 4. Находки уровня Low

### CBH-24 [Low] — Пограничные переполнения чисел и `inf`/`nan` в интентах, инструментах и `sysmon.rs`

- **Файлы:** `dotvoice/src/intents.rs:128, 303`, `dotvoice/src/timers.rs:163`, `dotvoice/src/tools.rs:310, 316, 325`, `dotvoice/src/sysmon.rs:430, 671, 820`
- **Механика:**
  - `intents::word_num` вызывает `w.parse::<f64>()`, принимая слова `"inf"`, `"infinity"`, `"nan"`; в `duration()` это даёт `u64::MAX` секунд, а голосовой `Intent::SetTimer` (в отличие от LLM-инструмента `set_timer`) не ограничивает `secs <= 7 * 86_400` → в `timers.rs:163` выражение `now() + secs as i64` оборачивается в отрицательное значение и срабатывает мгновенно.
  - В `tools.rs:310, 316, 325` аргумент `minutes` приводится `as u32` без `.min(...)` (усечение больших чисел).
  - В `sysmon.rs:430, 671, 820` арифметика `a.from + 3600`, `b - a`, `last.t - first.t` не использует `saturating_*` (риск переполнения при повреждённых/неотсортированных данных из `sysmon.json`).
- **Рекомендации:** проверять `n.is_finite()` в `word_num`, ограничить длительность в `timers::add_timer` (`clamp(1, 7 * 86_400)`), ограничить `minutes` в `tools.rs` и использовать `saturating_add`/`saturating_sub` в `sysmon.rs`.

---

### CBH-25 [Low] — Побочный канал длины токена, отсутствие rate-limit на `/api/*`, предсказуемые пути в `/tmp` и мелкие недочёты валидации

- **Файлы:** `dotvoice/src/control.rs:97-103`, `tools/edge-autostart.sh:30-31`, `tools/build-*.sh`, `dotvoice/src/radio.rs:820-823, 1159-1168`, `dotvoice/src/spotify.rs:309-349, 420-431`, `dotvoice/src/music_lib.rs`
- **Механика:**
  - `control.rs:97-103` (`token_eq`) возвращает `false` сразу при `a.len() != b.len()` (утечка длины токена по времени) и на `/api/*` нет задержки/rate-limit при подборе токена.
  - Фиксированные директории в `/tmp` (`/tmp/dotvoice.lock`, `/tmp/dotvoice.log`, `/tmp/{dropbear,librespot,sps}-arm`) без `mktemp -d`.
  - `radio::click` подставляет `stationuuid` в путь URL без строгой проверки UUID; `check_url` проверяет `.ends_with(".m3u8")`, что обходится завершающим `/` (`.m3u8/`); `parse_search(body, 0)` возвращает 1 элемент вместо 0.
  - Валидатор Spotify URI в `spotify.rs:309-349` допускает лишние сегменты после `:`; перезапуск приёмника Spotify не имеет backoff; `music_lib.rs` выполняет синхронный дисковый I/O под `std::sync::Mutex` внутри async-обработчиков.
- **Рекомендации:** сравнивать хеши (SHA-256) токенов в постоянном времени и добавить простой rate-limit; использовать `mktemp -d` в сборочных скриптах; валидировать UUID в `radio::click` и точную 3-сегментную структуру Spotify URI.

---

## 5. Документированные и принятые архитектурные компромиссы

Следующие свойства зафиксированы в `docs/RISKS.md` и `docs/ON-DEVICE.ru.md` как осознанные решения и **не учитывались** в числе уязвимостей выше:

1. **HTTP-панель управления (`:7701`) без TLS в LAN** (`docs/RISKS.md` #18): трафик Bearer-токена и команд идёт в открытом виде по локальной сети; защита опирается на доверенную LAN, фильтр `lan_only` и токен >= 16 символов.
2. **Отключение TLS между прошивкой Echo и `dotvoice edge` на `127.0.0.1:8767`** (`tools/edge-mode.sh:9-12`): `ca.pem` намеренно переносится в `ca.pem.dotvoice-off` для локального loopback-подключения.
3. **Стратегия `panic = "abort"`** (`dotvoice/Cargo.toml:43`, `docs/RISKS.md` #28): выбрана осознанно, чтобы сторож перезапускал процесс, но усиливает последствия любых паник/OOM (учтено в `CBH-02` и `CBH-08`).
4. **Неофициальный клиент ChatGPT Voice WebRTC** (`docs/RISKS.md` #1–4): риски блокировки аккаунта и изменения API приняты автором.
5. **`network_mode: host` в `deploy/docker-compose.yml`** — необходимо для mDNS и обнаружения EchoMuse в LAN (но следует добавить `cap_drop: [ALL]`, `no-new-privileges:true` и раздельные `.env`).

---

## 6. Проверка секретов и истории Git

- Сканирование исходников (`dotvoice/src`, `dotvoice/web`, `controller-hook`, `tools`, `deploy`, `docs`, `README.md`) скриптом `claude-bughunter/skills/offensive-osint/scripts/secret_scan.py`: **0 совпадений**.
- Сканирование последних 100 коммитов (`git log -p -n 100`) через `secret_scan.py`: **0 совпадений**.
- Проверка `git ls-files` и истории имён файлов на наличие `.env`, `*.key`, `*.pem`, `web-session.json`: **чувствительных файлов в индексе и истории нет**.
- Проверка прав локальных файлов: `.env` (`0600`), `dotvoice.env` (`0600`), `echomuse-provision/data/tls/{ca,server}.key` (`0600`) — корректны; **`echomuse-provision/.env` имеет права `0644`** (отражено в `CBH-22`).

---

## 7. Опровергнутые гипотезы и проверенные участки

В соответствии с дисциплиной `triage-validation` следующие потенциальные проблемы были проверены по коду и **отклонены как ложные срабатывания**:

1. **XSS в веб-интерфейсе (`dotvoice/web/*.js`, `index.html`, `control.rs:340`):** **чисто.** Строгий CSP (`script-src 'self'`, `img-src 'self'` + только CDN Spotify, `frame-ancestors 'none'`, `base-uri 'none'`, `form-action 'none'`), все данные от сервера вставляются через `textContent` / `createElementNS`, а `innerHTML` используется исключительно для статичных SVG-спрайтов (`<svg class="i"><use href="#i-..."/></svg>`).
2. **Паника UTF-8 среза в `settings.rs:119-122`:** **опровергнуто.** Условие `s.len() == 5 && s.as_bytes()[2] == b':'` гарантирует, что байт 2 — ASCII `:` (`0x3a`), следовательно, смещения 2 и 3 всегда являются валидными границами UTF-8.
3. **Обход `Budget::is_paid` динамическими связками из-за передачи `&rt.cfg`:** **опровергнуто.** `budget.rs:432-446` игнорирует параметр `c` (`let _ = c;`) и проверяет тарифы `self.cfg.prices` (реальные пробелы бюджета задокументированы в `CBH-17`).
4. **Деление на ноль в `dsp::downmix(..., 0)`:** **опровергнуто.** Строка `dsp.rs:155` делает ранний возврат при `channels <= 1` (реальный краш/OOM находится в `Resampler::process` и `wav_header`, см. `CBH-02`).
5. **Цепочка HTTP API → `save_env_key` → RCE через `. "$ENVF"`:** **опровергнуто.** `control.rs::save_env_key` вызывается только из `ensure_token()` с внутренне сгенерированным hex UUIDv4, а не с пользовательским вводом из HTTP (реальная проблема sourcing `dotvoice.env` зафиксирована в `CBH-12`).
6. **Паника `jiff::civil::Date::at` в `timers.rs:451` при невалидных `hour`/`minute`:** **защищено на всех внешних точках входа.** Все HTTP-эндпоинты (`control.rs:658, 757, 790`) и LLM-инструменты (`tools.rs:269`) предварительно валидируют время через `intents::clock` (`h < 24 && m < 60`).
7. **Незакоммиченные локальные правки в рабочем дереве (`control.rs`, `engine/mod.rs`, `mcp.rs`):** проверено через `git diff` — содержат только форматирование `rustfmt`, не затрагивают логику и оставлены нетронутыми.
