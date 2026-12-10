# Железо: Яндекс Станция Лайт 1 и Echo Dot 2

[English version](HARDWARE.md)

Зачем: agent-bridge доказал, что звонок ChatGPT по WebRTC работает прямо на Станции Лайт. Здесь сравнение с Echo Dot 2 и перенос цифр на `dotvoice edge` (`ON-DEVICE.ru.md`). Данные на 2026-12-02.

## NOT DONE / NEEDS ATTENTION

1. На Echo Dot 2 ничего не измерено нами. Цифры Echo — из журнала EchoMuse (их устройства) и разборов. Нагрузка `dotvoice edge` со звонком ChatGPT — оценка, проверка в `ROADMAP.md` H6.
2. ОЗУ Станции Лайт 1: источники расходятся. Замер `MemTotal 243956 kB` (hackalice.me) против «512 МБ DDR3» в README сторонних проектов. Беру замер.
3. Нагрузку на CPU и задержку ответа agent-bridge и Alisa не публикуют. Есть только RSS клиента (~10 МиБ) и размер бинарника.
4. Есть ли на MT8163 криптографические расширения ARMv8 — неизвестно. Сборка на них не полагается.
5. Сборка `RUSTFLAGS_ARM='-C target-cpu=cortex-a53'` проверена только в qemu (`-cpu max`). По умолчанию отдаётся общая ARMv7-сборка.
6. Автозапуск сделан одной строкой в `start_server.sh` EchoMuse (`tools/edge-autostart.sh`), на Echo не проверен: `ROADMAP.md` H7. Бюджет ресурсов всех функций — `ON-DEVICE.ru.md`.

## Сравнение

| | Яндекс Станция Лайт 1 (`YNDX-00025`, `yandexmicro`) | Amazon Echo Dot 2 (`biscuit`) |
|---|---|---|
| SoC | Amlogic A113X (семейство AXG) [1][2][3] | MediaTek MT8163 [5][6] |
| CPU | 4× Cortex-A53, до 1.2 ГГц, governor `interactive` [3] | 4× Cortex-A53, 1.3 ГГц; обычно онлайн 1 ядро (hotplug MediaTek), EchoMuse держит минимум 2 [7] |
| Ядро Linux | 4.9.68 aarch64 [3][4] | 3.18; 64-бит на FireOS 5, 32-бит на FireOS 6 [8] |
| Userspace | 32-бит armhf, glibc 2.30, Buildroot 2020.02.1 [3][4] | 32-бит Android (bionic); emOS: свой init + busybox [8] |
| ОЗУ | ~244 МБ (`MemTotal 243956 kB`, замер) [3] | 512 МБ LPDDR3 [5][6] |
| Свободно ОЗУ при работе | не опубликовано | ~293 МБ, сервер EchoMuse RSS 37 МБ (замер EchoMuse) [7] |
| Флеш | NAND, UBI; `/data` ≈ 87 МБ [3] | 4 ГБ eMMC [5][6]; `/data` 1010 МБ, свободно 221–374 МБ на устройствах EchoMuse [7] |
| Wi-Fi/BT | Unisoc UWE5621 (SDIO) [3] | MediaTek MT6625 [5] |
| Звук | ALSA `AML-AUGESOUND`, усилитель NTP8910A, PDM-микрофоны [3] | ЦАП TLV320AIC32x4, 4× АЦП TLV320ADC3101 (8 каналов), аппаратная петля для AEC [5][7] |
| Где берётся микрофон для ассистента | VQE-канал Алисы с подавлением эха (`vqe_tap.so`) [9] | прошивка EchoMuse: массив микрофонов, AEC, поток в контроллер (edge) |
| Наш бинарник | — | `dotvoice-armv7`, статический musl, 12.7 МБ (с радио, AirPlay, часами); `shairport-sync` 0.78 МБ |
| Клиент agent-bridge / Alisa | `alisa-standalone` 0.3.11: 6.0 МБ, armhf, динамический glibc, `-Os` + `--gc-sections` + strip [10] | — |
| RSS клиента в разговоре | ~10 МиБ (автор PR Alisa, Лайт 1) [11] | `dotvoice edge` mock: 19.7–23.9 МБ в qemu (замер с накладными qemu); ChatGPT — оценка 25–40 МБ |

Вывод: процессор одного класса (те же 4× Cortex-A53, у Echo частота даже выше), а ОЗУ и флеша у Echo в 2 и 10+ раз больше. Если звонок ChatGPT по WebRTC идёт на Станции Лайт рядом с полным стеком Алисы (`maind` 21 МБ [4]) в 244 МБ ОЗУ, то на Echo он по ресурсам поместится с запасом. Узкое место Echo не железо, а программное: hotplug ядер, сборщик мусора сервера EchoMuse на Go рядом с нашим процессом и автозапуск.

## Исправления в наших docs

- Было: Echo Dot 2 = Cortex-A7. Стало: MT8163 = 4× Cortex-A53 (ARMv8). Источник ошибки: комментарий в EchoMuse `device/internal/wakeword/ort/ort.go` («Cortex-A7 @ ~1GHz»), его же журнал от 2026-07-30 это опровергает [7].
- Цель сборки остаётся `armv7-unknown-linux-musleabihf`. Причина: у Echo два ядра Linux (64-бит FireOS 5 и 32-бит FireOS 6), 32-битный бинарник работает на обоих. Так же собран сервер EchoMuse (`armv7a-linux-androideabi22`). Сборка `aarch64` пошла бы только на FireOS 5.
- Сборка сжата: LTO + один codegen-unit + strip (`dotvoice/Cargo.toml`, `[profile.release]`). 14.2 → 11.7 МБ. Код по-прежнему совместим с Cortex-A7. Вариант `RUSTFLAGS_ARM='-C target-cpu=cortex-a53'` (11.4 МБ) работает только на A53: в qemu `-cpu cortex-a7` падает `Illegal instruction`, поэтому не по умолчанию.
- Agent Bridge с 2026-11-07 (коммит `d5c7d6b`) под лицензией MIT. Но его клиент — патч к Alisa, у которой лицензии нет. Код по-прежнему не берём, берём только опыт.

## Опыт agent-bridge и Alisa на Станции Лайт

| Что | Как сделано | Источник |
|---|---|---|
| Где лежит | Всё своё в `/data/opt/...`; корневая ФС `ro` после настройки | [12] |
| Автозапуск | `/etc/init.d/S99zz-alisa-voice` от установщика Alisa. Он только запускает в фоне `boot.sh wait` и сразу выходит; тот ждёт до 120 с главный процесс Алисы (`quasar_launcher2`), ещё 5 с, затем `run.sh start`. Включение — файл-метка `native-autostart`; выключить = удалить метку | [13] |
| Свой wake word | Отдельный процесс `dot-wake` (sherpa-onnx, модель ~16 МБ), стартует из того же загрузочного хука по метке `dot-wake-autostart` | [9] |
| Память | Служба `dot-wake` ждёт `MemAvailable` перед стартом, выгружает распознаватель при нехватке и поднимает снова | [9] |
| Сборка | Zig под `arm-linux-gnueabihf`, `-Os`, `--gc-sections`, `-s`; статически libdatachannel, usrsctp, libsrtp, libjuice, curl, OpenSSL, Opus; NetEQ (джиттер-буфер WebRTC) включён по умолчанию | [10] |
| Обновления | Скрипт OTA прошивки заменён заглушкой, чтобы обновление не снесло root | [12] |
| Диагностика | Alisa пишет `milestones_ms`: открытие канала, первый кадр микрофона, первая отправка звука | [14] |
| Качество звука | В прямых тестах ALSA underrun и прерывания NetEQ = 0; через VPN одно прерывание ~274 мс | [15] |

Что из этого взято в `ROADMAP.md`: автозапуск через ожидающий скрипт и файл-метку (H3, H7), ожидание свободной памяти (H7), замер вех звонка и ресурсов (H6). Джиттер-буфер — уже задача G1.

## Перенос на Echo Dot 2: чего ждать от `dotvoice edge` со звонком ChatGPT

| Ресурс | Ожидание | Основание | Статус |
|---|---|---|---|
| ОЗУ | 25–40 МБ RSS `dotvoice` + 37 МБ сервер EchoMuse; свободно останется ~250 МБ | mock 19.7–23.9 МБ в qemu; Alisa ~10 МиБ на libdatachannel, webrtc-rs тяжелее | оценка |
| CPU | 10–25% одного ядра A53 на звонок (Opus, SRTP/DTLS, ресемплинг, tokio) поверх 18–20% тракта микрофона EchoMuse; при wake word на колонке ещё ~36% | тракт и wake — замеры EchoMuse [7][16]; звонок — по аналогии со Станцией | оценка |
| Ядра | EchoMuse держит 2 ядра онлайн; при нагрузке >80% hotplug включает 3-е и 4-е | [7] | замер EchoMuse |
| Флеш | 12.7 МБ dotvoice + 0.78 МБ shairport-sync + конфиг + `state_dir` < 1 МБ при свободных 221–374 МБ | [7] | замер размера |
| Сеть | Wi-Fi MT6625 2.4/5 ГГц; у EchoMuse замечены провалы скорости до 11 Мбит/с — для голоса хватает | [7] | замер EchoMuse |
| Задержка | Как на сервере плюс 0–100 мс на слабом CPU; ChatGPT отвечает со своей стороны | данных agent-bridge нет | оценка |

Риск, которого нет на Станции: на Echo рядом работает сервер EchoMuse на Go с паузами сборщика мусора и жёстким бюджетом тракта микрофона 160 мс [7]. Наш процесс на Rust без сборщика мусора, но конкурирует за то же ядро. Проверка — H6: `top` во время звонка, `underrun` в логе EchoMuse.

## Источники

1. BetterYAM PR #2, Yandex Station Lite: https://github.com/Yandex-Station-Universal-Repo/BetterYAM/pull/2
2. yandex-lite-toolkit: https://github.com/mizukika/yandex-lite-toolkit
3. Yandex Station Extended, «Станция Лайт (Micro)»: https://hackalice.me/devices/station-lite/
4. IoT_research_alisa: https://github.com/ilia-ershov/IoT_research_alisa
5. EDN Asia, разбор Echo Dot 2: https://www.ednasia.com/?p=8119
6. TechInsights, Echo Dot 2: https://www.techinsights.com/ja/node/28352
7. EchoMuse `JOURNAL.md` (коммит `bf38d85`): 2026-07-30 «the Dot has four cores», строки про `[mem]` rss 37MB / 293MB free, `/data 1010 648 346`, 221–374MB free; `device/cmd/server.go` (`num_base_perf_serv`); `SETUP.md` (MT8163 + TLV320AIC32x4)
8. EchoMuse `emos/README.md`: ядра FireOS 5 (64-бит) и FireOS 6 (32-бит), `init` и `init32`
9. agent-bridge `integrations/yandex-station/wake-word/README.md` (коммит `7f05622`): https://github.com/RakhimovY/agent-bridge
10. Alisa `engines/native/CMakeLists.txt` и `assets/native/bin/alisa-standalone` (коммит `d9e7c47`, 0.3.11): https://github.com/rison1337/Alisa-ChatGPT-voice-assistant
11. Alisa `docs/lite1.md`
12. agent-bridge `docs/01-station.md`, `docs/02-build-and-install.md`
13. Alisa `alisa_cli/autostart.py`, `station/init.sh`, `station/boot.sh`
14. Alisa `docs/native-network.md`
15. Alisa `docs/validation.md`
16. EchoMuse `device/internal/wakeword/ort/ort.go` (36.2% одного ядра для wake word на колонке)
