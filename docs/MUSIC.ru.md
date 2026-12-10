# Музыка: Apple Music и AirPlay на Echo Dot 2

[English version](MUSIC.md)

Сверено 2026-12-02 по коду и документации EchoMuse (`bf38d85`) и документации Music Assistant. На колонке не проверено.

## NOT DONE / NEEDS ATTENTION

1. Ничего не проверено на Echo, в Home Assistant и в Music Assistant владельца.
2. AirPlay сделан в dotvoice (`docs/MEDIA.ru.md`), на Echo и с iPhone не проверен (ROADMAP M3, M4). Старый мост ffmpeg → HA убран.
3. Провайдер Apple Music в Music Assistant неофициальный: нужна платная подписка, вход через страницу самого Music Assistant (`http://<MA>:8095`), токен живёт ~180 дней. Вход делает владелец.
4. Sendspin в EchoMuse помечен как Early Access (EchoMuse `docs/configuration.md`, раздел 07).
5. Готового приёмника AirPlay внутри Music Assistant мы не нашли. Сообщения о проблемах MA → shairport-sync по AirPlay 2 встречаются (форум MA), к нашему направлению (iPhone → shairport) не относятся, но проверить надо.
6. Как EchoMuse отдаёт HA-плееру поток `media_player.play_media` с внешним URL (ffmpeg), проверено только чтением кода и документации.

## Что уже есть в EchoMuse

| Что | Есть? | Как включить |
|---|---|---|
| Apple Music напрямую | Нет | — |
| AirPlay-приёмник на Echo | Нет (в коде нет AirPlay и shairport) | — |
| Плеер Music Assistant (Sendspin) | Да, Early Access | EchoMuse `sendspinEnabled` (его `docs/configuration.md`, раздел 07). Echo появляется плеером в Music Assistant. |
| `media_player` в Home Assistant с `play_media` | Да, звук через ffmpeg контроллера | Работает, когда Echo подключена к HA через ESPHome-интеграцию EchoMuse. |
| Bluetooth-колонка (телефон → Echo по BT) | Нет | Bluetooth-прокси EchoMuse только BLE и отключает штатное сопряжение. |

## Что добавлено в этот пакет

1. **Голосом через dotvoice** (`[music]` в `dotvoice.toml`): «включи музыку Queen», «поставь альбом …», «пауза», «дальше», «выключи музыку», «play …».
   - Локальная команда в `pipeline` без LLM и инструменты `play_music` / `music_control` для `pipeline`, `openai_realtime`, `gemini_live`.
   - dotvoice вызывает в Home Assistant `music_assistant.play_media` (`entity_id`, `media_id`, `media_type`) или `media_player.media_pause|media_play|media_stop|media_next_track`.
   - Плеер колонки: `players = { "<device_id>" = "media_player.…" }` или `default_player`.
   - Тест: `dotvoice/tests/stage4.rs`, `music_through_home_assistant`.
2. **Скрипт для дашборда HA**: `deploy/homeassistant/dotvoice.yaml`, `script.dotvoice_play_music`.
3. **AirPlay с iPhone**: `docs/MEDIA.ru.md`. На колонке — AirPlay 1 (shairport-sync под armv7 запускает dotvoice), через сервер — AirPlay 2 (`deploy/airplay/`). Звук идёт в dotvoice через fifo, без HA и ffmpeg.
4. **dotvoice не ломает музыку**: хук подменяет только голосовой ход и, как оригинал, вызывает `em_player.interrupt` в начале и `em_player.resume_interrupted` в конце. `tools/mode.sh` меняет только файл режима. Проверено только на поддельных модулях (`controller-hook/tests/test_hook_mock.py`).

## Как включить Apple Music голосом (по шагам)

1. В Home Assistant установить Music Assistant (интеграция и сервер).
2. В EchoMuse включить Sendspin (`sendspinEnabled`). Echo должна появиться плеером в Music Assistant и сущностью `media_player.…` в HA.
3. Владелец: в Music Assistant добавить провайдер Apple Music и войти на странице самого MA (`http://<MA>:8095`).
4. В HA: Разработчик → Действия → `music_assistant.play_media`, `entity_id` колонки, `media_id: Queen`. Музыка должна зазвучать на Echo.
5. В `dotvoice.toml`: `[home_assistant] enabled = true`, `[music] enabled = true`, `default_player = "<entity_id из шага 4>"`.
6. `dotvoice check-config` → строка «музыка: включено». Сказать колонке «включи музыку Queen».

## Spotify голосом

Если на колонке есть приёмник Spotify Connect (`docs/MEDIA.ru.md`), команды «включи Queen», «пауза», «продолжи», «дальше», «назад», «что играет» идут через Spotify Web API (`dotvoice/src/spotify.rs`); то же через `POST /api/media`.

1. В кабинете разработчика Spotify создать приложение с redirect URI `http://127.0.0.1:8888/callback` (имя `localhost` Spotify не принимает).
2. `python3 tools/spotify-login.py`: вход в браузере, `SPOTIFY_CLIENT_ID`, `SPOTIFY_CLIENT_SECRET`, `SPOTIFY_REFRESH_TOKEN` пишутся в `dotvoice.env` (права 600, значения не печатаются). `--check` проверяет refresh token.
3. В `dotvoice.toml`: `[spotify] enabled = true`, `name` — имя колонки в Spotify Connect.

Приёмника нет в релизе. `tools/build-librespot-arm.sh` собирает `librespot`, но Spotify не выдаёт ключи звука новым аккаунтам ни в одной версии librespot (issue #1649); официальный Spotify Soloist работает, но его надо добыть отдельно. Без приёмника: Spotify на телефоне и AirPlay на колонку.

## AirPlay

Выбран вариант «shairport-sync → fifo → dotvoice»: задержка = буфер AirPlay + `idle_s` на паузе, без HA. Подробно — `docs/MEDIA.ru.md`.

## Источники

- EchoMuse: https://github.com/wilbowes/EchoMuse (`bf38d85`), `docs/configuration.md` разделы 07 (Sendspin) и Bluetooth.
- Music Assistant, Apple Music: https://www.music-assistant.io/music-providers/apple-music/
- Home Assistant, Music Assistant `play_media`: https://www.home-assistant.io/integrations/music_assistant/
- shairport-sync: https://github.com/mikebrady/shairport-sync
