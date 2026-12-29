# Установка dotvoice на Echo Dot 2

[English version](INSTALL.md)

От Echo Dot в коробке до разговора с ассистентом: ChatGPT Voice, Gemini Live, OpenAI
Realtime или своя связка «распознавание → модель → синтез». Отведите на это вечер;
рискованный шаг — разблокировка. Команды выполняются на компьютере из папки репозитория.

## 0. Проверьте колонку

- На дне должна быть модель **RS03QR** (Echo Dot 2-го поколения, 2016). Другая модель —
  дальше не идти.
- **Не настраивайте её в Alexa и не подключайте к Wi-Fi.** Она может обновиться до
  сборки, которую разблокировка не поддерживает.

## 1. Подготовьте компьютер

- Docker. На Mac: Docker Desktop 4.34 или новее, Settings → Resources → Network →
  **Enable host networking** (это нужно контроллеру EchoMuse).
- Python 3, [uv](https://docs.astral.sh/uv/), adb и fastboot.
  Mac: `brew install uv android-platform-tools`.
- Chrome или Edge (мастер EchoMuse работает через WebUSB).
- Только для движков ChatGPT: [Codex CLI](https://github.com/openai/codex),
  `npm i -g @openai/codex` или `brew install codex`. Нужен один раз, чтобы колонка
  вошла в ChatGPT.
- SSH-ключ: `ls ~/.ssh/id_ed25519.pub` или создать: `ssh-keygen -t ed25519`.
- Этот репозиторий: `git clone https://github.com/whiterabbit74/dotvoice.git && cd dotvoice`.

## 2. Разблокируйте Echo

Руководство по разблокировке EchoMuse (https://github.com/wilbowes/EchoMuse, `docs/`)
и README [firebreak](https://github.com/bboe/firebreak). Коротко:

```sh
uvx firebreak@latest unlock
```

- Подключите Echo к компьютеру кабелем с передачей данных; питание идёт по нему же.
- Если запуск прервался, запустите ту же команду ещё раз: она продолжит с места остановки.
- Если ошибка: `uvx firebreak@latest report` и вопрос в Discord EchoMuse.
- На Linux сначала: `echo -1 | sudo tee /sys/bus/usb/devices/*/power/autosuspend`.
- **Не перезагружайте Echo по кругу**, если она не грузится: у каждого слота загрузки
  ограниченное число попыток. См. документацию EchoMuse (восстановление через TWRP:
  зажать **+** при подключении питания).

## 3. Поставьте emOS через контроллер EchoMuse

```sh
tools/provision.sh up
```

Скачивает контроллер EchoMuse (закреплённую версию) и запускает его в Docker. Затем в
Chrome откройте `http://<IP этого компьютера>:8768`:

1. Мастер подготовки, поток **emOS**.
2. На шаге 3 мастер отдаёт исходный загрузочный образ (escrow). **Сохраните его в двух
   местах**: это путь назад.
3. Wi-Fi: имя и пароль. Только WPA2, WPA3 не работает. Если Echo не получает адрес, а
   у роутера одно имя сети для 2,4 и 5 ГГц, временно выключите 5 ГГц.
4. Когда кольцо пульсирует белым, Echo ждёт одобрения: **Approve & Add to Fleet**.
5. Config → Wake word → **On this Echo**, слово **Hey Jarvis**. Готовые модели (Hey
   Jarvis, Alexa, Hey Mycroft, Hey Rhasspy) скачаются на Echo; дождитесь, пока
   дашборд это покажет. Какое слово слушать, dotvoice задаст на шаге 6.

Контроллер не выключайте до шага 7.

## 4. Скачайте программы

```sh
tools/fetch-release.sh
```

Скачивает `dotvoice-armv7`, `dropbear-armv7` и `shairport-sync-armv7` из последнего
релиза на GitHub в `bin/` и проверяет SHA-256. Собрать самому: `tools/build-release.sh all`
(Docker, в первый раз около 10 минут).

## 5. SSH на Echo

У emOS нет SSH-сервера, которым можно пользоваться. Пока Echo подключена по USB:

```sh
python3 tools/bootstrap-ssh.py
```

Скрипт пишет в USB-консоль Echo, заливает SSH-сервер dropbear из `bin/dropbear-armv7`,
добавляет ваш SSH-ключ, запускает SSH и сохраняет IP колонки в `deploy/local/echo.env`.
Если последовательный порт занят, закройте вкладку EchoMuse в Chrome. Несколько портов:
`--port /dev/cu.usbmodem…`. Можно запускать повторно.

**Закрепите этот IP в роутере** (резервирование DHCP по MAC-адресу Echo), чтобы он не
менялся. Если IP всё же сменился, поправьте `deploy/local/echo.env`.

## 6. Конфиг

```sh
tools/provision.sh init
```

- `init` создаёт `deploy/local/dotvoice.toml` (ChatGPT Voice, Hey Jarvis) и
  `deploy/local/dotvoice.env` (права 600) со случайным токеном для веб-страницы. git
  игнорирует `deploy/local/`.
- Откройте `deploy/local/dotvoice.toml` и задайте `language` (например `ru-RU`,
  `en-US`, `de-DE`) и `[assistant] timezone`; для ChatGPT ещё `timezone` и
  `timezone_offset_min` в `[chatgpt]`.
- **Слово пробуждения**: `[edge] wake_model` — `hey_jarvis_v0.1`; на колонке есть и
  `alexa_v0.1`, `hey_mycroft_v0.1`, `hey_rhasspy_v0.1`. Колонка слушает одно слово.
  Слово, обученное на вашем голосе: [tools/wake/](../tools/wake/), затем `NAME.onnx`
  в `deploy/local/wake/` и `wake_model = "NAME"`.
- Движок и ключ сейчас выбирать не нужно: их задают на странице колонки после
  установки (шаг 8). Если уже знаете, `tools/provision.sh init gemini_live` и ключ в
  `deploy/local/dotvoice.env` делают то же отсюда.

## 7. Установка

```sh
tools/provision.sh install
tools/provision.sh down
```

`install` проверяет файлы и Echo, заливает всё, проверяет конфиг на колонке, переключает
прошивку на dotvoice и ждёт, пока прошивка подключится. Каждая строка — `ok` или `ERROR`
с подсказкой; при ошибке install останавливается, не трогая автозапуск на Echo. `down`
выключает контроллер EchoMuse: колонке он больше не нужен.

Если `install` закончился сообщением «the firmware didn't connect»: выполните
`tools/provision.sh down`, выдерните Echo из розетки на 5 секунд, затем
`tools/provision.sh verify`.

## 8. Выберите движок

```sh
tools/provision.sh page
```

Команда печатает ссылку на страницу колонки и пароль вкладки «Ключи». Откройте ссылку
на телефоне или компьютере (та же Wi-Fi); браузер её запомнит.

| Движок | Что сделать |
|---|---|
| ChatGPT Voice (по умолчанию) | `tools/chatgpt-login.sh push`: откроется браузер, войдите в аккаунт ChatGPT, которым будет пользоваться колонка |
| ChatGPT Dot | то же, затем в `deploy/local/dotvoice.toml` `engine = "chatgpt_dot"` и `[chatgpt] dot_id` — часть адреса страницы Dot после `/dots/`; `tools/push-echo-config.sh` |
| Grok Bot | `tools/grok-login.sh push`: откройте ссылку, которую он напечатает, и войдите в аккаунт Grok, которым будет пользоваться колонка; он покажет ваших Ботов. Затем в `deploy/local/dotvoice.toml` `engine = "grok_bot"` и `[grok_bot] agent_id` — id вашего Бота; `tools/push-echo-config.sh` |
| Gemini Live | страница, «Ключи»: `GEMINI_API_KEY` (https://aistudio.google.com/apikey); «Связки»: сделать Gemini Live основной |
| OpenAI Realtime | «Ключи»: `OPENAI_API_KEY` (https://platform.openai.com/api-keys); «Связки»: OpenAI Realtime |
| Своя связка | «Ключи»: ключи нужных провайдеров; «Связки»: распознавание, модель и голос |

- Ключи пишутся сразу на колонку, действуют сразу и больше не показываются. Кнопка
  «Проверить» ходит только в бесплатные эндпоинты.
- В «Связках» задаётся и запасная: если основная не ответила, отвечает она.
- `chatgpt-login.sh` даёт колонке свою сессию. Не копируйте вместо этого свой
  `~/.codex/auth.json`: колонка и ваш Codex CLI начнут выкидывать друг друга из
  аккаунта. dotvoice продлевает сессию сам.
- `grok-login.sh` устроен так же: один вход — одна колонка. После загрузки живая копия —
  на колонке; файлом на компьютере больше не пользуйтесь.

## 9. Проверьте

| Действие | Что должно быть |
|---|---|
| Сказать «Hey Jarvis» | Кольцо загорается сразу; можно говорить |
| Смотреть на кольцо | Горит ровно — слушает, бежит по кругу — думает, мерцает в такт голосу — говорит, не горит — разговора нет (музыка кольцо не зажигает). Синий — обычный помощник, зелёный — Dots |
| Спросить что-нибудь | Ассистент отвечает за несколько секунд |
| Сказать «Hey Jarvis» во время ответа | Замолкает и слушает |
| Молчать | Кольцо гаснет примерно через 25 с |
| Нажать кнопку действия во время разговора | Разговор заканчивается |
| Сказать кодовое слово во время звонка в Dots | Звонок заканчивается (нужна сборка прошивки dot2.4, пока не опубликована; без неё — кнопка); с обычным ассистентом слово значит «замолчи» |
| Открыть с телефона (та же Wi-Fi) ссылку из `tools/provision.sh page` | Страница колонки: громкость, радио, будильники, голос |
| AirPlay на «Echo» с iPhone | Музыка играет; слово пробуждения работает |
| Выдернуть Echo из розетки и включить | Через 3 минуты слово снова работает |

## Если что-то не так

- Лог: `tools/provision.sh logs`; состояние: `tools/provision.sh verify`.
- **Сессия ChatGPT кончилась** (смена пароля, «выйти на всех устройствах»):
  `tools/chatgpt-login.sh push`. Следующий разговор пойдёт с новой сессией.
- **Вход Grok Bot кончился**: `tools/grok-login.sh`, затем `DV_FORCE_PUSH=1
  tools/grok-login.sh push`.
- **Движок на ключе не отвечает**: на странице, вкладка «Ключи», кнопка «Проверить».
  Проверка ходит только в бесплатные эндпоинты.
- **Слово не слышит или ложные срабатывания**: не опускайте `wake_threshold` сильно ниже
  0.5, колонка начнёт просыпаться от телевизора. Модель, обученная на вашем голосе,
  работает намного лучше: [tools/wake/](../tools/wake/).
- **Назад на EchoMuse**: `tools/provision.sh rollback`, затем `tools/provision.sh up`.
  Назад на исходную прошивку Amazon: образ escrow, см. документацию EchoMuse.
- После обновления dotvoice или правки конфига: `tools/deploy-echo.sh`,
  `tools/push-echo-config.sh` (оба ждут, пока ничего не играет).

## Что где лежит на Echo

| Путь | Что |
|---|---|
| `/data/local/bin/dotvoice` | программа (предыдущая: `dotvoice.prev`) |
| `/data/local/etc/dotvoice.toml` | конфиг (предыдущий: `dotvoice.toml.prev`) |
| `/data/local/etc/dotvoice.env` | ключи, права 600 |
| `/data/local/etc/dotvoice/codex-auth.json` | сессия ChatGPT, права 600 |
| `/data/dotvoice/` | состояние: таймеры, настройки со страницы, журнал |
| `/tmp/dotvoice.log` | лог (очищается при перезагрузке) |
| `/data/local/bin/edge-autostart.sh` | сторож, его запускает `start_server.sh` от EchoMuse |
