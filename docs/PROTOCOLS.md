# Протоколы

Ссылки вида `файл:строка` даны для коммитов: EchoMuse `bf38d85`, Alisa `d9e7c47`, codex-voice `956d6b2`, Agent Bridge `7f05622`.

## NOT DONE / NEEDS ATTENTION

1. Протокол ChatGPT Voice восстановлен по чужому коду, а не по трафику браузера. Сервер может поменять его без предупреждения.
2. Поведение `mic_start` без `lock_mic` в режиме «wake word на Echo» не проверено на устройстве (раздел 2.4).
3. Работа контроллера EchoMuse без Home Assistant с подменой `can_serve_turn` не проверена на запущенном контроллере.
4. ChatGPT Dot (раздел 6) реализован по патчу agent-bridge. 21.12.2026 проверен на живом аккаунте Plus со входом `codex` (с Mac, без колонки): сигналинг, `attach`, голос в ответ, `stop` 200; до Ready 11 с.
5. Режим edge (раздел 8): поведение прошивки при `mic_start` во время сессии приватного прослушивания и переподключение к новому адресу из `controller.json` не проверены на Echo.
6. Адрес Realtime по WebSocket и имя модели `gpt-realtime-2.1` взяты из руководства OpenAI на 2026-12-02; OpenAI меняет имена моделей.
7. Gemini Live (раздел 9) проверен только на поддельном сервере. Поля setup, thinkingConfig, NON_BLOCKING и каталог голосов — по документации Google на 2026-12-02. Gemini 4 Live = `gemini-4-live` (страница модели, 05.12); `auto` выбирает её по списку моделей ключа (`docs/ENGINES.ru.md`).
8. События `/events` и HTTP API (разделы 1.1, 1.2) проверены тестами и поддельным хуком, не на колонке.

## 1. Мост: хук контроллера ↔ dotvoice

Один WebSocket `ws://127.0.0.1:7700/call` = один звонок. Код: `dotvoice/src/proto.rs`, `dotvoice/src/server.rs`.

| Направление | Кадр | Содержимое |
|---|---|---|
| хук → dotvoice | text | `{"type":"start","device_id":"…","voice":null,"language":null,"trigger":"wake","wake_model":"hey_jarvis"}` — первым, за 5 с. `trigger`: `wake` или `button`; `wake_model` — модель owwModel. Оба нужны для `[routes]`, оба необязательны. |
| хук → dotvoice | binary | PCM s16le mono 16 kHz, любой длины (обычно 2560 байт = 80 мс) |
| хук → dotvoice | text | `{"type":"interrupt"}` — попросить ассистента замолчать |
| хук → dotvoice | text | `{"type":"stop","reason":"idle"}` — положить трубку |
| dotvoice → хук | binary | PCM s16le mono 48 kHz, любой длины |
| dotvoice → хук | text | `ready {engine}`, `state {state: listening/thinking/speaking/idle}`, `interrupt`, `error {message}`, `end {reason}` |

После `end` dotvoice закрывает сокет.

### 1.1 События: `ws://127.0.0.1:7700/events`

Хук держит один сокет на всё время работы и переподключается с паузой. dotvoice шлёт текстовые JSON (`src/runtime.rs`, `DeviceEvent`):

| Событие | Что делает хук |
|---|---|
| `{"type":"ring","device_id":"","kind":"timer","label":"чай"}` | `em_alarm.start_timer_alarm` на колонке (`device_id` пустой — на всех). Wake во время звонка отдаётся оригинальному ходу EchoMuse, тот гасит будильник. |
| `{"type":"volume","device_id":"…","level":0.4,"step":0}` | `level` 0..1 или `step` ±1 (±10%) → `volume_set` через `em_volume.ha_volume_to_device` |

В режиме edge то же делает сам `dotvoice edge`: звон тонами до 60 с, wake или кнопка гасят.

### 1.2 HTTP-управление: `[control]`, порт 7701

Только частные адреса и `Authorization: Bearer <токен>` (токен ≥16 символов из `token_env`). Код: `src/control.rs`. Таблица запросов и примеры: `CONTROL.ru.md`.

| Запрос | Тело | Ответ |
|---|---|---|
| `GET /api/status` | — | режим, движок, упавшие движки, таймеры, траты |
| `GET/POST /api/mode` | `{"mode":"on"\|"off"\|"toggle"}` | `{"mode":"on"}` |
| `GET/POST /api/engine` | `{"engine":"gemini_live"\|"auto"}` | текущий движок |
| `GET/POST/DELETE /api/timers` | `{"seconds":300,"label":"чай"}` или `{"time":"07:30","daily":true}` | список / `{"cancelled":n}` |
| `GET /api/spend` | — | траты за день и месяц, лимиты |
| `POST /api/volume` | `{"level":0..10}` или `{"change":"up"\|"down"}` | `{"ok":true}` |

## 2. EchoMuse: Echo ↔ контроллер

Документация EchoMuse: `docs/device-controller-interface.md`, `docs/listening.md`, `docs/voice-pipeline.md`.

### 2.1 Каналы

- `/control` — JSON. `/data` — двоичный звук. `/shell/{device_id}` — терминал. Порт 8767, дашборд 8768 (`SETUP.md:372-483`).
- Ping каждые 20 с, обрыв через 30 с без ответа (`controller/em_wire.py:77-78`).

### 2.2 Кадры /data (`controller/em_wire.py:14-134`)

| Тип | Направление | Формат |
|---|---|---|
| `0x01` | Echo → контроллер | `[0x01][seq_hi][seq_lo]` + PCM s16le mono 16 kHz, 2560 байт = 80 мс. Заголовок 3 байта (`MIC_HEADER_LEN`). |
| `0x01`+`0x04`/`0x05` | Echo → контроллер | Конец речи по VAD / нет речи 5 с (заголовок + 1 байт) |
| `0x07` | Echo → контроллер | Приватная сессия: `[0x07][session u32 BE][seq u16 BE]` + PCM 16 kHz |
| `0x02` | контроллер → Echo | PCM s16le mono 48 kHz, ровно 4096 байт = 2048 сэмплов ≈ 42.7 мс (`SPEAKER_BYTES`) |
| `0x03` | контроллер → Echo | Конец потока (EOS). Обязателен в конце каждого потока 0x02. |

### 2.3 Поведение динамика Echo

- Echo начинает играть, когда накоплено 24 периода ≈ 1.02 с (`device/internal/bindings/speaker/pcm_speaker.go:69`, `primePeriods`), или пришёл EOS.
- После старта до EOS Echo больше не ждёт накопления: пустой буфер = недобор (underrun), играется тишина (`stream.go`, `ready()`).
- Буфер Echo 128 периодов ≈ 5.5 с (`pcm_speaker.go:60`). Слать быстрее — заблокировать чтение WebSocket на Echo, и через 30 с связь рвётся. Контроллер EchoMuse держит запас не больше `VOICE_LEAD_S = 4.0` с (`em_wire.py:62`, `em_pacing.py`).
- `{"type":"speaker_flush"}` по /control сбрасывает буфер голоса; после него Echo выбрасывает 0x02 до EOS этого потока (`em_device.py:1030`, комментарий в `stream_speaker`).
- Решение в хуке: 24 периода тишины в начале звонка, затем ровно в реальном времени речь или тишина, запас в Echo `DOTVOICE_LEAD_PERIODS` (4 ≈ 170 мс). Код: `controller-hook/dotvoice_hook.py`, `SpeakerPacer`.

### 2.4 Микрофон

- `mic_start` без `lock_mic` — непрерывный поток 0x01 с центрального микрофона без VAD (`device/internal/client/data.go:829`, `control.go:71,844`). Около 32 КБ/с, после AEC.
- `mic_start` с `"lock_mic": true` — поток одного хода: лучший микрофон, VAD, конец по тишине, 5 с без речи = `0x05`. Так стартует ход по кнопке (`em_button_events.py:126-140`).
- `StartMic` игнорируется, если поток уже идёт (`data.go:829`). Хук поэтому сначала шлёт `mic_stop`.
- Режим «Wake word: On the controller»: Echo всё время шлёт 0x01, контроллер сам ищет слово (`docs/configuration.md:415-422`).
- Режим «On this Echo» (по умолчанию в новых установках): Echo шлёт 0x07 только после своего wake, сессия живёт не дольше 30 с (`device/internal/listen/listen.go:46`, `DefaultMaxOpen`). Для звонка длиннее 30 с хук после wake закрывает сессию и шлёт `mic_start`. На устройстве не проверено.

### 2.5 Управляющие сообщения, которые нужны хуку

`mic_start`, `mic_stop`, `speaker_flush`, `listen_close {session, reason}`, `led_anim`. Полный список: `docs/device-controller-interface.md:105-131` и `controller/em_controller.py:25-55`.

## 3. Контроллер EchoMuse: точки подмены

| Что | Где | Как использует хук |
|---|---|---|
| Ход голоса | `controller/em_turn.py:48` `run_voice_locked(device, trigger_label, is_wakeword, session)` | Подменяется на `dotvoice_hook.dispatch` с той же подписью: режим `on` → `run_call` (dotvoice), режим `off`, метки из `DOTVOICE_HA_TRIGGERS` и `start_conversation` → оригинал |
| Вызовы хода и метки | `em_wake_listen.py:816` (`wakeword(…)`, `wakeword-dev(…)`), `em_private_listen.py:179` (`wakeword-dev(…)`), `em_button_events.py:140` (`button`), `em_controller.py:668` (`start_conversation`, вопрос от HA) | Идут через `em_turn.run_voice_locked`, поэтому подмена модульного атрибута работает |
| «Есть ли Home Assistant» | `em_esphome.py:2588` `can_serve_turn` | Подменяется на `dotvoice_hook.can_serve`: `True` в режиме `on`, оригинал в режиме `off`. Иначе wake и кнопка гасятся с `no_ha` (`em_private_listen.py:147-160`, `em_wake_listen.py:721`, `em_button_events.py:112`) |
| Очереди кадров | `em_device.py:118-127` `mic_queue`(64), `voice_queue`(256), `oww_paused` | Пока `oww_paused` установлен, кадры 0x01 идут в `voice_queue` (`em_planes.py:167,194`) |
| Элементы `voice_queue` | `em_listen.py:339` `Frame(bytes)`; сессионные — `bytes`; сентинелы VAD — `str` | Хук берёт `bytes`, `str` пропускает |
| Отправка звука | `em_device.py:594` `send_data`, `begin_data_stream` | Кадры 0x02/0x03 |
| Управление | `em_device.py:556` `send_control`, `900` `mic_start`, `909` `mic_start_turn`, `917` `listen_ack` | |
| Отмена кнопкой | `em_button_events.py:98-111`: `cancel_event.set()` + `speaker_flush` | Хук кладёт трубку по `cancel_event` |
| Хвост хода | `em_turn.py:445-480` (`finally`) | Хук повторяет: слив `voice_queue`, `listen_close`, сброс `oww_paused`, `wake_arbiter.release`, `resume_interrupted` |
| Запуск | `controller/Dockerfile:182` `python -u em_start.py` → `exec em_controller.py` | `dotvoice_start.py` импортирует `em_controller`, ставит хук, вызывает `main()` |

## 4. ChatGPT Voice через веб-сессию

### 4.1 Доступ

Вариант `web` (как Alisa, `engines/native/native/web_auth.hpp`):
- Файл `web-session.json`: `{access_token, expires, account_id, cookies{имя: значение}, user_agent}`. Нужные cookie: `__Secure-next-auth.session-token*` или `__Secure-authjs.session-token*`, `oai-did`, `cf_clearance`.
- Токен свежий, если `exp` JWT больше «сейчас + 90 с» (`web_auth.hpp:35-54`).
- Обновление: `GET https://chatgpt.com/api/auth/session` с cookie → `accessToken`; новые `session-token` из `Set-Cookie` заменяют старые (`web_auth.hpp:122-146`).
- Снять сессию: войти на chatgpt.com в браузере на хосте, в DevTools → Console выполнить `await (await fetch('/api/auth/session')).json()` (взять `accessToken`, `expires`, `account.id`), в DevTools → Application → Cookies скопировать cookie из списка выше, `navigator.userAgent` — в `user_agent`. Файл с правами 600. Alisa делает то же через CDP (`tools/import_web_session.py:100-150`); её скрипт не копировать — нет лицензии.

Вариант `codex` (как codex-voice, `src/auth.rs:12,75-105`):
- Файл `~/.codex/auth.json` после `codex login` (официальный Codex CLI): `auth_mode: "chatgpt"`, `tokens.access_token`, `tokens.account_id`.
- Заголовки `originator: Codex Desktop`, `ChatGPT-Account-Id`, UA `Codex Desktop/…`. Сам не обновляется: при истечении снова `codex login`.

### 4.2 Сигналинг

Заголовки (`web_auth.hpp:67-79`): `Origin: https://chatgpt.com`, `Referer: https://chatgpt.com/`, `OAI-Language: ru-RU`, `Accept: */*`, `Authorization: Bearer <access_token>`, `Cookie`, `User-Agent` из сессии.

1. Необязательно (codex-voice `src/realtime/client.rs:249-260,318-325`): `POST /realtime/status` с `{}` → `chatreq.token` или `chatreq_token` → в `session.chatreq_token`. Alisa 0.3.11 этот шаг не делает. В dotvoice флаг `--precheck`.
2. Необязательно для wingman (codex-voice `client.rs:278-310`): `GET /backend-api/models?history_and_training_disabled=…` → `default_model_slug` → `session.backend_model`, `chat_mode: "chat"`. В dotvoice флаг `--resolve-model`.
3. `POST https://chatgpt.com/realtime/wm?dcid=0`, `multipart/form-data`, поля `sdp` (offer) и `session` (JSON строкой) (`web_auth.hpp:152-165`). Другие режимы (codex-voice): `/realtime/vps` Standard, `/realtime/vp` Advanced.
4. Ответ: HTTP 200/201, тело — SDP answer, начинается с `v=0`. При 403 — один повтор через 1 с. `cf-mitigated: challenge` = Cloudflare не пустил.

Поле `session` (Alisa `voice_call.hpp:378-385`):

```json
{"backend_reasoning_effort":"instant","language_code":"ru-RU","requested_default_model":"",
 "voice":"cove","voice_session_id":"<ID В ВЕРХНЕМ РЕГИСТРЕ>","voice_status_request_id":"<тот же>",
 "timezone_offset_min":480,"timezone":"America/Los_Angeles","voice_mode":"wingman",
 "model_slug":"","model_slug_advanced":"","client_tools":[],"history_and_training_disabled":false,
 "conversation_mode":{"kind":"primary_assistant"},"enable_message_streaming":true}
```

`timezone_offset_min` как у JS `getTimezoneOffset()`: минуты до UTC (Лос-Анджелес зимой 480). Можно продолжить разговор: `conversation_id`, `parent_message_id` (берутся из `startup_telemetry`/`conversation_update`). Голоса (codex-voice docs): arbor, breeze, cove, ember, juniper, maple, sol, spruce, vale.

### 4.3 WebRTC (`voice_call.hpp:240-288`)

- STUN `stun:stun.l.google.com:19302`, MTU 1200.
- Аудио mid `0`, sendrecv, Opus PT 111, fmtp `minptime=10;useinbandfec=1`, `ptime:20`.
- DataChannel `oai-events`, negotiated, id 0 (codex-voice: пустая метка, id 0).
- Ждать полного сбора ICE (до 12 с), потом отправлять offer. DataChannel должен открыться за 20 с.
- Микрофон: Opus 16 kHz mono, VOIP, 32 кбит/с, сложность 4, FEC, 20 мс (320 сэмплов). Временная метка RTP +960 за кадр (часы 48 kHz).
- Динамик: Opus → 48 kHz. Alisa декодирует в стерео через NetEq; dotvoice — в моно без джиттер-буфера.

### 4.4 DataChannel

Конверт в обе стороны: `{"type":"data_message","data":"<JSON строкой>"}` (`voice_call.hpp:136-141`).

| От | Тип | Поля |
|---|---|---|
| сервер | `state_update` | `payload.new_state`: listening, thinking, speaking, idle |
| сервер | `goodbye` | `reason`: error, cap_reached, normal, client_request, timeout, session_expired; `detail`: internal_error, upstream_error, server_error, unauthorized, quota_exceeded, rate_limit_exceeded, invalid_session, invalid_model, unsupported_country (`voice_state.hpp:24-40`) |
| сервер | `error`, `session.error`, `startup_telemetry`, `conversation_update`, `chat_message_delta` | см. `voice_call.hpp:136-200` |
| клиент | `action_request` | `payload: {"action":"stop_speaking"}` (`voice_call.hpp:303`) |
| клиент | `relay_message` | текстовая реплика пользователя (`voice_call.hpp:127-135`) |

`cap_reached` = дневной лимит голоса исчерпан. Текст `detail` присылает сервер: в логи только коды из списка.

### 4.5 Что в Alisa специфично для Яндекс Станции (не нужно)

Микрофон через UNIX-сокет из `vqe_tap.so` (LD_PRELOAD в `maind`), кнопка mute через `/sys/kernel/debug/gpio`, вывод ALSA 48 kHz стерео, сборка Zig под arm glibc 2.28. В нашей схеме всё это делает EchoMuse.

## 5. Другие варианты сигналинга

- **codex-voice как сервер** (`docs/voice.md:49-63`): `POST /v1/realtime/sessions` с JSON SDP offer → SDP answer; WebRTC держит клиент. Можно поднять codex-voice рядом и ходить к нему вместо `signaling.rs`. Плюс: wreq с эмуляцией Chrome против Cloudflare. Минус: ещё один процесс, вход только через Codex CLI.
- **Agent Bridge, режим Dot** (`patches/alisa-voice-0.3.7-dot.patch`, `dot_signaling.hpp:164-195`): `POST https://chatgpt.com/backend-api/tbo/<acct~dot>/voice/calls` с `{instant_connect, sdp}`, адрес звонка в `Location`, после открытия DataChannel `POST …/attach`, в конце `…/stop`. Заголовки `Chatgpt-Account-Id`, `Originator: Codex Browser`, `X-Openai-Web-Frontend: codex_webview`. Патч рассчитан на Alisa 0.3.7.
- **chatgpt-web-voice** (Python, MIT): тот же `/realtime/wm` + WebRTC + DataChannel, прокси SDP.

## 6. ChatGPT Dot (engine = `chatgpt_dot`)

Источник: agent-bridge `patches/alisa-voice-0.3.7-dot.patch` (`7f05622`). Код: `dotvoice/src/signaling.rs` (раздел Dot), `src/engine/chatgpt.rs`.

1. `POST {upstream}/backend-api/tbo/{dot_id}/voice/calls`, JSON `{"instant_connect":true,"sdp":"<offer>"}`.
   - Заголовки как у обычного голоса (Bearer, Cookie, Origin) плюс `Chatgpt-Account-Id: <часть dot_id до ~>`, `Originator: Codex Browser`, `X-Openai-Web-Frontend: codex_webview`.
   - Ответ 200 или 201, тело — SDP answer (`v=0`), заголовок `Location` — адрес звонка.
2. Адрес звонка: `Location: /v1/realtime/calls/{id}` превращается в `{upstream}/backend-api/tbo/{dot_id}/voice/calls/{id}`. В `{id}` только `[A-Za-z0-9_-]`, иначе отказ.
3. После открытия DataChannel: `POST {call}/attach` с пустым телом. Нужен ответ 200. Раньше открытия канала сервер отвечает 502.
4. В конце: `POST {call}/stop`. Текстовую «пробу» по DataChannel не слать: звонок закрывается.
5. `dot_id` = часть адреса страницы Dot после `/dots/`, вид `<account_id>~<dot_id>`.

Тест: `tests/loopback.rs::chatgpt_dot_loopback` (поддельный сервер проверяет JSON, заголовок, `attach`, `stop`).

## 7. OpenAI Realtime (engine = `openai_realtime`)

Источник: https://developers.openai.com/api/docs/guides/realtime-conversations, https://developers.openai.com/api/docs/guides/realtime-websocket. Код: `src/engine/openai_rt.rs`.

| Шаг | Сообщение |
|---|---|
| подключение | `wss://api.openai.com/v1/realtime?model=gpt-realtime-2.1`, `Authorization: Bearer <ключ>` |
| настройка | `session.update {session: {type: "realtime", output_modalities: ["audio"], audio: {input: {format: {type: "audio/pcm", rate: 24000}, turn_detection: {type: "semantic_vad"}}, output: {format, voice}}, instructions, tools, tool_choice}}` |
| микрофон | `input_audio_buffer.append {audio: base64 PCM16 24 кГц}`, по 100 мс |
| ответ | `response.output_audio.delta {delta: base64}` |
| перебивание | сервер: `input_audio_buffer.speech_started`; клиент (кнопка): `response.cancel` |
| инструмент | сервер: `response.function_call_arguments.done {call_id, name, arguments}`; клиент: `conversation.item.create {item: {type: "function_call_output", call_id, output}}`, затем `response.create` |
| ошибки | `error {error: {message}}` |

Инструмент для Realtime описывается плоско: `{type: "function", name, description, parameters}`.

## 8. Режим edge: dotvoice как контроллер EchoMuse на самой Echo

Источник: EchoMuse `docs/device-controller-interface.md`, `docs/listening.md`, `device/internal/discovery/static.go`. Код: `src/edge.rs`, `src/pacer.rs`. Подробности развёртывания: `ON-DEVICE.ru.md`.

| Шаг | Echo → edge | edge → Echo |
|---|---|---|
| адрес | Echo читает `/data/local/etc/echomuse/controller.json` при каждой попытке подключения; адреса пробуются по порядку | — |
| регистрация | `register {device_id, capabilities: [..., "oww_local_only"]}` | `ack {device_id, features: ["listen_session"]}`, затем `config {owwOnDevice: "on", owwModel, owwThreshold?, wakeWordEnabled: true, ...device_config}` |
| живость | — | `ping` каждые 20 с |
| wake | `oww_wake {session, score}` | `listen_ack {session}` в течение 3 с; потом `mic_stop`, `mic_start` (непрерывный поток), `led_anim` |
| звук в звонке | `0x07 [session u32 BE][seq u16 BE] + PCM 16 кГц` (до 30 с), затем `0x01 [seq u16] + PCM` | `listen_close {session, reason: "stream"}` при первом `0x01` |
| ответ | — | `0x02` + 4096 байт (2048 сэмплов 48 кГц ≈ 42.7 мс); первые 24 периода — тишина (прайм); потом в реальном времени с запасом `lead_periods` |
| конец | кнопка `button {down: false}` или тишина `idle_s` | `0x03` (EOS), `listen_close` если сессия открыта, `mic_stop`, `led_anim {pattern: "off"}` |
| wake во время звонка | `oww_wake` | `listen_close {reason: "in_call"}`, движку — `interrupt` |
| музыка (радио, шум, AirPlay) | `capabilities` содержит `audio_mix` | `0x04` + 4096 байт, конец `0x05`; `music_flush` при смене потока; `duck {on}` на время ответа и будильника. Без `audio_mix` — плоскость `0x02/0x03`, звонок останавливает музыку |
| часы | — | edge сам ставит часы Echo по SNTP / HTTP Date (`src/clock.rs`), `time_ms` в `ack` не нужен |

Не реализовано в edge: TLS и токены (`X-EM-Token`), Bluetooth, OTA, Wi-Fi, ESPHome для Home Assistant, `/shell`. Для них нужен полный контроллер.

В режиме serve dotvoice шлёт хуку по `/events` ещё `media {device_id, play, url}`, `led {device_id, anim}`, `ring {…, volume}` (пустой `device_id` = все колонки), а в звонке — `follow_up {seconds}`; хук играет `url` через `em_player`, кольцо — `led_anim`, громкость будильника — `volume_set` (`controller-hook/dotvoice_hook.py`).

Тесты: `tests/engines.rs::edge_with_fake_echo`, `tools/fake_echo.py` (тот же сценарий против бинарника, в том числе ARM в qemu).

## 9. Gemini Live (engine = `gemini_live`)

Источник: https://ai.google.dev/gemini-api/docs/live, https://ai.google.dev/api/live. Код: `src/engine/gemini.rs`.

| Шаг | Сообщение |
|---|---|
| подключение | `wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key=<ключ>` |
| модель | `model = "auto"`: `GET {api_base}/models?pageSize=1000`, заголовок `x-goog-api-key`; самая новая модель с `bidiGenerateContent` и `live` в имени, кэш сутки |
| настройка | `{"setup": {model: "models/…", responseModalities: ["AUDIO"], speechConfig: {voiceConfig: {prebuiltVoiceConfig: {voiceName}} \| {voice: "voice_…"}}, generationConfig: {thinkingConfig: {thinkingLevel: "LOW"}}, systemInstruction, tools}}`; ждём `setupComplete` до 15 с |
| микрофон | `{"realtimeInput": {"audio": {"data": base64, "mimeType": "audio/pcm;rate=16000"}}}`, по 100 мс |
| ответ | `serverContent.modelTurn.parts[].inlineData` — PCM 24 кГц base64 |
| перебивание | сервер: `serverContent.interrupted`; конец ответа: `turnComplete` |
| инструмент | сервер: `toolCall.functionCalls[] {id, name, args}`; клиент: `{"toolResponse": {"functionResponses": [{id, name, response}]}}`. Неблокирующие (`behavior: "NON_BLOCKING"` в объявлении): ответ отдельно на каждый вызов, `response: {result, scheduling: "WHEN_IDLE"}`; в режиме размышлений — без `scheduling` |
| голоса | `GET {api_base}/voices?page_size=1000[&language_code=ru-RU][&page_token]` → `voices[] {id, display_name, type}`, `next_page_token` |

Кадры сервера бывают бинарными (JSON в binary) — читаются так же. Ключ в URL, поэтому `strip_key` вырезает его из текста ошибок.

## 10. Grok Bot (engine = `grok_bot`)

Публичной документации нет: сервис приложений Grok Bot. Факты сверены по двум открытым клиентам (Grok Wear, thepuk) и живыми звонками 2026-12-21; код свой. Код: `src/grok/`, `src/engine/grok_bot.rs`.

Запросы: `POST https://api2.cursor.sh/aiserver.v1.GrokBotService/<имя>`, JSON, `Authorization: Bearer`, `connect-protocol-version: 1`, `x-cursor-client-type: sand`, `x-cursor-client-version`.

| Шаг | Сообщение |
|---|---|
| вход | браузер: `cursor.com/loginDeepControl`; опрос `GET /auth/poll?uuid&verifier` (404 — ещё ждём) |
| продление | `POST /oauth/token`, `grant_type: refresh_token`; новый refresh-токен заменяет старый |
| Боты | `ListGrokBotAgents {includeTeamAgents}` → id, имя, голос, язык, скорость |
| ключ звонка | `MintSandVoiceCallSecret {}` → `clientSecret`, `model`, `websocketUrl` |
| настройки Бота | `VoiceCallHarnessSession {agentId, …}` → `instructions`, `tools` |
| подключение | `wss://api.x.ai/v1/realtime?model=…`, подпротокол `xai-client-secret.<ключ>` |
| настройка | `session.update {session: {instructions, tools, voice, turn_detection: {type: "server_vad"}, audio}}`; готовность — после `session.updated` |
| звук, перебивание | как в разделе 7; опоздавший звук прерванного ответа выбрасывается по `response_id` |
| инструмент | `VoiceCallHarnessTool {agentId, callId, name, input, line}` → `kind`, `output`; `send_task` не повторяется |
| результат задачи | раз в 3 с `ListGrokBotTranscriptEntries`, только канал `voice:<callId>`; в звонок — `async_update.add`, тема `work_landed` |
