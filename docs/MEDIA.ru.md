# Функции колонки: радио, подкасты, сон, ночь, сценарии, кольцо, телефон, AirPlay

[English version](MEDIA.md)

Работают в обоих режимах: на самой Echo (`dotvoice edge`) и через сервер (`dotvoice serve` + хук EchoMuse). Настройки — `deploy/dotvoice.example.toml`. Проверка на Echo — `ROADMAP.md`, этап N и M3–M4.

## NOT DONE / NEEDS ATTENTION

1. Ни одна функция не проверена на Echo и с настоящими станциями, лентами, ntfy, Pushover, iPhone. Проверено тестами на заглушках: `dotvoice/tests/{features,decode,airplay,web,stage4}.rs`, `controller-hook/tests/test_hook_mock.py`, те же тесты под ARM в qemu.
2. edge не играет HLS (`.m3u8` с сегментами) и m4a с индексом `moov` в конце файла (ошибка «missing moov atom»). Через сервер играет плеер EchoMuse.
3. CPU декодера на Cortex-A53 не измерен (на x86 debug: mp3 0.047, AAC 0.015, ogg 0.024 с CPU на 1 с звука).
4. AirPlay 1: принимающая часть проверена в qemu (RTSP OPTIONS с подписью RSA), передача с iPhone не проверялась. Формат fifo (s16le 44.1 кГц стерео) взят из исходников shairport-sync 4.3.7.
5. AirPlay 2 на самой колонке не собран: нужны nqptp, libplist, libsodium, libgcrypt, кодеки ffmpeg, порты 319/320 и 7000 (ROADMAP N10). Через сервер AirPlay 2 даёт образ `mikebrady/shairport-sync`.
6. «Где мой телефон» на беззвучном iPhone: громко только Pushover с включёнными Critical Alerts в его приложении. В ntfy для iOS критических оповещений нет (ntfy issue #332).
7. Кольцо «пропущенный будильник» в тесте edge не проверено (ждать 60 с); проверено через хук.
8. Встроенные станции проверены 02.12 только из облачного браузера (поток открылся и играл), не на Echo. Поток может переехать: тогда станцию поправить на вкладке «Радио».
9. Европа Плюс и Наше Радио не вошли во встроенный список: их потоки на нестандартных портах не открылись из облачного браузера. Голосом они ищутся в каталоге.
10. Поиск в каталоге radio-browser.info проверен на поддельном сервере. Формат ответа сверен с живым каталогом (CSV, 02.12); живой поиск из dotvoice не запускался: песочница не пускает к каталогу.

## Что умеет

| Функция | Голосом | Настройка | edge | serve |
|---|---|---|---|---|
| Радио | «включи радио рекорд транс», «включи какое-нибудь техно», «… на 30 минут» | встроенный список, вкладка «Радио», `[[media.radio]]` (.m3u/.pls разворачиваются), каталог radio-browser.info | декодер symphonia: mp3, AAC, m4a, ogg/vorbis → 48 кГц моно, музыкальные кадры 0x04 | URL плееру EchoMuse (`em_player.play`) |
| Подкасты | «включи подкаст …» (последний выпуск) | `[[media.podcasts]]` url = RSS | так же | так же |
| Звуки для сна | «шум дождя на час», «белый шум», «стоп» | `sleep_minutes`, `sound_gain`, `fade_s` | синтез на колонке: white, pink, brown, rain, ocean, fan | WAV с `/media/sound/{kind}`; нужен `[media] public_url` |
| Ночной режим | — | `[night]` start, end, volume, day_volume, ignore_wake, quiet_notify, follow_up_s, alarm_volume | да | да (громкость будильника через хук) |
| Дослушивание | вопрос сразу после ответа без слова | `[assistant] follow_up_s`, `follow_up = { движок = N }` | да | хук держит сессию `follow_up_s` + 1.2 с |
| Сценарии | фраза из `phrases` | `[[scenes]]`: volume → say → weather → calendar → ha → radio/podcast/sound | да | да |
| Кольцо | — | `[led]` missed, timer_running, night, errors | `led_anim` | `led_anim`, если колонка умеет и не слушает |
| Найти телефон | «где мой телефон» | `[notify]` ntfy или pushover | да | да |
| 3.5 мм | — | — | переключает emOS | переключает emOS |
| AirPlay | — (с телефона) | `[airplay]` | AirPlay 1, `command` запускает shairport-sync | AirPlay 2 в Docker (`deploy/airplay/`) |

Во время ответа ассистента музыка приглушается (`duck`), будильник приглушает музыку и звенит громкостью `alarm_volume`. «Стоп» голосом, кнопка «Стоп» на веб-странице и `POST /api/media {"action":"stop"}` гасят любой звук.

## Радио

Порядок поиска станции по фразе:

1. Станции из `[[media.radio]]` в `dotvoice.toml`.
2. Список с вкладки «Радио» (`state_dir/radio.json`). Пока его не меняли — встроенный список ниже (`builtin_radio = true`).
3. Каталог radio-browser.info (`radio_catalog = true`): по названию, затем по жанру («техно» → тег techno), затем по названию латиницей. Первая станция по популярности, только MP3/AAC/OGG без HLS.
4. Music Assistant, если он включён.

Слова «радио», «станцию», «какое-нибудь» не считаются. Побеждает самое длинное совпадение: «рекорд транс» → Рекорд Трансмиссия, «рекорд» → Радио Рекорд.

Вкладка «Радио»: список станций (включить, имя, ссылка, синонимы для голоса, удалить), поиск в каталоге (послушать, добавить), добавить по ссылке, вернуть список по умолчанию. Ссылки `.m3u8` (HLS) не принимаются. API — `docs/CONTROL.ru.md`.

### Встроенный список

Все ссылки — прямые потоки (не HLS). «Проверен» = 02.12.2026 поток открылся в облачном браузере и играл (счётчик времени шёл). Рекорд: `https://radiorecord.hostingradio.ru/<канал>96.aacp`, AAC 96 кбит/с, ссылки взяты из API https://www.radiorecord.ru/api/stations/.

| Станция | Синонимы (часть) | Поток | Проверен |
|---|---|---|---|
| Радио Рекорд | рекорд, record | `rr_main96.aacp` | да |
| Рекорд Дип | дип, дип хаус | `deep96.aacp` | да |
| Рекорд Прогрессив | прогрессив | `progr96.aacp` | да |
| Рекорд Трансмиссия | транс, рекорд транс | `tm96.aacp` | да |
| Рекорд Техно | техно | `techno96.aacp` | да |
| Рекорд Транс Хитс | транс хиты | `trancehits96.aacp` | да |
| A State of Trance | асот | `asot96.aacp` | да |
| Рекорд Хардстайл | хардстайл | `teo96.aacp` | да |
| Рекорд Чилаут | чилаут | `chil96.aacp` | да |
| Рекорд Минимал | минимал | `mini96.aacp` | да |
| Рекорд Эмбиент | эмбиент | `ambient96.aacp` | да |
| Пиратская станция | драм н бейс, днб | `ps96.aacp` | да |
| Рекорд Нейрофанк | нейрофанк | `neurofunk96.aacp` | да |
| Рекорд Фьюче Хаус | фьюче хаус | `fut96.aacp` | да |
| Рекорд Синтвейв | синтвейв | `synth96.aacp` | да |
| Рекорд Лоу-фай | лоу фай | `lofi96.aacp` | да |
| Рекорд Вип Хаус | хаус | `vip96.aacp` | да |
| Рекорд Русский микс | русский микс | `rus96.aacp` | да |
| Рекорд Фонк | фонк | `phonk96.aacp` | да |
| Супердискотека 90-х | дискотека 90 | `sd9096.aacp` | да |
| Русское Радио | русское | `https://rusradio.hostingradio.ru/rusradio96.aacp` | да |
| DFM | дфм | `https://dfm.hostingradio.ru/dfm96.aacp` | да |
| Маяк | маяк | `https://icecast-vgtrk.cdnvideo.ru/mayakfm_mp3_192kbps` | да |
| Вести ФМ | вести, новости | `https://icecast-vgtrk.cdnvideo.ru/vestifm_mp3_192kbps` | да |
| SomaFM Groove Salad | грув салат | `https://ice2.somafm.com/groovesalad-128-mp3` | да |
| Radio Paradise | парадайз | `https://stream.radioparadise.com/aac-320` | да |

Не вошли (не открылись из облачного браузера): Европа Плюс (`ep256.hostingradio.ru:8052`, `ep128.streamr.ru`), Наше Радио (`nashe1.hostingradio.ru`). Остальные каналы Рекорда (их больше 100) — через поиск в каталоге или по ссылке `…/<канал>96.aacp`.

## Как идёт звук

- edge: Media → канал PCM 48 кГц моно → `music_loop` в `edge.rs` → кадры 0x04 (EOS 0x05), если прошивка сообщила `audio_mix`; иначе голосовая плоскость 0x02/0x03, и разговор останавливает музыку.
- serve: Media шлёт событие `media {url}` → хук вызывает `em_player.play(device_id, url)`; во время голосового хода плеер сам ждёт. Звуки для сна и AirPlay приходят плееру как WAV по `public_url` (только локальная сеть).

## AirPlay

1. iPhone → shairport-sync (AirPlay) → fifo `[airplay] pipe` (s16le 44.1 кГц стерео).
2. dotvoice держит fifo открытым: данные пошли — старт потока «AirPlay», тишина дольше `idle_s` — конец. Сведение в моно, 44.1 → 48 кГц.
3. «Стоп» глушит AirPlay до следующей паузы на телефоне, чтобы он не включился сам.
4. edge: `command = "/data/local/bin/shairport-sync"` — dotvoice запускает и перезапускает его; он умирает вместе с dotvoice. Порты: TCP 5000, UDP 6001–6011 (`DV_FW_TCP`, `DV_FW_UDP` в `dotvoice.env`), mDNS 5353 (emOS пропускает).
5. serve: `docker compose -f docker-compose.yml -f airplay/docker-compose.airplay.yml up -d`; в конфиге `pipe = "/pipe/airplay"`, `device`, `[media] public_url`.
6. Сборка под Echo: `tools/build-airplay-arm.sh` (zig, статически: popt, libconfig, mbedtls; без ALSA, Avahi, D-Bus; встроенный mDNS tinysvcmdns). Результат 0.78 МБ.

## Spotify (на колонке)

1. Приёмник Spotify Connect (официальный `Spotify Soloist` + `libpulse.so.0` FIFO-прослойка или `librespot`) пишет PCM s16le 44.1 кГц стерео в отдельный fifo `[spotify] pipe`.
2. dotvoice использует тот же код чтения fifo, что и AirPlay (`airplay::run_fifo`): данные пошли — старт потока «Spotify» на музыкальной плоскости 0x04, тишина дольше `idle_s` — конец. Слово пробуждения приглушает Spotify (`duck`) так же, как AirPlay и радио.
3. **Правило AirPlay и Spotify одновременно:** играет тот, кто начал позже. Запуск нового потока увеличивает `run_id` в `Media`, и предыдущий источник автоматически уступает до паузы.
4. Голосовое управление («включи Queen», «пауза», «продолжи», «дальше», «назад», «что играет») идёт через Spotify Web API (`dotvoice/src/spotify.rs`); подробнее — `docs/MUSIC.ru.md`.

## Apple Music

- Через AirPlay: на iPhone/Mac в Apple Music выбрать колонку «Echo» (edge) или «Echo Кухня» (serve). Подписка и вход — на телефоне владельца, колонке ничего не нужно.
- Голосом («включи Queen»): только через Music Assistant с провайдером Apple Music, `docs/MUSIC.ru.md`.

## Источники

- shairport-sync 4.3.7: https://github.com/mikebrady/shairport-sync (`audio_pipe.c`, `shairport.c`, `BUILD.md`).
- Pushover, экстренный приоритет и Critical Alerts: https://pushover.net/api#priority
- ntfy, критические оповещения iOS: https://github.com/binwiederhier/ntfy/issues/332
- Open-Meteo (погода в сценариях, без ключа): https://open-meteo.com/
- Радио Рекорд, список каналов и потоков: https://www.radiorecord.ru/api/stations/
- Каталог radio-browser.info, API: https://api.radio-browser.info/ (`/json/stations/search`, `/json/url/{uuid}` — отметка о включении, как просит каталог)
