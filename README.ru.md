# dotvoice: ChatGPT Voice на Echo Dot 2

[English version](README.md)

dotvoice превращает Amazon Echo Dot второго поколения в колонку с ChatGPT Voice.
Говорите «Hey Jarvis» и разговаривайте с ChatGPT через свой аккаунт ChatGPT. Без
Alexa, без облака Amazon и без домашнего сервера: всё работает на самой колонке.
Сначала Echo разблокируют и ставят на неё emOS с прошивкой EchoMuse
([EchoMuse](https://github.com/wilbowes/EchoMuse)); dotvoice — ассистент поверх неё.

> **В режиме ChatGPT колонка только разговаривает.** У ChatGPT Voice и ChatGPT Dot
> здесь нет инструментов: голосом не поставить таймер, не поменять громкость и не
> включить радио. Для этого есть кнопки громкости, кнопка действия и страница
> колонки. Нужны голосовые команды — выберите движок на API-ключах (`gemini_live`,
> `openai_realtime`, `pipeline`), см. [docs/ENGINES.md](docs/ENGINES.md).

## Прежде чем начать

- **Неофициально.** Движки `chatgpt` и `chatgpt_dot` ходят в те же голосовые
  эндпоинты, что и веб-версия chatgpt.com, под вашим аккаунтом. OpenAI может поменять
  их в любой день, и проект перестанет работать до обновления. Убедитесь, что такое
  использование допустимо для вашего аккаунта по условиям OpenAI.
- **Разблокировка может окирпичить Echo.** Следуйте руководству EchoMuse и сохраните
  резервный образ, который оно выдаёт.
- Проект не связан с OpenAI, Amazon и EchoMuse.

## Что нужно

- Echo Dot **2-го поколения** (модель RS03QR, 2016). Другие поколения не поддерживаются.
- Кабель micro-USB с передачей данных, а не только зарядкой.
- Mac или Linux с Docker, Python 3, Chrome или Edge и [Codex CLI](https://github.com/openai/codex)
  (`npm i -g @openai/codex`) для входа в ChatGPT.
- Аккаунт ChatGPT с голосом.
- Wi-Fi с WPA2 (сети только с WPA3 не подходят).

## Установка

Подробно: [docs/INSTALL.ru.md](docs/INSTALL.ru.md). Коротко:

```sh
uvx firebreak@latest unlock              # 1. разблокировать Echo (руководство EchoMuse)
tools/provision.sh up                    # 2. контроллер EchoMuse: emOS, Wi-Fi, модели слова
tools/fetch-release.sh                   # 3. скачать программы для Echo
python3 tools/bootstrap-ssh.py           # 4. SSH на Echo через USB-кабель
tools/provision.sh init                  # 5. свой конфиг и ключи в deploy/local/
tools/chatgpt-login.sh                   # 6. сессия ChatGPT для колонки
tools/provision.sh install               # 7. залить, переключить Echo на dotvoice, проверить
tools/provision.sh down                  # 8. контроллер больше не нужен
```

## Как пользоваться

- **«Hey Jarvis»**, потом говорить. Разговор идёт, пока вы говорите, и закрывается
  после 25 с тишины.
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
      ├─ движки: chatgpt, chatgpt_dot, gemini_live, openai_realtime, pipeline, mock
      ├─ радио, звуки для сна, AirPlay (shairport-sync)
      └─ страница и HTTP API на :7701
```

dotvoice изображает для прошивки контроллер EchoMuse прямо на колонке. Сторож
(`tools/edge-autostart.sh`) запускает его при загрузке и перезапускает за секунды
после падения или зависания. Подробно: [docs/ON-DEVICE.md](docs/ON-DEVICE.md).

| `engine` | Что | Оплата | Команды голосом |
|---|---|---|---|
| `chatgpt` | ChatGPT Voice | ваш аккаунт ChatGPT | нет |
| `chatgpt_dot` | ChatGPT Dot | ваш аккаунт ChatGPT | нет |
| `gemini_live` | Gemini Live API | ключ Google AI Studio (есть бесплатный уровень) | да |
| `openai_realtime` | OpenAI Realtime API | ключ OpenAI API | да |
| `pipeline` | распознавание → LLM → синтез, любые провайдеры или локальные серверы | ключи | да |
| `mock` | повторяет сказанное | — | нет |

Готовые конфиги: [deploy/profiles/](deploy/profiles/). Все настройки:
[deploy/dotvoice.example.toml](deploy/dotvoice.example.toml).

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
| [docs/ENGINES.md](docs/ENGINES.md) | движки и провайдеры |
| [docs/ON-DEVICE.md](docs/ON-DEVICE.md) | работа на колонке: сторож, файрвол, откат |
| [docs/CONTROL.md](docs/CONTROL.md) | HTTP API, Home Assistant, Быстрые команды iPhone |
| [docs/MEDIA.md](docs/MEDIA.md) | радио, звуки для сна, AirPlay |
| [docs/PROTOCOLS.md](docs/PROTOCOLS.md) | протоколы EchoMuse и ChatGPT |
| [tools/wake/](tools/wake/) | обучение модели слова на своём голосе |
| `docs/AUDIT-*.md`, `docs/plan-*.md`, `docs/LOG.md` | аудиты, планы и журнал разработки |

## Лицензия

MIT, см. [LICENSE](LICENSE). В релизных бинарниках есть чужой код, список —
[THIRD-PARTY.md](THIRD-PARTY.md).
