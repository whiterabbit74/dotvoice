# Управление без терминала: голос, Home Assistant, iPhone

## NOT DONE / NEEDS ATTENTION

1. Не проверено с настоящим Home Assistant и iPhone. HTTP API и страница проверены тестами (`dotvoice/tests/stage4.rs`, `dotvoice/tests/web.rs`) и смоук-тестами в jsdom (`focus`, `picker`, `summary`); синтаксис JS проверен `node --check`.
2. Правка настроек `dotvoice.toml` со страницы не сделана (кроме связок и радио): остальные настройки только показаны.
3. HTTP без TLS. Доступ: только адреса локальной сети + токен. Не пробрасывать порт 7701 в интернет. Снаружи дома — только через VPN (WireGuard, Tailscale).

## Что можно переключать

| Что | Голосом | Home Assistant | iPhone «Команды» |
|---|---|---|---|
| Ассистент вкл/выкл | «выключи ассистента» (включить голосом нельзя: выключенный не слушает) | `switch.dotvoice_assistant` | `POST /api/mode` |
| Движок | «переключись на gemini / chatgpt / конвейер / realtime», «переключись на обычный» | `input_select.dotvoice_engine` | `POST /api/engine` |
| Таймер, будильник | «таймер на 10 минут», «разбуди в 7:30» | `rest_command.dotvoice_timer` | `POST /api/timers` |
| Громкость | «громче», «громкость 5» | `rest_command.dotvoice_volume` | `POST /api/volume` |
| Радио, подкаст, звуки для сна | «включи радио джаз на 30 минут», «включи подкаст …», «шум дождя на час», «стоп» | `rest_command` на `/api/media` (добавить по образцу) | `POST /api/media` |
| Сценарий | «доброе утро», «спокойной ночи» | — | `GET /api/radio` | — | `{"stations":[{"name","url","aliases","fixed"}],"default":true,"catalog":true}`; `fixed` — из `dotvoice.toml` |
| `PUT /api/radio` | `{"stations":[{"name":"…","url":"https://…","aliases":["…"]}]}` (без станций из toml) | как GET; 400 на HLS, повтор имени |
| `DELETE /api/radio` | — | вернуть встроенный список |
| `GET /api/radio/search?q=джаз` | — | `{"results":[{"name","url","codec","bitrate","country","tags"}]}` из radio-browser.info; 502, если каталог не ответил |
| `POST /api/radio/play` | `{"name":"…","url":"https://…","minutes":30}` | `{"said":"…","now":{…}}` |
| `POST /api/scene` |
| Найти телефон | «где мой телефон» | — | `POST /api/find-phone` |

Режим вкл/выкл — общий файл с хуком (`[control] mode_file` = `DOTVOICE_MODE_FILE`). `tools/mode.sh on|off` работает как раньше.

## HTTP API

Включить: `[control] enabled = true`, в `.env` `DOTVOICE_CONTROL_TOKEN=$(openssl rand -hex 16)`. Без токена сервер управления не стартует.
Каждый запрос: заголовок `Authorization: Bearer <токен>`, источник — частный адрес (192.168.x, 10.x, 172.16–31.x, fd00::/8, 127.0.0.1).

| Запрос | Тело | Ответ |
|---|---|---|
| `GET /api/status` | — | `mode`, `engine{engine,default,available}`, `spend`, `budget`, `timers`, `volume` (0..10, null — неизвестна), `media.now.track` (трек радио из ICY или Spotify), `down`, `errors` (последние 20), `settings` |
| `GET /api/config` | — | итоговая настройка по слоям: `toml` (dotvoice.toml), `page` (правки со страницы, settings.json), `merged`, `env` (имя переменной → задана ли, без значений), `bundles` (основная/запасная связка), `runtime` (выбор движка голосом, режим, место, пояс) |
| `GET /api/mode`, `POST /api/mode` | `{"mode":"on"\|"off"\|"toggle"}` | `{"mode":"on"}` |
| `GET /api/engine`, `POST /api/engine` | `{"engine":"pipeline"}` или `{"engine":"auto"}` | движок; 400, если не настроен |
| `GET/POST/DELETE /api/timers` | `{"seconds":600,"label":"чай"}` или `{"time":"07:30","daily":true}`; `device_id` — необязательно | список / `{"cancelled":N}` |
| `DELETE /api/timers/{id}` | — | `{"cancelled":1}`; 404, если нет. `DELETE /api/timers?kind=timer` — только таймеры |
| `GET/POST /api/alarms` | `{"time":"06:45","days":[0,1,2,3,4] или 31,"label":"Работа","tone":"chime"}` (дни: 0 — пн; без дней — разовый) | `{"alarms":[…, "days_text","enabled"],"tones":[{id,title}],"preview","tz"}` |
| `PUT/DELETE /api/alarms/{id}` | любые из `time`, `days`, `label`, `tone`, `enabled` | как GET; 404, если нет |
| `POST /api/alarms/preview` | `{"tone":"chime"}` | мелодия 6 с на колонке (только edge) |
| `POST /api/volume` | `{"level":0..10}` (шаг 0,1) или `{"change":"up"\|"down"}` | `{"ok":true}`; текущая громкость — `volume` в `/api/status` |
| `GET /api/spend` | — | траты за день и месяц, лимиты |
| `GET /api/media` | — | что играет, станции, подкасты, звуки, `sounds_ok`, `airplay` |
| `POST /api/media` | `{"action":"radio"\|"podcast","name":"…","minutes":30}`, `{"action":"sound","name":"rain"\|"white"\|"pink"\|"brown"\|"ocean"\|"fan","minutes":45}`, `{"action":"stop"}` | `{"said":"…","now":{…}}` |
| `POST /api/scene` | `{"name":"morning"}` | `{"said":"…"}`; 404, если нет |
| `POST /api/find-phone` | — | `{"ok":true}`; 400 без `[notify]` |
| `POST /api/led` | `{"pattern":"pulse"\|"solid"\|"spin"\|"off","color":[r,g,b],"seconds":N}` | `{"ok":true}` |
| `GET/POST/DELETE /api/bundles` | `{"primary":{…},"backup":{…}\|null}` | связки, статус с `problems: [{part, text}]`, наличие ключей (без значений) |
| `POST /api/bundles/check` | `{"bundle":{…}}` | `{"ok", "steps", "audio"?}` — проверка сборки или голосового движка со звуком ответа и временем первого звука |
| `GET /api/models/{part}/{provider}` | — | `{"models":[{id,name,note,created,recommended,new,deprecated,access,supports_thinking?}],"default","source":"api"\|"builtin","error"?}` (кэш 10 мин) |
| `GET /api/voices/{part}/{provider}?model=&search=` | — | `{"voices":[{id,name,labels,lang,preview,recommended}],"note"?,"error"?}` (также псевдонимы `/api/voices/elevenlabs`, `/api/voices/gemini`) |
| `POST /api/voices/preview` | `{"part","provider","model"?,"voice"?,"settings"?,"text"?}` | `audio/wav` или `audio/mpeg`, кэш в `state_dir/previews/`, не чаще 1 синтеза в 2 с |
| `GET/PUT/DELETE /api/radio` | `{"stations":[{name,url,aliases}]}` | список станций радио |
| `GET /api/radio/search?q=…` | — | поиск станций в каталоге radio-browser.info (без HLS) |
| `POST /api/radio/play` | `{"name","url","minutes"?}` | `{"said","now"}` |

Без токена, только локальная сеть (для плеера EchoMuse в режиме serve): `GET /media/sound/{kind}?minutes=N` — WAV звука для сна; `GET /media/live/{run_id}` — живой WAV AirPlay, один слушатель на запуск.

Проверка с компьютера:

```sh
curl -s -H "Authorization: Bearer $DOTVOICE_CONTROL_TOKEN" http://192.168.1.20:7701/api/status
```

## Страница в браузере

Адрес: `http://<адрес>:7701/` (тот же порт, что у API; работает и в `serve`, и в `edge`). Страница вшита в бинарник, ~16 КБ, без CDN.

- Первый вход: вставить `DOTVOICE_CONTROL_TOKEN`. Токен хранится в `localStorage` этого браузера. «Выйти» стирает его.
- Есть: вкл/выкл, выбор движка и упавшие движки, таймеры и будильники (список, добавить, отменить один или все), громкость, «Играет» со «Стоп», радио, подкасты и звуки для сна с таймером, сценарии, «Найти телефон», ночной режим (статус), траты за день/месяц и лимиты, последние ошибки движков, настройки (только просмотр).
- Светлая и тёмная тема — по настройке телефона.
- Страница открывается только с частных адресов; без токена API отвечает 401. Заголовки: строгий CSP (без inline-скриптов), `nosniff`, `X-Frame-Options: DENY`.

iPhone, иконка на экран «Домой»: Safari → адрес колонки → «Поделиться» → «На экран „Домой“». Откроется без адресной строки.

## Home Assistant

Файл `deploy/homeassistant/dotvoice.yaml` (package). Шаги — в его шапке. Даёт выключатель ассистента, выбор движка, датчики трат и упавших движков, команды таймера и громкости, скрипт музыки.

## iPhone: «Команды» (Shortcuts)

Команда «Колонка: вкл/выкл ассистента»:

1. Открыть «Команды» → «+» → «Добавить действие».
2. Найти «Получить содержимое URL» (Get Contents of URL).
3. URL: `http://192.168.1.20:7701/api/mode` (адрес сервера с dotvoice).
4. Нажать «Показать ещё»: Метод `POST`.
5. Заголовки → «Добавить новый заголовок»: ключ `Authorization`, значение `Bearer <токен>`.
6. Тело запроса: `JSON` → «Добавить новое поле» → Текст: ключ `mode`, значение `toggle`.
7. Добавить действие «Получить значение из словаря»: ключ `mode`.
8. Добавить действие «Показать уведомление»: текст «Ассистент: » + Значение словаря.
9. Назвать команду «Колонка ассистент». Её можно вызвать Siri: «Привет, Siri, колонка ассистент».

Команда «Колонка: движок»:

1. Действие «Выбрать из меню» с пунктами `auto`, `chatgpt`, `pipeline`, `gemini_live`, `openai_realtime`.
2. В каждом пункте — «Получить содержимое URL»: `http://192.168.1.20:7701/api/engine`, `POST`, тот же заголовок, JSON `engine` = имя пункта.

Команда «Колонка: таймер»: «Запросить ввод» (число, минуты) → «Вычислить» ×60 → «Получить содержимое URL» `POST /api/timers`, JSON `seconds` = результат.

Работает только в домашней Wi-Fi или через VPN до дома.
