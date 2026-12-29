# dotvoice: голосовой ассистент на Echo Dot 2

[English version](README.md)

dotvoice превращает Amazon Echo Dot второго поколения в голосового ассистента на
ваш выбор: ChatGPT Voice через свой аккаунт ChatGPT, ваш собственный Grok Bot, Gemini
Live, OpenAI Realtime или своя связка «распознавание речи → любая языковая модель → синтез речи».
Говорите «Hey Jarvis» и разговаривайте. Без Alexa, без облака Amazon и без
домашнего сервера: всё работает на самой колонке. Сначала Echo разблокируют и ставят
на неё emOS с прошивкой EchoMuse ([EchoMuse](https://github.com/wilbowes/EchoMuse));
dotvoice — ассистент поверх неё.

## Как она разговаривает: на выбор

| `engine` | Что | Нужно | Голосовые команды |
|---|---|---|---|
| `chatgpt` | ChatGPT Voice | аккаунт ChatGPT | нет, только разговор |
| `chatgpt_dot` | один из ваших ChatGPT Dot | аккаунт ChatGPT | нет, только разговор |
| `grok_bot` | ваш собственный Grok Bot, с его памятью и задачами | аккаунт Grok | нет, только навыки самого Бота |
| `gemini_live` | Gemini Live API | ключ Google AI Studio (есть бесплатный уровень) | да |
| `openai_realtime` | OpenAI Realtime API | ключ OpenAI API | да |
| `pipeline` | распознавание → модель → синтез: OpenAI, Claude, ElevenLabs, OpenRouter или локальные серверы | их ключи; для локальных — не нужны | да |

- **Голосовые команды**: таймеры, будильники, громкость, радио, подкасты, звуки для
  сна, погода, поиск в интернете, память, поиск телефона, Home Assistant. С ChatGPT
  это делают кнопки громкости, кнопка действия и страница колонки.
- При установке ничего выбирать не нужно: после неё на странице колонки
  выбирается движок, вводятся ключи и задаётся запасной (не ответил ChatGPT —
  отвечает Gemini).
- Кнопка действия может запускать другой движок: «Hey Jarvis» — разговор с
  ChatGPT, кнопка — Gemini с голосовыми командами (`[routes] button`).
- Готовые конфиги других поставщиков: [deploy/profiles/](deploy/profiles/). Все
  настройки: [deploy/dotvoice.example.toml](deploy/dotvoice.example.toml). Подробно:
  [docs/ENGINES.ru.md](docs/ENGINES.ru.md).

## Прежде чем начать

- **Движки ChatGPT неофициальные.** `chatgpt` и `chatgpt_dot` ходят в те же голосовые
  эндпоинты, что и веб-версия chatgpt.com, под вашим аккаунтом. OpenAI может поменять
  их в любой день, и они перестанут работать до обновления проекта. Убедитесь, что
  такое использование допустимо для вашего аккаунта по условиям OpenAI. Движки на
  API-ключах работают через официальные API.
- **Движок Grok Bot тоже неофициальный.** `grok_bot` ходит в тот же сервис, что и
  приложения Grok Bot, под вашим аккаунтом, и может перестать работать в любой день.
  Убедитесь, что это допустимо по условиям xAI и Cursor: условия Cursor запрещают
  обратную разработку, аккаунт могут ограничить. Вход на колонке открывает весь
  аккаунт, а попросить Бота что-то сделать через его аккаунты может любой в комнате.
- **Разблокировка может окирпичить Echo.** Следуйте руководству EchoMuse и сохраните
  резервный образ, который оно выдаёт.
- Проект не связан с OpenAI, xAI, Cursor, Google, Amazon и EchoMuse.

## Что нужно

- Echo Dot **2-го поколения** (модель RS03QR, 2016). Другие поколения не поддерживаются.
- Кабель micro-USB с передачей данных, а не только зарядкой.
- Mac или Linux с Docker, Python 3 и Chrome или Edge. Для ChatGPT ещё
  [Codex CLI](https://github.com/openai/codex) (`npm i -g @openai/codex`) для входа.
  Для Grok Bot — [Rust](https://rustup.rs) (вход запускает dotvoice на компьютере).
- Аккаунт ChatGPT с голосом, аккаунт Grok с Ботом или API-ключ выбранного движка.
- Wi-Fi с WPA2 (сети только с WPA3 не подходят).

## Установка

Подробно: [docs/INSTALL.ru.md](docs/INSTALL.ru.md). Коротко:

```sh
uvx firebreak@latest unlock              # 1. разблокировать Echo (руководство EchoMuse)
tools/provision.sh up                    # 2. контроллер EchoMuse: emOS, Wi-Fi, модели слова
tools/fetch-release.sh                   # 3. скачать программы для Echo
python3 tools/bootstrap-ssh.py           # 4. SSH на Echo через USB-кабель
tools/provision.sh init                  # 5. свой конфиг в deploy/local/
tools/provision.sh install               # 6. залить, переключить Echo на dotvoice, проверить
tools/provision.sh down                  # 7. контроллер больше не нужен
tools/provision.sh page                  # 8. страница колонки: выбрать движок, вставить ключ
```

Для ChatGPT ключ не нужен: `tools/chatgpt-login.sh push` входит в ваш аккаунт
на колонке. Для Grok Bot тоже: `tools/grok-login.sh push`, затем `[grok_bot] agent_id`.

## Как пользоваться

- **«Hey Jarvis»**, потом говорить. Разговор идёт, пока вы говорите, и закрывается
  после 25 с тишины. Колонка слушает одно слово: Hey Jarvis, Alexa, Hey Mycroft или
  Hey Rhasspy (`[edge] wake_model`), или обученное на вашем голосе:
  [tools/wake/](tools/wake/).
- **Кнопка действия** (с точкой): начать разговор; во время разговора — положить
  трубку; остановить музыку и будильник.
- **Кнопки громкости**: громкость.
- **Страница** `http://<ip-колонки>:7701`: громкость, радио, звуки для сна, таймеры,
  выбор движка и голоса, ключи, журнал. Ссылку с токеном печатает
  `tools/provision.sh page`; браузер запоминает токен после первого входа.
- **AirPlay**: колонка видна на iPhone и Mac как «Echo».
- Закрепите IP колонки на роутере (резерв DHCP), чтобы страница и скрипты всегда её
  находили.

## Как устроено

```
Echo Dot 2 (emOS)
├─ прошивка EchoMuse: микрофоны, эхоподавление, слово пробуждения (openWakeWord), динамик, кольцо
│     │ WebSocket на 127.0.0.1:8767: управление (JSON) и звук
│     ▼
└─ dotvoice edge: один статический бинарник ARMv7
      ├─ разговор: микрофон → движок → динамик
      ├─ движки: chatgpt, chatgpt_dot, grok_bot, gemini_live, openai_realtime, pipeline, mock
      ├─ радио, звуки для сна, AirPlay (shairport-sync)
      └─ страница и HTTP API на :7701
```

dotvoice изображает для прошивки контроллер EchoMuse прямо на колонке. Сторож
(`tools/edge-autostart.sh`) запускает его при загрузке и перезапускает за секунды
после падения или зависания. Подробно: [docs/ON-DEVICE.ru.md](docs/ON-DEVICE.ru.md).

## Обновление

```sh
tools/fetch-release.sh                   # новые программы в bin/
tools/deploy-echo.sh                     # залить dotvoice, перезапустить, когда ничего не играет
tools/push-echo-config.sh                # залить deploy/local/dotvoice.toml (сначала проверка на Echo)
```

## Сборка и тесты

```sh
cd dotvoice && cargo test                # тесты на компьютере
tools/build-release.sh all               # программы для Echo в Docker (tools/builder) → bin/
for t in tools/tests/test_*.sh; do sh "$t"; done
```

Релизы собирает GitHub Actions по тегу `v*` (`.github/workflows/release.yml`).

## Документы

| Путь | Что |
|---|---|
| [docs/INSTALL.ru.md](docs/INSTALL.ru.md) | установка по шагам |
| [docs/ENGINES.ru.md](docs/ENGINES.ru.md) | движки и провайдеры |
| [docs/ON-DEVICE.ru.md](docs/ON-DEVICE.ru.md) | работа на колонке: сторож, файрвол, откат |
| [docs/CONTROL.ru.md](docs/CONTROL.ru.md) | HTTP API, Home Assistant, Быстрые команды iPhone |
| [docs/MEDIA.ru.md](docs/MEDIA.ru.md) | радио, звуки для сна, AirPlay |
| [docs/MUSIC.ru.md](docs/MUSIC.ru.md) | музыка голосом: Spotify, Apple Music через Music Assistant |
| [docs/VOLUME.ru.md](docs/VOLUME.ru.md) | шкала громкости, выравнивание источников |
| [docs/HARDWARE.ru.md](docs/HARDWARE.ru.md) | железо Echo Dot 2, сравнение со Станцией Лайт |
| [docs/PROTOCOLS.md](docs/PROTOCOLS.md) | протоколы EchoMuse и ChatGPT |
| [tools/wake/README.ru.md](tools/wake/README.ru.md) | обучение модели слова на своём голосе |
| `docs/AUDIT-*.md`, `docs/plan-*.md`, `docs/LOG.md` | аудиты, планы и журнал разработки |

## Лицензия

MIT, см. [LICENSE](LICENSE). В релизных бинарниках есть чужой код, список —
[THIRD-PARTY.md](THIRD-PARTY.md).
