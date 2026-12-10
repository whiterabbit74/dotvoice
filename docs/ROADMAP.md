# Роадмап: Echo Dot 2 + голосовой ассистент

Для исполнителя-агента. Каждая задача: условие → шаги → критерий. Пути — от корня пакета.

## NOT DONE / NEEDS ATTENTION

1. Этапы C–N не начаты на колонке: колонка в пути. Код этапа 4 (K) и музыки (M1–M2) написан и проверен только на заглушках.
2. A1 (выбор хоста), A3 (снятие веб-сессии), I1 (выбор движков и ключей) решает владелец. Агент их не делает и ключи не создаёт.
3. Задачи E3, G1, G2, G4, G5, J1–J4 — исследовательские: результат не гарантирован.
4. Платформы Mac и aarch64 не собирались (A2 может упасть на сборке Opus: тогда нужен `cmake`). ARMv7 для Echo собирается `tools/build-arm.sh` и проверен только в qemu. aarch64 для Echo не нужен (`HARDWARE.ru.md`).
5. Нагрузка edge на Echo — оценка (qemu), не замер: H6, N9. Автозапуск, провижининг, часы/TLS, AirPlay 1 сделаны в коде, на Echo не проверены: H2, H3, H7, N1, M4.
6. Этап H (всё на Echo) зависит от непроверенного поведения прошивки: `ON-DEVICE.ru.md`, раздел NOT DONE.
7. K6 (несколько слов на одной Echo) и N10 (AirPlay 2 на колонке) — исследовательские.
8. Этап N (радио, подкасты, сон, ночь, дослушивание, сценарии, кольцо, поиск телефона, 3.5 мм) проверен только на заглушках.
9. Apple Music (M2) требует платной подписки и входа владельца в Music Assistant. Агент не входит.
10. Аудит 02.12 (баги, отказы, установка) сделан в коде и проверен в qemu и на заглушках. Живая проверка — таблица «Проверьте» в `INSTALL.ru.md`.
11. Поиск в интернете во всех движках и голос ElevenLabs v4 с тегами — только на заглушках. На живых ключах проверить: поиск отвечает свежим фактом, теги звучат умеренно и по-русски (`ENGINES.md`, NOT DONE 11–14).

## Правила для агента

1. Делай задачи по порядку. Не начинай задачу, если её условие не выполнено.
2. Не входи в аккаунты OpenAI и не создавай их. Файл сессии даёт владелец.
3. Не печатай токены и cookie в лог, чат, коммит.
4. Не меняй код EchoMuse. Меняй только `dotvoice/`, `controller-hook/`, `deploy/`, `tools/`.
5. После каждой задачи запиши в `docs/LOG.md`: дату, номер задачи, результат, что не вышло.
6. Если критерий не выполнен после 3 попыток — остановись и опиши проблему владельцу.
7. Если шаг просит решение владельца — остановись и спроси.

---

## Этап A. До доставки колонки

### A1. Выбрать домашний хост (решает владелец)

- Условие: нет.
- Шаги:
  1. Спроси владельца, какой компьютер включён всегда.
  2. Если это Linux (Raspberry Pi 4/5, мини-ПК, VM) — запиши «хост Linux, Docker».
  3. Если это только Mac — запиши «хост Mac»: контроллер EchoMuse запускается из исходников Python 3.12, dotvoice — нативно. В Docker Desktop сеть host ограничена.
- Критерий: в `docs/LOG.md` записан хост, его IP в домашней сети и ОС.

### A2. Собрать dotvoice на хосте

- Условие: A1 выполнена. Установлен Rust (`rustup`), `cmake`.
- Шаги:
  1. Перейди в `dotvoice/`.
  2. Выполни `cargo test`.
  3. Выполни `cargo build --release`.
  4. Выполни `./target/release/dotvoice offer-dump`.
- Критерий: каждая строка `test result:` в выводе `cargo test` — `ok`, 0 failed (всего 64 теста). `offer-dump` печатает SDP со строками `m=audio`, `a=rtpmap:111 opus/48000/2`, `m=application`.
- Если `audiopus_sys` не собирается: установи `cmake` и `pkg-config`, повтори шаг 3.

### A3. Снять веб-сессию ChatGPT (делает владелец)

- Условие: у владельца есть запасной аккаунт ChatGPT для шага 0.
- Шаги для владельца (`docs/PROTOCOLS.md`, раздел 4.1):
  1. Войти на chatgpt.com в Chrome на хосте.
  2. DevTools → Console: `await (await fetch('/api/auth/session')).json()`. Взять `accessToken`, `expires`, `account.id`.
  3. DevTools → Application → Cookies → chatgpt.com: взять `__Secure-next-auth.session-token` (все части `.0`, `.1`, если есть), `oai-did`, `cf_clearance`.
  4. Console: `navigator.userAgent`.
  5. Записать в `~/.config/dotvoice/web-session.json`:
     `{"access_token":"…","expires":"…","account_id":"…","cookies":{"имя":"значение"},"user_agent":"…"}`.
  6. `chmod 600 ~/.config/dotvoice/web-session.json`.
- Критерий: `dotvoice check-auth --auth-file ~/.config/dotvoice/web-session.json` пишет «свежий».
- Вариант: `codex login` (официальный Codex CLI) и `--auth-kind codex --auth-file ~/.codex/auth.json`.

### A4. Шаг 0: звонок в ChatGPT без колонки

- Условие: A2 и A3 выполнены.
- Шаги:
  1. Запиши вопрос в WAV: `ffmpeg -i вопрос.m4a -ar 16000 -ac 1 -sample_fmt s16 вопрос.wav`. Вопрос: «Скажи одно слово: работает».
  2. Запусти: `./target/release/dotvoice serve --engine chatgpt --auth-kind web --auth-file ~/.config/dotvoice/web-session.json`.
  3. В другом терминале: `python3 tools/call_wav.py вопрос.wav ответ.wav --seconds 20` (нужен `pip install websockets`).
  4. Прослушай `ответ.wav`.
- Критерий: в выводе `call_wav.py` есть `{"type":"ready","engine":"chatgpt"}` и `{"type":"state","state":"speaking"}`; в `ответ.wav` слышен ответ голосом.
- Если ошибка `voice_signaling_cloudflare_challenge_403`: повтори с `--precheck`; потом задача G4.
- Если `voice_signaling_unauthorized_401`: повтори A3.
- Если ошибка другая: запиши текст ошибки в `docs/LOG.md` и остановись.

### A5. Выбрать способ доступа

- Условие: A4 выполнена.
- Шаги:
  1. Если A4 прошла с `web` — оставь `web`.
  2. Если `web` не прошла, а `codex` прошла — выбери `codex`.
- Критерий: в `docs/LOG.md` записан способ доступа и флаги (`--precheck`, `--resolve-model`), с которыми прошёл A4.

---

## Этап B. Контроллер EchoMuse

### B1. Запустить обычный EchoMuse

- Условие: A1 выполнена.
- Шаги (Linux, Docker):
  1. Создай папку `echomuse`, перейди в неё.
  2. Скачай `docker-compose.deploy.yml` и `.env.example` из EchoMuse (`docs/quickstart.md`, Step 2).
  3. Выполни `docker compose -f docker-compose.deploy.yml up -d`.
  4. Выполни `docker logs echomuse-controller` и найди setup token.
  5. Открой `http://<IP хоста>:8768`, введи token, создай администратора.
- Критерий: дашборд открывается, кольцо зелёное, вход по паролю работает.

### B2. Зафиксировать версию образа

- Условие: B1 выполнена.
- Шаги:
  1. Выполни `docker inspect ghcr.io/wilbowes/echomuse-controller:latest --format '{{index .RepoDigests 0}}'`.
  2. Запиши digest в `docs/LOG.md`.
  3. Подставь его вместо `latest` в `deploy/docker-compose.yml` (аргумент `ECHOMUSE_IMAGE`).
- Критерий: в `deploy/docker-compose.yml` нет слова `latest`.

### B3. Собрать образ с хуком

- Условие: B2 выполнена.
- Шаги:
  1. Скопируй `deploy/.env.example` в `deploy/.env` (ключи dotvoice) и `deploy/echomuse.env.example` в `deploy/echomuse.env`, добавь в `echomuse.env` переменные из `.env` EchoMuse. `DOTVOICE_CONTROL_TOKEN` одинаковый в обоих.
  2. Останови обычный контроллер: `docker compose -f docker-compose.deploy.yml down`.
  3. Скопируй папку `data` обычного контроллера в `deploy/data`.
  4. Перейди в `deploy/`. Выполни `docker compose up -d --build`.
  5. Выполни `docker logs echomuse-dotvoice | grep dotvoice`.
- Критерий: в логе строка `dotvoice: голосовые ходы идут в ws://127.0.0.1:7700/call`; дашборд открывается с тем же паролем.
- Если в логе `в EchoMuse нет em_…`: EchoMuse изменился. Сверь имя с `docs/PROTOCOLS.md` раздел 3, поправь `controller-hook/dotvoice_hook.py`, повтори.

---

## Этап C. Колонка

### C1. Разблокировать и подключить Echo

- Условие: колонка приехала, B1 выполнена.
- Шаги: `docs/INSTALL.ru.md`, шаги 0–3.
- Критерий: Echo в дашборде «online», режим wake word «On the controller».

### C2. Проверить обычный звук

- Условие: C1 выполнена.
- Шаги:
  1. Дашборд → устройство → тест звука или громкость.
  2. Скажи слово пробуждения.
- Критерий: кольцо реагирует на слово пробуждения; звук из динамика есть.

---

## Этап D. Вся цепочка на mock

### D1. Попугай на колонке

- Условие: B3 и C1 выполнены. В `deploy/docker-compose.yml` у dotvoice движок `mock`.
- Шаги:
  1. Скажи слово пробуждения.
  2. Дождись короткого гудка (880 Гц, 0.15 с).
  3. Скажи «раз два три» и замолчи.
  4. Подожди 2 секунды.
  5. Молчи 30 секунд.
- Критерий: после шага 4 Echo повторила фразу твоим голосом; после шага 5 кольцо погасло; в `docker logs echomuse-dotvoice` строка `dotvoice call end: idle`.
- Если гудка нет: проверь `docker logs dotvoice` (есть ли `call start`).
- Если звук рвётся: поставь `DOTVOICE_LEAD_PERIODS=8`, перезапусти, повтори.

### D2. Перебивание и отмена

- Условие: D1 выполнена.
- Шаги:
  1. Запусти звонок, скажи длинную фразу (10 с), замолчи.
  2. Пока Echo повторяет — скажи громко «стоп».
  3. Запусти звонок снова. Пока Echo говорит — нажми кнопку Action.
- Критерий: на шаге 2 повтор оборвался меньше чем за 0.5 с; на шаге 3 звонок закончился, в логе `call end: cancelled`.

---

## Этап E. ChatGPT на колонке

### E1. Включить движок chatgpt

- Условие: A4, D1 выполнены.
- Шаги:
  1. Положи файл сессии в `deploy/secrets/web-session.json`, `chmod 600`, владелец uid 1000.
  2. Скопируй `deploy/profiles/chatgpt.toml` в `deploy/config/dotvoice.toml`. Перенеси туда настройки из A5.
  3. Выполни `dotvoice check-config --config deploy/config/dotvoice.toml`. Критерий шага: «конфиг в порядке».
  4. В `deploy/docker-compose.yml` у dotvoice закомментируй строку `command` с `mock`, раскомментируй строку с `--config`.
  5. Выполни `docker compose up -d dotvoice`.
  6. Скажи слово пробуждения и вопрос «Какой сегодня день недели?».
- Критерий: ответ голосом начался меньше чем через 3 с после конца вопроса.

### E2. Эхо-подавление

- Условие: E1 выполнена.
- Шаги:
  1. Громкость Echo 70%.
  2. Попроси «Расскажи длинную историю».
  3. Молчи 30 секунд.
- Критерий: ассистент не перебивает сам себя (нет обрывов без твоей речи).
- Если перебивает: в хуке не слать микрофон, пока `state == "speaking"`, а перебивание — только кнопкой (`{"type":"interrupt"}`). Сделай это за флагом `DOTVOICE_HALF_DUPLEX=1`.

### E3. Режим «wake word на Echo» (исследование)

- Условие: E1 выполнена.
- Шаги:
  1. Дашборд → Config → Wake word → On this Echo.
  2. Начни звонок, говори с ассистентом 60 секунд.
- Критерий: звонок не оборвался на 30-й секунде; ассистент слышит тебя после 30-й секунды.
- Если оборвался: верни «On the controller» и запиши результат в `docs/LOG.md`.

### E4. Подбор задержки

- Условие: E1 выполнена.
- Шаги:
  1. Поставь `DOTVOICE_LEAD_PERIODS=2`, проведи 3 звонка.
  2. Если есть треск или провалы — увеличь на 1, повтори.
- Критерий: найдено наименьшее значение без треска; записано в `deploy/.env` и `docs/LOG.md`.

---

## Этап F. Надёжность

### F1. Обновление токена

- Условие: E1 выполнена.
- Шаги:
  1. Добавь в `dotvoice serve` фоновую задачу: каждые 10 минут, если `seconds_left() < 600`, вызвать `Auth::refresh`.
  2. Добавь юнит-тест на решение «обновлять или нет».
- Критерий: `cargo test` зелёный; через сутки работы `check-auth` пишет «свежий».

### F2. Автозапуск

- Условие: E1 выполнена.
- Шаги:
  1. Убедись, что у обоих сервисов `restart: unless-stopped`.
  2. Перезагрузи хост.
- Критерий: после перезагрузки D1 (или E1) работает без ручных действий.

### F3. Сообщать об ошибках — СДЕЛАНО в коде, проверить на Echo (K2)

- Сделано: `src/notice.rs` — фраза голосом через `[pipeline.tts]` или два сигнала (`[notices] voice = "tones"`); `src/notify.rs` — ntfy/Pushover.
- Остаётся: `cap_reached` (дневной лимит ChatGPT) отдельной фразой. Шаги: в `engine/chatgpt.rs` на `goodbye cap_reached` вернуть ошибку с текстом `cap_reached`; в `notice.rs` добавить `Notice::CapReached`; в `run_call` выбрать её по тексту ошибки.
- Критерий: тест в `tests/stage4.rs` с поддельным движком, который отдаёт `cap_reached`, слышит фразу (сэмплы в динамике > 0) и видит `End`.

### F4. Логи

- Условие: E1 выполнена.
- Шаги:
  1. Ограничь размер логов docker (`max-size: 10m`, `max-file: 3`) для обоих сервисов.
- Критерий: `docker inspect` показывает эти ограничения.

---

## Этап G. Улучшения (по желанию владельца)

### G1. Джиттер-буфер

- Цель: убрать щелчки при плохой сети.
- Шаги: в `dotvoice/src/engine/chatgpt.rs` упорядочивать входящие RTP по номеру последовательности с задержкой 60 мс; потерянный пакет декодировать с FEC (`decode(None, …, true)`).
- Критерий: при искусственной потере 5% (`tc qdisc … netem loss 5%`) речь разборчива.

### G2. GPT-Live

- Цель: полный дуплекс GPT-Live.
- Шаги: изучить `codex-voice/src/realtime/live.rs` (MIT); добавить `src/engine/gptlive.rs`.
- Критерий: звонок с `--engine gptlive` проходит A4.

### G3. Запасной путь без голосового эндпоинта — СДЕЛАНО в коде

- Движок `pipeline` (STT → LLM → TTS) и `openai_realtime` есть. Проверка на живых ключах — этап I.

### G4. TLS как у Chrome

- Условие: A4 падает на Cloudflare.
- Шаги: заменить `reqwest` в `signaling.rs` и `auth.rs` на `wreq` с `wreq_util::Emulation::Chrome136` (как codex-voice `client.rs:225`).
- Критерий: A4 проходит без `cloudflare_challenge`.

### G5. Продолжение разговора

- Цель: ассистент помнит прошлый звонок.
- Шаги: сохранять `conversation_id` и `parent_message_id` из `startup_telemetry`/`conversation_update`; передавать их в `session` следующего звонка, если прошло меньше N минут.
- Критерий: на вопрос «что я спрашивал минуту назад?» ассистент отвечает верно.

---

## Этап I. Другие движки и умный дом (сервер)

### I1. Выбрать движки и ключи (решает владелец)

- Условие: нет.
- Шаги:
  1. Спроси владельца, какие движки нужны: `chatgpt`, `chatgpt_dot`, `openai_realtime`, `pipeline` (какие STT, LLM, TTS). Таблица: `docs/ENGINES.md`.
  2. Спроси, какие ключи он сам положит в `deploy/.env`: `OPENAI_API_KEY`, `ELEVENLABS_API_KEY`, `OPENROUTER_API_KEY`, `HA_TOKEN`.
- Критерий: в `docs/LOG.md` записан список движков и имена переменных (без значений ключей).

### I2. Проверить каждый движок без колонки

- Условие: I1 выполнена; владелец положил ключи в `deploy/.env`.
- Шаги (для каждого профиля из I1):
  1. Скопируй профиль из `deploy/profiles/` в `deploy/config/dotvoice.toml`.
  2. Выполни `dotvoice check-config --config deploy/config/dotvoice.toml`.
  3. Загрузи переменные: `set -a; . deploy/.env; set +a`.
  4. Запусти `dotvoice serve --config deploy/config/dotvoice.toml`.
  5. Выполни `python3 tools/call_wav.py вопрос.wav ответ.wav` с вопросом «Сколько будет два плюс два?».
- Критерий: в `ответ.wav` слышен ответ; в логе dotvoice нет строк `ERROR`. Время до первого звука записано в `docs/LOG.md`.
- Если HTTP 400/404 от провайдера: сверь имя модели и голоса с документацией из `docs/ENGINES.md`, исправь профиль, повтори.

### I3. ChatGPT Dot

- Условие: A4 выполнена (обычный `chatgpt` работает).
- Шаги:
  1. Владелец открывает свою страницу Dot в браузере и даёт часть адреса после `/dots/` (вид `<account>~<dot>`). Агент сам не входит.
  2. Скопируй `deploy/profiles/chatgpt-dot.toml`, вставь `dot_id`.
  3. Повтори шаги 2–5 из I2.
- Критерий: ответ голосом; в логе `chatgpt_dot` нет `dot_attach_` ошибок.
- Если `dot_attach_502`: сервер не увидел открытый DataChannel — запиши в `docs/LOG.md` время между открытием канала и `attach`.

### I4. Home Assistant как инструмент ассистента

- Условие: I2 выполнена для `openai_realtime` или `pipeline`; у владельца есть Home Assistant и long-lived token в `HA_TOKEN`.
- Шаги:
  1. В `dotvoice.toml` поставь `[home_assistant] enabled = true`, `url = "http://<адрес HA>:8123"`.
  2. Перезапусти dotvoice.
  3. Скажи: «Включи свет на кухне» (подставь реальное устройство).
- Критерий: устройство включилось; в логе HA есть запрос `conversation/process`.

### I5. Переключатель режима

- Условие: D1 выполнена.
- Шаги:
  1. Выполни `tools/mode.sh off`. Скажи слово пробуждения.
  2. Критерий шага: отвечает Home Assistant Assist (обычный EchoMuse) или Echo гаснет с `no_ha`, если HA нет.
  3. Выполни `tools/mode.sh on`. Скажи слово пробуждения.
  4. Критерий шага: отвечает движок dotvoice.
  5. Поставь в `deploy/.env` `DOTVOICE_HA_TRIGGERS=button`, перезапусти контроллер. Нажми кнопку, потом скажи слово пробуждения.
- Критерий: кнопка → HA, голос → dotvoice. Перезапуск контроллера между `on` и `off` не нужен.

---

## Этап H. Всё на самой Echo (без домашнего сервера)

Описание режима: `docs/ON-DEVICE.ru.md`. Нужна Echo, один раз подготовленная полным контроллером EchoMuse.

### H1. Собрать бинарник для Echo

- Условие: Linux x86_64 с Rust; установлены `cargo-zigbuild`, `ziglang` (pip), `autoconf automake libtool make`, `qemu-user-static`.
- Шаги:
  1. Выполни `rustup target add armv7-unknown-linux-musleabihf`.
  2. Выполни `tools/build-arm.sh`.
  3. Выполни `qemu-arm-static dotvoice/target/armv7-unknown-linux-musleabihf/release/dotvoice --version`.
  4. Запусти `qemu-arm-static <бинарник> edge --engine mock --listen 127.0.0.1:8767` и в другом терминале `python3 tools/fake_echo.py`.
- Критерий: `fake_echo.py` печатает `OK`.
- Примечание: Echo Dot 2 = 4× Cortex-A53 (`HARDWARE.ru.md`). Цель остаётся armv7: она работает на обоих ядрах Echo. Не ставь `RUSTFLAGS_ARM=-C target-cpu=cortex-a53`, пока H6 не покажет, что CPU не хватает.

### H2. Положить dotvoice на Echo (провижининг) — СДЕЛАНО в коде: `tools/provision.sh`

- Условие: H1 выполнена. Echo разблокирована (C1). Есть машина Linux или Mac с Docker и Chrome.
- Шаги:
  1. На машине: `tools/provision.sh up`. Открой в Chrome `http://<IP машины>:8768`, пройди мастер EchoMuse: emOS, Wi-Fi, слово пробуждения «On this Echo».
  2. В дашборде EchoMuse включи SSH и добавь свой открытый ключ. Пароли не нужны.
  3. Выполни `tools/provision.sh check <IP Echo>`.
  4. Если нет `bin/dotvoice-armv7` — выполни H1 и скопируй бинарник туда.
  5. Выполни `tools/provision.sh init`: появятся `dotvoice.toml` и `dotvoice.env` (600). Ключи в env вписывает владелец. Для AirPlay положи `bin/shairport-sync-armv7` (M4).
  6. Выполни `tools/provision.sh install <IP Echo>`. Он сам проверяет файлы и контрольные суммы, Echo (emOS, место, память, модели), конфиг на Echo, включает edge и запускает `verify`.
  7. Выполни `tools/provision.sh down`, затем `tools/provision.sh verify <IP Echo>`.
- Критерий: `install` и `verify` печатают только `ОК` и «Готово». Любая `ОШИБКА` содержит подсказку; выполни её и повтори. Проверка скрипта без Echo: `sh tools/tests/test_provision.sh` (6 × OK).
- Если Echo на Mac не находит контроллер по mDNS: включи в Docker Desktop 4.34+ Settings → Resources → Network → Enable host networking. Не помогло — Linux-машина, ВМ с сетевым мостом или аддон HA.

### H3. Запуск edge — СДЕЛАНО в коде: `edge-mode.sh on` + `edge-autostart.sh`

- Условие: H2 выполнена.
- Шаги:
  1. По SSH: `sh /data/local/bin/edge-mode.sh status`.
  2. Если edge выключен: `sh /data/local/bin/edge-mode.sh on`. Запасной домашний контроллер — только в доверенной сети: `HOME_CONTROLLER=<IP>:8767 sh /data/local/bin/edge-mode.sh on`.
  3. Останови контейнер `echomuse` на домашней машине, если он есть.
  4. Смотри `/tmp/dotvoice.log`: строка «Echo зарегистрировалась».
- Критерий: строка «Echo зарегистрировалась»; кольцо гаснет после регистрации; в логе нет ошибок TLS и сертификатов.
- Если Echo не подключается: `ls /data/local/etc/echomuse/` — `ca.pem` должен быть переименован в `ca.pem.dotvoice-off`.

### H4. Звонок на Echo без сервера

- Условие: H3 выполнена.
- Шаги:
  1. Скажи слово пробуждения, потом фразу, потом помолчи.
  2. Критерий шага: mock повторяет фразу.
  3. Говори 40 секунд подряд с паузами.
  4. Критерий шага: звонок не оборвался на 30-й секунде (поток `0x01` после `mic_start`). Если оборвался — запиши в `docs/LOG.md`, это блокер режима; верни `edge-mode.sh off`.
  5. Замени профиль на рабочий из I2, перезапусти edge, повтори шаг 1.
- Критерий: ответ движка голосом с Echo при выключенном домашнем сервере. Записать задержку и `top` (CPU) во время звонка.

### H5. Возврат к полному контроллеру

- Условие: H3 выполнена.
- Шаги:
  1. `sh /data/local/bin/edge-mode.sh off`. Скрипт вернёт `controller.json` и `ca.pem`, уберёт строку автозапуска и остановит dotvoice.
  2. Запусти контейнер `echomuse`.
- Критерий: дашборд EchoMuse показывает Echo онлайн; обычный голосовой ход работает; `grep dotvoice-autostart /data/local/bin/start_server.sh` ничего не находит.

### H6. Замер ресурсов звонка на Echo

- Условие: H4 выполнена с рабочим движком (`chatgpt` или `pipeline`).
- Шаги:
  1. До звонка запиши `cat /sys/devices/system/cpu/online`, `free -m`, `df -m /data`.
  2. Запусти `top -b -d 1 -n 60 > /data/local/top.txt` и сразу сделай звонок на 40 секунд.
  3. Во время звонка запиши `grep -E 'VmRSS|VmHWM' /proc/$(pidof dotvoice)/status`.
  4. После звонка найди в логе сервера EchoMuse (`/tmp/server.log`) строки `underrun`.
  5. Из лога dotvoice выпиши время от wake до `ready` и до первого звука ответа.
  6. Запиши цифры в таблицу «Перенос на Echo Dot 2» в `docs/HARDWARE.ru.md`, поменяй «оценка» на «замер».
- Критерий: `VmHWM` dotvoice < 80 МБ; `dotvoice` в `top` < 50% одного ядра в среднем; новых `underrun` за звонок нет. Если CPU > 50%: собери с `RUSTFLAGS_ARM='-C target-cpu=cortex-a53'` и повтори; если не помогло — режим через сервер.

### H7. Автозапуск edge на Echo — СДЕЛАНО в коде: `tools/edge-autostart.sh`

Устройство: одна строка с меткой `# dotvoice-autostart` в `/data/local/bin/start_server.sh` перед `# ── Retry loop`. Строка запускает `edge-autostart.sh run` в фоне и сразу идёт дальше. `run` ждёт сервер EchoMuse (до 180 с) и `MemAvailable` ≥ 60000 кБ, держит один экземпляр, перезапускает dotvoice с паузой 2→60 с, каждые 30 с возвращает строку после OTA и правила файрвола. Копия файла — `/data/local/etc/dotvoice/start_server.sh.orig`. Тест: `tools/tests/test_edge_autostart.sh` (на настоящем `start_server.sh` EchoMuse).

- Условие: H3 выполнена.
- Шаги:
  1. `sh /data/local/bin/edge-autostart.sh status`.
  2. Перезагрузи Echo (`reboot` или выдерни питание). Через 3 минуты: `status`, звонок.
  3. Обнови EchoMuse через контроллер (OTA), если такое обновление есть. Через 1 минуту `status`.
  4. `sh /data/local/bin/edge-mode.sh off`, перезагрузка, проверка H5.
- Критерий: после перезагрузки звонок работает без SSH; после OTA строка вернулась сама не позже чем через 60 с; после `off` и перезагрузки работает обычный EchoMuse; сервер EchoMuse стартует так же быстро, как без строки (сравни время в `/tmp/server.log`).
- Запрещено: менять загрузочный образ emOS и `init`.

---

## Этап J. Дальше (по желанию владельца)

### J1. Половинный дуплекс для pipeline на Echo

- Цель: перебивать голосом без самоперебивания, если AEC слабый.
- Шаги: в `pipeline.rs` не учитывать микрофон, пока идёт озвучка и `barge_in = false`; при `barge_in = true` поднять порог `vad_rms` на время озвучки (новый параметр `barge_rms`).
- Критерий: E2 проходит с `pipeline`.

### J2. Потоковое распознавание

- Цель: снизить задержку pipeline на 0.5–1 с.
- Шаги: провайдер STT по WebSocket (ElevenLabs realtime STT или OpenAI realtime transcription). Сверить протокол по документации на дату работы.
- Критерий: время до первого звука в I2 меньше на 0.5 с.

### J3. Показ состояния на кольце в edge

- Шаги: в `edge.rs` на `state` движка слать `led_anim`: `thinking` — `spin`, `speaking` — `pulse`, `listening` — `solid`.
- Критерий: тест `edge_with_fake_echo` проверяет, что после ответа пришёл `led_anim` с `pulse`.

### J4. Gemini Live по ключу — СДЕЛАНО в коде (`src/engine/gemini.rs`, тест `gemini_live_fake`); с ключом — K4.

---

## Этап K. Этап 4 на живых сервисах и колонке

Код готов и проверен на заглушках (`dotvoice/tests/stage4.rs`, `controller-hook/tests/test_hook_mock.py`). Здесь — проверка вживую. Каждая задача: запиши результат в `docs/LOG.md`.

### K1. Таймеры, будильники, громкость без интернета

- Условие: D1 выполнена (mock на колонке). В `dotvoice.toml`: `engine = "pipeline"`, `[assistant] state_dir = "/data/dotvoice"`, `timezone` владельца.
- Шаги:
  1. Отключи интернет на роутере (или заблокируй исходящий трафик хоста), локальная сеть остаётся.
  2. Скажи «таймер на одну минуту». Если STT облачный и не отвечает — поставь таймер через `curl -X POST …/api/timers -d '{"seconds":60}'` (CONTROL.md).
  3. Дождись звонка. Скажи слово пробуждения — звонок должен погаснуть.
  4. Поставь таймер на 3 минуты, перезапусти контейнер dotvoice (`docker compose restart dotvoice`). Дождись звонка.
  5. Скажи «громкость 3», потом «громче».
- Критерий: звонок через 60 ± 2 с; гаснет словом и кнопкой; таймер после перезапуска звенит; громкость меняется на слух. Режим edge: то же с `dotvoice edge`.

### K2. Запасной движок и оповещение

- Условие: K1. `fallback = ["pipeline"]`, `[notify] provider = "ntfy"`, на телефоне приложение ntfy подписано на тему из `NTFY_TOPIC`.
- Шаги:
  1. Основной `engine = "chatgpt"`; испорти `access_token` в копии `web-session.json` и укажи её в `auth_file`.
  2. Скажи слово пробуждения и вопрос.
- Критерий: колонка говорит «Сессия ChatGPT истекла, отвечает запасной» и отвечает через `pipeline`; на телефон пришло оповещение не позже чем через 30 с; второй звонок за 5 минут не пробует `chatgpt` первым (лог `движок упал` один раз).

### K3. Управление без терминала

- Условие: `[control] enabled = true`, токен в `.env`, package `deploy/homeassistant/dotvoice.yaml` в HA.
- Шаги:
  1. В HA выключи `switch.dotvoice_assistant`. Скажи слово пробуждения.
  2. Включи обратно. Выбери в `input_select.dotvoice_engine` движок `pipeline`.
  3. Собери команду iPhone по `docs/CONTROL.md` и переключи ассистента с телефона.
  4. Скажи «переключись на обычный».
- Критерий: в шаге 1 отвечает обычный EchoMuse/HA (или колонка молчит без HA), в шаге 2 `sensor.dotvoice_engine` = `pipeline`; команда iPhone меняет режим; `GET /api/status` с адреса вне LAN получает 403.

### K4. Gemini Live

- Условие: владелец дал `GEMINI_API_KEY` (AI Studio). Профиль `deploy/profiles/gemini-live.toml`.
- Шаги:
  1. `dotvoice serve --config gemini-live.toml` + `tools/call_wav.py вопрос.wav ответ.wav`.
  2. Если ответа нет: смотри лог `gemini:`. Если ошибка в `setup` — сверь поля с https://ai.google.dev/gemini-api/docs/live и поправь через `[gemini_live.setup_extra]` или код `setup_message`.
  3. На колонке: «поставь таймер на две минуты».
- Критерий: `ответ.wav` содержит речь; таймер создан (`GET /api/timers`); в AI Studio видно использование.

### K5. Лимит трат и язык

- Условие: K4 или ключ OpenAI. `[budget] enabled = true`, `daily_usd = 0.01`.
- Шаги:
  1. Поговори с платным движком до превышения.
  2. Задай вопрос по-английски при `language = "auto"`.
- Критерий: после превышения колонка говорит фразу о лимите, на телефон пришло оповещение, `GET /api/spend` показывает `day_usd ≥ 0.01`; на английский вопрос ответ по-английски, голосом из `voices.en`.

### K6. Несколько слов пробуждения на одной Echo (исследование)

- Условие: K1.
- Факт: EchoMuse держит одну модель `owwModel` на колонку. `[routes] wake` различает слова только между колонками.
- Шаги:
  1. Прочитай в EchoMuse `device/` код wake word (Go) и `controller/em_oww*.py`: можно ли загрузить две модели.
  2. Если можно только на контроллере (wake на контроллере, не на Echo) — оцени CPU хоста на две модели.
  3. Запиши вывод в `docs/LOG.md`.
- Критерий: решение «можно / нельзя / нужен форк» с путями к файлам EchoMuse.

### K7. Память

- Условие: K1.
- Шаги: «запомни, что я пью кофе без сахара»; новый разговор: «какой кофе я пью?»; «что ты помнишь?»; «забудь про кофе».
- Критерий: ответ использует факт; список фактов читается; после «забудь» факта нет в `/data/dotvoice/memory.json`.

## Этап M. Музыка

### M1. Плеер Music Assistant на Echo

- Условие: C2 выполнена, в HA установлен Music Assistant.
- Шаги:
  1. В EchoMuse включи Sendspin (`sendspinEnabled`, EchoMuse `docs/configuration.md`, раздел 07).
  2. В Music Assistant найди плеер Echo. В HA — его `media_player.…`.
  3. Включи на нём любое радио из Music Assistant.
- Критерий: музыка играет на Echo; голосовой ход dotvoice прерывает её и после ответа музыка продолжается.

### M2. Apple Music голосом

- Условие: M1. Владелец добавил провайдер Apple Music в Music Assistant и вошёл (на странице самого MA).
- Шаги:
  1. В HA: `music_assistant.play_media`, `entity_id` из M1, `media_id: Queen`.
  2. В `dotvoice.toml`: `[home_assistant] enabled = true`, `[music] enabled = true`, `default_player` из M1.
  3. Скажи «включи музыку Queen», «пауза», «дальше», «выключи музыку».
- Критерий: каждая команда срабатывает за 3 с; в логе HA видны вызовы `music_assistant.play_media` и `media_player.media_*`.

### M3. AirPlay через сервер (serve) — СДЕЛАНО в коде: `deploy/airplay/`, `src/airplay.rs`

- Условие: B3 (EchoMuse с хуком) и dotvoice serve работают. Хост Linux, сеть host.
- Шаги:
  1. В `config/dotvoice.toml`: `[airplay] enabled = true`, `pipe = "/pipe/airplay"`, `device = "<id колонки из дашборда EchoMuse>"`; `[media] public_url = "http://<IP хоста>:7701"`; `[control] enabled = true`.
  2. `docker compose -f docker-compose.yml -f airplay/docker-compose.airplay.yml up -d`.
  3. На iPhone: Пункт управления → AirPlay → «Echo Кухня». Включи песню в Apple Music.
  4. Замерь задержку: пауза на iPhone → тишина на Echo.
  5. Скажи слово пробуждения посреди песни, задай вопрос.
- Критерий: песня играет на Echo; пауза на iPhone глушит звук (запиши задержку: `idle_s` + буфер плеера EchoMuse); голосовой ход приглушает песню, после ответа она продолжается.

### M4. AirPlay на самой колонке (edge) — СДЕЛАНО в коде: `tools/build-airplay-arm.sh`, `src/airplay.rs`

- Условие: H7 выполнена. Есть `bin/shairport-sync-armv7` (или собери: `tools/build-airplay-arm.sh`, затем `cp /tmp/sps-arm/out/shairport-sync bin/shairport-sync-armv7`).
- Шаги:
  1. Залей бинарник: `tools/provision.sh install <IP Echo>` (кладёт его в `/data/local/bin/shairport-sync`).
  2. В `/data/local/etc/dotvoice.env`: `DV_FW_TCP="7701 5000"`, `DV_FW_UDP="6001:6011"`.
  3. В `/data/local/etc/dotvoice.toml`: `[airplay] enabled = true`, `command = "/data/local/bin/shairport-sync"`, `name = "Echo"`.
  4. Перезапусти edge: `sh /data/local/bin/edge-autostart.sh install`.
  5. Через 1 минуту: `iptables -S INPUT | grep -E '5000|6001'` и `pidof shairport-sync`.
  6. На iPhone выбери «Echo» в AirPlay, включи песню. Пауза. Снова играть. Скажи «стоп».
  7. Во время песни запиши `grep -E 'VmRSS|VmHWM' /proc/$(pidof shairport-sync)/status` и `top -b -n 5 -d 2`.
- Критерий: «Echo» видна на iPhone; песня играет; пауза → тишина ≤ `idle_s` + 1 с; «стоп» глушит до следующей паузы; голосовой ход приглушает песню; `shairport-sync` VmHWM < 20 МБ; вместе с dotvoice CPU < 50% одного ядра.
- Если «Echo» не видна: mDNS. Проверь `netstat -lun | grep 5353`. Если порт занят другим ответчиком и shairport-sync пишет об ошибке mDNS — запиши в `docs/LOG.md`: это блокер (AirPlay 1 без mDNS не виден).

---

## Этап N. Функции колонки (код готов, проверка на Echo)

Код и тесты: `dotvoice/tests/features.rs`, `decode.rs`, `airplay.rs`, `web.rs`, `controller-hook/tests/test_hook_mock.py`. Описание: `docs/MEDIA.md`. Каждую задачу делай в обоих режимах: edge (на Echo) и serve (через сервер). Результат — строка в `docs/LOG.md`.

### N1. Часы и TLS в edge

- Условие: H3. В `[edge] ntp_servers` значения по умолчанию.
- Шаги:
  1. Перезагрузи Echo. Сразу после старта dotvoice: `date` на Echo.
  2. В `/tmp/dotvoice.log` найди строку про часы (`clock`).
  3. Включи радио по https (N2).
- Критерий: `date` отличается от телефона < 5 с; в логе нет ошибок сертификатов. Если SNTP (UDP 123) закрыт роутером — в логе есть переход на HTTP Date, часы всё равно верные.

### N2. Радио и подкасты

- Условие: H3 или serve. В `[media]` две станции `[[media.radio]]` (одна по https, одна плейлист .m3u) и один `[[media.podcasts]]`.
- Шаги:
  1. Скажи «включи радио <имя>». Потом «включи радио <имя> на 1 минуту».
  2. Скажи «включи подкаст <имя>».
  3. Во время звука скажи слово пробуждения и вопрос.
  4. Скажи «стоп». То же через веб-страницу (`http://<адрес>:7701/`, карточка «Медиа»).
  5. В edge во время радио: `top -b -n 5 -d 2`, `grep VmHWM /proc/$(pidof dotvoice)/status`.
- Критерий: звук через ≤ 5 с; таймер выключает через 1 мин ± 5 с; во время ответа радио тише, после ответа громче; «стоп» глушит ≤ 1 с; edge: dotvoice < 30% одного ядра на mp3, VmHWM < 80 МБ.
- Известно: HLS (.m3u8 с сегментами) и m4a с индексом в конце файла в edge не играют — нужна другая станция или serve.

### N3. Звуки для сна с таймером

- Условие: N2. В serve задан `[media] public_url`.
- Шаги: «включи шум дождя на 2 минуты»; «белый шум»; «стоп».
- Критерий: шум с плавным началом; через 2 мин звук плавно гаснет (`fade_s`) и останавливается; будильник во время шума звенит громко, шум приглушается.

### N4. Ночной режим

- Условие: `[night] enabled = true`, окно на ближайшие 10 минут, `volume = 2`, `alarm_volume = 7`, `ignore_wake = true`.
- Шаги: дождись начала окна; скажи слово пробуждения; нажми кнопку Action; поставь будильник на конец окна +1 мин.
- Критерий: в начале окна громкость стала 2 и мигнуло фиолетовым (если `[led] night`); слово игнорируется, кнопка работает; будильник звенит на 7; оповещения на телефон ночью не приходят (кроме N7).

### N5. Дослушивание после ответа

- Условие: `[assistant] follow_up_s = 8`, для одного движка `follow_up = { <движок> = 0 }`.
- Шаги: задай вопрос; после ответа сразу задай второй без слова пробуждения; потом помолчи 10 с. Повтори с движком, где 0.
- Критерий: второй вопрос принят; через 8 с тишины микрофон закрыт (кольцо погасло); с 0 — закрывается сразу после ответа. serve: хук закрывает сессию с причиной `follow_up_end`.

### N6. Сценарии

- Условие: раскомментированы `[[scenes]]` morning и sleep (`deploy/dotvoice.example.toml`), `[weather]` с координатами.
- Шаги: «доброе утро»; «спокойной ночи»; кнопки сценариев на веб-странице.
- Критерий: шаги идут по порядку (громкость, фраза, погода, радио/шум); шаг HA без `[home_assistant]` пропускается с записью в лог, остальные выполняются.

### N7. Кольцо и поиск телефона

- Условие: `[led]` по умолчанию + `timer_running = true`; `[notify] provider = "ntfy"` или `"pushover"`, ключи в env.
- Шаги: таймер на 3 минуты; пропусти будильник (не гаси 1 минуту); «где мой телефон» (днём и ночью).
- Критерий: во время таймера раз в минуту голубая вспышка; после пропущенного будильника янтарное мигание до кнопки или слова; оповещение «где мой телефон» приходит ≤ 10 с и днём, и ночью. Pushover: громко при беззвучном iPhone только если владелец включил Critical Alerts в приложении Pushover.

### N8. Выход 3.5 мм

- Условие: наушники или колонка в гнезде 3.5 мм Echo.
- Шаги: ответ ассистента; радио (N2); будильник.
- Критерий: всё звучит из гнезда, встроенный динамик молчит (переключает emOS сама, dotvoice ничего не делает). Если звук остался в динамике — запиши в `docs/LOG.md` модель Echo и версию emOS.

### N9. Ресурсы всего вместе

- Условие: N2, M4.
- Шаги: в edge включи радио, задай вопрос голосом, потом AirPlay 1 минуту. Каждые 10 с: `free -m`, `grep -E 'VmRSS|VmHWM' /proc/$(pidof dotvoice)/status /proc/$(pidof shairport-sync)/status`, `df -m /data`.
- Критерий: `MemAvailable` не ниже 150 МБ; dotvoice VmHWM < 80 МБ; новых `underrun` в `/tmp/server.log` нет. Запиши числа в `docs/HARDWARE.ru.md` (таблица «Бюджет»), поменяй «оценка» на «замер».

### N10. AirPlay 2 (исследование, не начато)

- Цель: несколько комнат и синхронизация с HomePod.
- Шаги: собрать `shairport-sync --with-airplay-2` и `nqptp` под armv7 musl (нужны libplist, libsodium, libgcrypt, ffmpeg-кодеки ALAC/AAC); открыть TCP 7000, UDP 319/320 и диапазон RTP; nqptp держит порты 319/320 с правами root.
- Критерий: «Echo» в списке AirPlay 2 на iPhone рядом с другой колонкой, звук синхронен; RAM shairport + nqptp < 40 МБ. Если сборка не влезает по месту или памяти — оставить AirPlay 1 на колонке и AirPlay 2 через сервер (M3).
