# Установка dotvoice на Echo Dot 2

[English version](INSTALL.md)

От Echo Dot в коробке до разговора с ChatGPT. Отведите на это вечер; рискованный шаг —
разблокировка. Команды выполняются на компьютере из папки репозитория.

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
- [Codex CLI](https://github.com/openai/codex): `npm i -g @openai/codex` или
  `brew install codex`. Нужен один раз, чтобы колонка вошла в ChatGPT.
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
5. Config → Wake word → **On this Echo**, слово **Hey Jarvis**. Модели скачаются на
   Echo; дождитесь, пока дашборд это покажет.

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

## 6. Конфиг, ключи, сессия ChatGPT

```sh
tools/provision.sh init
tools/chatgpt-login.sh
```

- `init` создаёт `deploy/local/dotvoice.toml` (ChatGPT Voice, Hey Jarvis) и
  `deploy/local/dotvoice.env` (права 600) со случайным токеном для веб-страницы. git
  игнорирует `deploy/local/`.
- Откройте `deploy/local/dotvoice.toml` и задайте `language`, `[assistant] timezone`, а в
  `[chatgpt]` — `timezone` и `timezone_offset_min`.
- `chatgpt-login.sh` открывает браузер: войдите в тот аккаунт ChatGPT, которым будет
  пользоваться колонка. Колонка получает свою сессию в `deploy/local/codex-auth.json`.
  Не копируйте вместо этого свой `~/.codex/auth.json`: колонка и ваш Codex CLI начнут
  выкидывать друг друга из аккаунта. dotvoice продлевает сессию сам.
- Для ChatGPT Dot: `engine = "chatgpt_dot"` и `[chatgpt] dot_id` — часть адреса
  страницы Dot после `/dots/`.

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

## 8. Проверьте

| Действие | Что должно быть |
|---|---|
| Сказать «Hey Jarvis» | Кольцо загорается сразу; можно говорить |
| Спросить что-нибудь | ChatGPT отвечает за несколько секунд |
| Сказать «Hey Jarvis» во время ответа | Замолкает и слушает |
| Молчать | Кольцо гаснет примерно через 25 с |
| Нажать кнопку действия во время разговора | Разговор заканчивается |
| Открыть с телефона (та же Wi-Fi) ссылку из `tools/provision.sh page` | Страница колонки: громкость, радио, будильники, голос |
| AirPlay на «Echo» с iPhone | Музыка играет; слово пробуждения работает |
| Выдернуть Echo из розетки и включить | Через 3 минуты слово снова работает |

## Если что-то не так

- Лог: `tools/provision.sh logs`; состояние: `tools/provision.sh verify`.
- **Сессия ChatGPT кончилась** (смена пароля, «выйти на всех устройствах»):
  `tools/chatgpt-login.sh push`. Следующий разговор пойдёт с новой сессией.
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
