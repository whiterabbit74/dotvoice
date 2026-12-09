# План: открыть репозиторий на GitHub (09.12.2026)

Цель: чужой человек с Echo Dot 2 по README и `docs/INSTALL.md` доходит от коробки до разговора с ChatGPT Voice. Главное позиционирование: колонка для ChatGPT Voice / ChatGPT Dot. В этом режиме только разговор, команд голосом нет (таймеры, радио, громкость — кнопкой и на странице).

## Решения (по умолчанию, можно поменять)

| Вопрос | Решение |
|---|---|
| Лицензия | MIT |
| Язык | `README.md` английский, `README.ru.md` русский; `docs/INSTALL.md` и `docs/INSTALL.ru.md`; остальные технические документы остаются русскими |
| Движок по умолчанию | `chatgpt` (ChatGPT Voice по подписке), запасного нет; `chatgpt_dot` — вариант |
| Личное | `deploy/local/` (свой конфиг колонки, адрес `ECHO`) не в git; свои модели слова `tools/wake/*.onnx` не в git; `bin/` не в git → GitHub Releases из CI |
| История | публикуется новая история одним коммитом (ветка `public`); старая история остаётся в приватном репозитории `whiterabbit74/dot2voice`. Создание публичного репо и push — только после «да» владельца |
| Первый вход на новую колонку | USB-консоль (`f_acm`, `/dev/cu.usbmodem*`): `tools/bootstrap-ssh.py` кладёт dropbear, ключ и сторож, дальше всё по SSH. В emOS sshd нет (EchoMuse `emos/README.md`: «dropbear, per-device opt-in») |
| Сертификаты | в бинарнике (`webpki-root-certs`): если в системе нет корней и `SSL_CERT_FILE` не задан, dotvoice пишет PEM в `/data/local/etc/dotvoice/ca-certificates.crt` и ставит `SSL_CERT_FILE` до создания HTTP-клиентов |
| Токен ChatGPT | `codex`-сессия обновляется сама (refresh_token → `auth.openai.com/oauth/token`). Для колонки — отдельный `codex login` (`tools/chatgpt-login.sh`, свой `CODEX_HOME`), иначе колонка и Codex CLI на компьютере выбивают друг друга (refresh_token одноразовый) |
| IP колонки | DHCP-резерв на роутере владельца (сделан 09.12); в INSTALL — совет закрепить IP |
| Автор публичного коммита | `whiterabbit74 <37980004+whiterabbit74@users.noreply.github.com>`: в старой истории личная почта, поэтому публикуется снимок дерева, а не история |
| Ветка `public` | собирается без checkout (`git commit-tree HEAD^{tree}`), чтобы не трогать общее рабочее дерево; обновление — новый снимок поверх `public` |
| `dotvoice/data/check-phrase.wav` | был записан голосом macOS `say` (лицензия Apple запрещает публиковать такие записи). Заменён 9c5b71f: ElevenLabs, стандартный голос Sarah, платный тариф, фраза «Hi, this is a connection check.» |

## Этапы

| # | Что | Статус |
|---|---|---|
| 1 | DHCP-резерв колонки на роутере | сделано 09.12 09:13 |
| 2 | Код: встроенные сертификаты, обновление токена codex, версия с коммитом, `check-config` проверяет модель слова и программы | сделано: ffe39f9, 125bc1e |
| 3 | Инструменты: `bootstrap-ssh.py`, `chatgpt-login.sh`, `provision.sh` под текущую колонку, адрес `ECHO` из `deploy/local/echo.env` | сделано: 13f4057, e76ea86, 008400b, aed5d83, 06f6fe3, 07f4648, 4074b3b, 00860aa |
| 4 | Сборка: `tools/builder/Dockerfile`, CI (тесты + релиз armv7) | сделано: 7814d12, 6d3cc24, 577c0e7 |
| 5 | Репозиторий: `.gitignore`, личное в `deploy/local/`, LICENSE, THIRD-PARTY, README, INSTALL, чистка устаревших документов | сделано: 9ab1ec3, 36e2301, 60fccfa, a33bd30 |
| 6 | Проверка: `cargo test`, тесты скриптов, сборка в новом образе, заливка на свою колонку, `check-config` на колонке | сделано 09.12: cargo test Linux и macOS зелёные (macOS после f813f23), 4 набора тестов скриптов, сборка a33bd30 залита, verify весь ok, check-config без SSL_CERT_FILE ok |
| 7 | Ветка `public` с одной историей, gitleaks, просмотр дерева | gitleaks по дереву чист (2befac7); «да» владельца 09.12; публичный репозиторий `whiterabbit74/dotvoice` |

## Ограничения

- В этом же checkout работают другие сессии: не трогать их незакоммиченные файлы (`control.rs`, `engine/mod.rs`, `mcp.rs` на 09.12), коммитить только свои файлы.
- Свой конфиг колонки владельца (`gemini_live`, своя модель слова, MCP, журнал) не меняется: он переезжает в `deploy/local/dotvoice.toml`.

## Журнал

- 09.12: аудит установки (ответ в чате): `provision.sh` отстал от колонки — нет первого входа, сертификатов, моделей, Soloist; бинарник в git на 28 коммитов старше; образ сборщика только на этом Mac.
- 09.12: gitleaks по всей истории (192 коммита) — утечек нет. Токен codex на колонке живёт ~10 дней (осталось 747 592 с), сам не обновлялся; файл на колонке — копия `~/.codex/auth.json` с Mac (общий refresh_token).
- 09.12: на macOS падал `engine_failure_notice_plays_fully`: фраза о сбое шла в облачный TTS без ключа и ждала сеть до 15 с. Починено в f813f23: без ключа сразу сигналы.
