# Режим «только на колонке» (edge, без домашнего сервера)

[English version](ON-DEVICE.md)

`dotvoice edge` работает на самой Echo Dot 2 и изображает контроллер EchoMuse на `127.0.0.1:8767`. Прошивка подключается к нему как к обычному контроллеру. Движки, радио и подкасты ходят в интернет прямо с Echo.

## NOT DONE / NEEDS ATTENTION

1. Работает на настоящей Echo владельца с 12.2026. Раньше проверялось в qemu-arm: статический бинарник (12.7 МБ), все интеграционные тесты, `tools/fake_echo.py`, shairport-sync (0.78 МБ) отвечает на запрос AirPlay с подписью RSA.
2. Поток `0x01` после `mic_start` во время сессии: работает на колонке (разговоры с 07.12).
3. Не проверено, что прошивка переходит на новый адрес из `controller.json`, пока связь с домашним контроллером жива (нужен обрыв).
4. Память и CPU на Echo измерены 12.12 (страница «Ресурсы», ~5 ч с разговорами и Spotify): dotvoice 7–25 МБ, свободно не меньше 380 МБ из 481, процессор колонки 14–35 % в среднем за минуту. Цифры ниже, где сказано «qemu», — старые оценки.
5. Автозапуск на Echo работает: после пропаданий питания 12.12 dotvoice поднимался сам. Возврат строки после OTA проверен только тестом на настоящем `start_server.sh` EchoMuse. Если контроллер EchoMuse при OTA перепишет `start_server.sh` дольше чем на 30 с — колонка перезагрузится без dotvoice до следующей проверки.
6. AirPlay 1 на Echo: после заплатки подписи 10.12 полная сессия с `rsaaeskey` даёт 200 на Echo (`LOG.md`); подключение с iPhone проверяет владелец (M4).
7. DNS на emOS работает: движки, Spotify и радио ходят в интернет с колонки (N1).
8. Запасной домашний контроллер (`HOME_CONTROLLER`) в режиме edge идёт без TLS: токен EchoMuse виден в сети. Только для доверенной сети.

## Что решено

| Вопрос | Решение | Где |
|---|---|---|
| Подготовка Echo без постоянного сервера | Полный контроллер EchoMuse в Docker один раз: мастер ставит emOS, Wi-Fi, модели wake word. Модели лежат в `/data/local/share/echomuse/oww`, `/data` переживает перезагрузки. Потом контроллер выключается | `tools/provision.sh`, ROADMAP H2 |
| Автозапуск | Одна строка с меткой `# dotvoice-autostart` в `start_server.sh` перед `# ── Retry loop`. Больше в EchoMuse ничего не меняется. Строку ставит и снимает скрипт; после OTA он возвращает её сам (проверка раз в 30 с) | `tools/edge-autostart.sh`, H7 |
| Файрвол emOS | `init` ставит политику DROP на INPUT и сбрасывает правила при перезапуске сети. Скрипт раз в 30 с добавляет ACCEPT для портов из `DV_FW_TCP` / `DV_FW_UDP` (iptables и ip6tables) | `edge-autostart.sh` |
| TLS | Edge слушает только `127.0.0.1` без TLS. Прошивка с `ca.pem` ходит только по `wss`, поэтому `edge-mode.sh on` откладывает `ca.pem`, `off` возвращает | `tools/edge-mode.sh` |
| Часы | emOS стартует с 2010 года, время ставил контроллер. Без него не работает TLS к облаку. dotvoice при старте сверяет часы по SNTP (time.cloudflare.com, pool.ntp.org, time.google.com), запасной путь — заголовок Date по HTTP; ставит время, если расхождение ≥ 30 с; повтор раз в 6 ч | `src/clock.rs`, N1 |
| 3.5 мм | Выход переключает emOS сама; dotvoice ничего не делает | N8 |

## Что работает на Echo

| Функция | edge (на Echo) | serve (через сервер) |
|---|---|---|
| Ассистент, все движки | да | да |
| Таймеры, будильники, громкость, ночной режим, дослушивание, сценарии, кольцо | да | да (через хук) |
| Радио, подкасты | да: mp3, AAC, m4a, ogg; не HLS, не m4a с индексом в конце | да: плеер EchoMuse, любые форматы его плеера |
| Звуки для сна | да | да, нужен `[media] public_url` |
| Поиск телефона (ntfy, Pushover) | да | да |
| AirPlay | AirPlay 1 (shairport-sync под armv7) | AirPlay 2 (образ shairport-sync в Docker) |
| Home Assistant, Music Assistant | по желанию, по сети | по желанию |
| BLE, OTA прошивки, дашборд EchoMuse | нет: нужен полный контроллер (`edge-mode.sh off`) | да |

## Бюджет ресурсов

Echo: свободно ~293 МБ ОЗУ при работающем сервере EchoMuse (RSS 37 МБ), `/data` свободно 221–374 МБ (журнал EchoMuse, `HARDWARE.ru.md`).

| Что | Флеш | ОЗУ (qemu, с накладными qemu) | CPU |
|---|---|---|---|
| dotvoice edge, покой | 12.2 МБ | 23.5 МБ | — |
| + звук для сна | — | 25.1 МБ | синтез шума, малая доля ядра (оценка) |
| + радио mp3 128 кбит/с | — | 34.2 МБ пик | декодер на x86 (debug): 0.047 с CPU на 1 с звука; A53 — не мерено |
| + AirPlay (PCM из fifo) | — | 33.9 МБ пик | только ресемплинг (оценка: малая доля ядра) |
| shairport-sync (AirPlay 1) | 0.78 МБ | 8.3 МБ | расшифровка AES + ALAC, на A53 не мерено |
| Итого с запасом | ~15 МБ из 221 | ~45 МБ из ~293 | цель < 50% одного ядра вместе со звонком (H6, N9) |

## Как устроено

```
Echo Dot 2 (emOS)
 ├─ init → start_server.sh ─┬─ сервер EchoMuse (прошивка) ── ws://127.0.0.1:8767 ──► dotvoice edge
 │                          └─ [строка dotvoice-autostart] → edge-autostart.sh run (ждёт сервер и память,
 │                               перезапускает dotvoice, возвращает строку после OTA, открывает порты)
 ├─ dotvoice edge → интернет: движки, радио, RSS, ntfy/Pushover, SNTP
 │    └─ shairport-sync (по [airplay] command) → fifo → музыкальная плоскость 0x04
 └─ controller.json: [127.0.0.1:8767] (+ домашний контроллер, если задан)
```

## Переключение

```sh
sh /data/local/bin/edge-mode.sh on       # edge + автозапуск; HOME_CONTROLLER=IP:8767 — запасной
sh /data/local/bin/edge-mode.sh off      # обратно к полному контроллеру, автозапуск снят
sh /data/local/bin/edge-mode.sh status
sh /data/local/bin/edge-autostart.sh status
```

## Установка

По шагам — `INSTALL.ru.md`. Первый SSH — `tools/bootstrap-ssh.py` через USB-консоль (ставит dropbear и ключ), дальше `tools/provision.sh install | verify | rollback`; файлы идут через `ssh 'cat > файл'`.

## SSH (dropbear)

На emOS v0.11 своего sshd нет, поэтому ставим статический Dropbear 2026.94 (`tools/build-dropbear-arm.sh` → `bin/dropbear-armv7`, один файл: dropbear, dropbearkey, scp). Вход только по ключу, пароли отключены.

- Бинарник: `/data/local/bin/dropbearmulti`. Ключи: `/data/local/etc/dropbear/root/.ssh/authorized_keys`, по одному на строку. Host key создаётся сам: `/data/local/etc/dropbear/dropbear_ed25519_host_key`.
- Запускает `edge-autostart.sh` (`ssh_up`): сразу при старте сторожа и после каждого переоткрытия firewall. Rootfs живёт в RAM, поэтому `/etc/passwd` для root (домашний каталог `/data/local/etc/dropbear/root`, оболочка `/system/bin/sh`) пишется заново после каждой загрузки. Порт 22 (`DV_SSH_PORT`) открыт в firewall. `edge-autostart.sh remove` его не закрывает, чтобы не оборвать собственную сессию. Без `authorized_keys` SSH не стартует.
- Ручной запуск и проверка: `sh /data/local/bin/edge-autostart.sh ssh` / `status`.
- С Mac:
  - вход: `ssh root@ECHO_IP`;
  - копирование: только `scp -O file root@ECHO_IP:/data/local/bin/`. Новый scp по умолчанию ходит через SFTP, а его здесь нет;
  - перезагрузка: `busybox reboot`, потому что `/system/bin/reboot` не работает.
- Сборка (Docker): `sh tools/build-release.sh all`.

## Слово пробуждения: модель и порог

Правило: **порог не снижаем сильно, чтобы чинить пропуски.** Порог нужен, чтобы колонка не просыпалась от радио, телевизора и обычной речи. Если слово плохо узнаётся, чиним модель (дообучение, данные, микрофон), а не опускаем порог. Порог допустимо подвинуть только с запасом, проверенным на отложенной записи, где ложных срабатываний 0.

Сейчас (2026-12-09 04:16): модель `hey_jarvis_dot2v1`, наша проверка включается только при оценке основной модели от 0,1 (у `hey_jarvis_dot2v` было 0,005, и она срабатывала на обычную речь хозяина). Откат: `dotvoice.toml.prev-dot2v`. До неё: модель `hey_jarvis_dot2v`: стандартная основная модель и наша проверка голоса хозяина вместо встроенной (`tools/wake/verifier.py`). На отложенных данных 19 из 19 попыток при пороге 0,9, ложных 0 на 32 мин радио, музыки с вокалом и синтезированных ответов. Откат: `dotvoice.toml.prev-dot2`. До неё стояла `hey_jarvis_dot2` (дообучена на голосе хозяина, `tools/wake/`), она давала ложные срабатывания на музыку и голос колонки, `[edge] wake_threshold = 0.9`, `[edge.device_config] bargeInThreshold = 0.9` (порог во время музыки и ответа; при 0.7 были ложные срабатывания на музыку и голос самой колонки), `owwMinFrames = 2`. На отложенной записи модель узнаёт 19 из 19 попыток при любом пороге от 0,8 до 0,98, ложных 0. Стандартная `hey_jarvis_v0.1` оставлена на колонке для отката, копия конфига: `/data/local/etc/dotvoice.toml.prev-model`. У стандартной модели встроенный verifier отсеивает голос хозяина, её оценки не выше 0,49, поэтому с ней порог приходилось держать на 0,15.

## Прошивка EchoMuse

С 2026-12-10 01:09 UTC в слоте `server_b` своя сборка `v2.20.0-dot2.1`: официальная v2.20.0 и клипы срабатываний (звук 2 с до оценённого кадра и 0,5 с после для каждого срабатывания и почти-срабатывания, кадр 0x40, только контроллеру, объявившему `wake_clip`; см. `tools/wake/README.ru.md`, «Клипы срабатываний»). Исходники: `~/Work/github/echomuse-dot2`, ветка `dot2-wakeclip`, сборка `cd device && ./compile.sh`. Слоты: `server_b` = v2.20.0-dot2.1, `server_b.v2.20.0` = официальная v2.20.0 (релиз `server`, sha256 `9d11a41f…ca4b`), для ручного отката: `cp -p server_b.v2.20.0 server_b`, затем `kill` процесса `server`; `server_a` = заводская v2.19.0 (автооткат после трёх быстрых падений); `server_b.dot2.1` = прежняя сборка на 2.19.

### Своя сборка v2.19.0-dot2.1 (2026-12-08, теперь запасная)

EchoMuse v2.19.0 и три исправления из основной ветки, чтобы убрать ложные срабатывания слова.

- [#1238](https://github.com/wilbowes/EchoMuse/pull/1238), только часть про микрофоны. Раньше чтение всего кольца ALSA каждые ~2 с отдавало слову 128 мс старого звука. Симптом: строка `[mic] clock ... capture fast` в `/tmp/server.log`, расхождение росло до −10 с за сутки. После исправления оно держится около −160 мс. Часть про loopback не перенесена: Dot 2 гасит эхо по каналу ch8.
- [#1237](https://github.com/wilbowes/EchoMuse/pull/1237): направленный микрофон анализирует весь пакет звука, а не его первую пятую часть.
- [#1156](https://github.com/wilbowes/EchoMuse/pull/1156) и [#1158](https://github.com/wilbowes/EchoMuse/pull/1158): ключ `owwMinFrames`, сколько кадров подряд должны пройти порог. Задаётся в `[edge.device_config]`, сейчас `owwMinFrames = 2`.

Исходники лежат в `~/Work/github/echomuse-dot2`, ветка `dot2-wakefix`. Сборка: `docker build --platform linux/amd64 -t echomuse-compiler device/compiler/`, затем команда `go build` из `.github/workflows/release.yml` с версией `v2.19.0-dot2.N`. Прошивка ставится в слот: `scp -O` в `/data/local/bin/server_b`, затем `ln -sf server_b server` и `kill` процесса `server`, после чего `start_server.sh` перезапускает его сам. После трёх быстрых падений он сам вернёт `server_a`, это заводская v2.19.0. Вернуть её вручную: `ln -sf server_a server`, затем `kill`.

## Источники

- EchoMuse: `device/internal/discovery/static.go` (`controller.json`), `emos/init/init.c` (firewall: DROP, loopback, sport 5353), `controller/device_payloads/start_server.sh`, `controller/docker-compose.deploy.yml`, `JOURNAL.md`.
- shairport-sync 4.3.7: `audio_pipe.c` (fifo открыт всё время), `shairport.c` (по умолчанию S16_LE 44100).
- Docker host network на Mac: https://docs.docker.com/engine/network/drivers/host/

## Конфиг колонки в git (09.12.2026)

Рабочий `/data/local/etc/dotvoice.toml` хранится у владельца в `deploy/local/dotvoice.toml` (git его не видит; общий шаблон — `deploy/dotvoice.toml`). Правки — там, затем `tools/push-echo-config.sh` (проверка `check-config` бинарником колонки, копия `.prev`, перезапуск, когда ничего не играет). `tools/push-echo-config.sh diff` — разница с колонкой, `pull` — забрать конфиг с колонки, если правили на месте. Что получилось вместе с правками со страницы и связками — `GET /api/config`.
