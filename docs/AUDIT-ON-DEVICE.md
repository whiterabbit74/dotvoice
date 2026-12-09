# Read-Only аудит кода, работающего на колонке Echo Dot 2 (`dotvoice edge`)

**Дата аудита:** 2026-12-07  
**Ревизия репозитория:** `86e8b48` (`HEAD -> main`)  
**Целевая платформа:** Amazon Echo Dot 2 (`RS03QR` / `biscuit`), MediaTek MT8163 (4× Cortex-A53 1.3 ГГц, 1–2 ядра онлайн по hotplug), 512 МБ LPDDR3, 4 ГБ eMMC (`/data` ~1 ГБ, `/tmp` в tmpfs/RAM), emOS v0.11, 32-bit ARMv7 musl (`dotvoice-armv7`) + glibc armhf (`soloist` + `libpulse.so.0` shim) + `shairport-sync`.  
**Режим:** строго read-only (исходный код не изменялся). Проверены все 8 подсистем, работающих на колонке (~27 200 строк кода).  
*(Примечание: `server.rs` и `events.rs` используются только в режиме `dotvoice serve` на внешнем сервере; на самой колонке работает `dotvoice edge`.)*

---

## Оглавление

*(Итоговая сводка и приоритизированная матрица рисков добавлены в конце аудита после проверки всех 8 подсистем.)*

1. [Подсистема 1: OS, автозапуск, файрвол, C-шим PulseAudio, main, clock, state](#подсистема-1-os-автозапуск-файрвол-c-шим-pulseaudio-main-clock-state)
2. [Подсистема 2: Edge-протокол EchoMuse, аудио-путь, эхоподавление, pacer, DSP](#подсистема-2-edge-протокол-echomuse-аудио-путь-эхоподавление-pacer-dsp)
3. [Подсистема 3: Конвейер распознавания (VAD), STT/LLM/TTS провайдеры, язык](#подсистема-3-конвейер-распознавания-vad-sttllmtts-провайдеры-язык)
4. [Подсистема 4: Realtime голосовые движки (Gemini Live, OpenAI Realtime, ChatGPT WebRTC)](#подсистема-4-realtime-голосовые-движки-gemini-live-openai-realtime-chatgpt-webrtc)
5. [Подсистема 5: Runtime, конфиг, связки, каталог, бюджет, журнал, настройки](#подсистема-5-runtime-конфиг-связки-каталог-бюджет-журнал-настройки)
6. [Подсистема 6: Медиа, AirPlay, Spotify, Радио](#подсистема-6-медиа-airplay-spotify-радио)
7. [Подсистема 7: Интенты, инструменты, таймеры, память и внешние сервисы](#подсистема-7-интенты-инструменты-таймеры-память-и-внешние-сервисы)
8. [Подсистема 8: Веб-сервер управления (:7701) и фронтенд (`web/*`)](#подсистема-8-веб-сервер-управления-7701-и-фронтенд-web)
9. [Итоговая сводка и матрица приоритетов](#итоговая-сводка-и-матрица-приоритетов)

---

## Подсистема 1: OS, автозапуск, файрвол, C-шим PulseAudio, `main`, `clock`, `state`

**Проверенные файлы:** `tools/edge-autostart.sh` (294), `tools/edge-mode.sh` (58), `tools/pulse-fifo-shim/libpulse.c` (675), `dotvoice/src/main.rs` (282), `dotvoice/src/clock.rs` (178), `dotvoice/src/state.rs` (53).

### Псевдокод критических циклов

#### 1.1. Горячий путь записи аудио в `libpulse.c` (`pa_stream_write` -> `write_fifo_best_effort`)
```text
pa_stream_write(stream, data, nbytes):
  frames = nbytes / (sample_size * channels)
  for each frame:
    convert sample to double -> multiply by cubic gain -> lrint() -> clamp_s16()
    append L, R to stack buffer out[4096] (8192 bytes > PIPE_BUF=4096!)
    when out full:
      write_fifo_best_effort(stream, out, 8192):
        tries = 0
        while left > 0 and tries < 20:
          w = write(fifo_fd, p, left)          // НЕ атомарно для >4096 байт!
          if w > 0: p += w; left -= w          // w может быть НЕ кратно 4 байтам!
          elif EAGAIN: usleep(2000); tries++
          elif other (EPIPE): close(fifo_fd); break   // SIGPIPE не заигнорирован!
        // ПРОБЛЕМА: если tries == 20 при left % 4 != 0, остаток фрейма дропается,
        // а следующий вызов пишет со смещением 1..3 байта -> шум вместо звука!
```

#### 1.2. Цикл сторожа `edge-autostart.sh` (`run()`)
```text
run():
  acquire /tmp/dotvoice.lock (mkdir)
  fw_open(); ssh_up()
  wait for /data/local/bin/server (up to 180s)
  while MARK exists:
    wait MemAvailable >= 60MB (up to 60s)
    reapply(); fw_open(); ssh_up(); trim_log()
    spawn subshell: `. "$ENVF"` -> `exec dotvoice edge --config "$CFG"` >> /tmp/dotvoice.log
    while kill -0 $child:
      sleep 30s                                // падение dotvoice обнаруживается с задержкой до 30 с!
      reapply(); fw_open(); ssh_up(); trim_log()
    wait $child -> backoff 2..60s -> repeat
```

### Найденные проблемы и рекомендации

| ID | Уровень | Место | Категория | Проблема | Как улучшить |
|---|---|---|---|---|---|
| **S1-01** | **High** | `tools/pulse-fifo-shim/libpulse.c:542-564, 596-612` | Баг / Звук | **Сбой выравнивания PCM-фреймов при partial write в FIFO.** Буфер `out[4096]` = 8192 байта (> `PIPE_BUF` 4096). При перегрузке pipe `write()` может принять число байт, не кратное 4 (размеру стерео-фрейма S16LE), а после 20× `EAGAIN` остаток молча отбрасывается. Следующие фреймы пишутся со сдвигом байтов — звук превращается в громкий белый шум или перепутанные каналы до закрытия FIFO. | Писать кусками `<= 4096` байт (кратно 4, гарантированно атомарно для POSIX pipe) или хранить 0..3 «хвостовых» байта/добивать текущий 4-байтовый фрейм до конца. |
| **S1-02** | **High** | `tools/pulse-fifo-shim/libpulse.c:549` | Баг / Стабильность | **Не заглушён `SIGPIPE`.** При закрытии читателя (`dotvoice` остановился/перезапустился) `write()` на FIFO с `EPIPE` посылает процессу Soloist сигнал `SIGPIPE`. Если бинарник Soloist не выставил `SIG_IGN`, он падает вместо мягкого переподключения. | Вызвать `signal(SIGPIPE, SIG_IGN)` в конструкторе `__attribute__((constructor))` библиотеки `libpulse.c` или при открытии FIFO. |
| **S1-03** | **High** | `tools/pulse-fifo-shim/libpulse.c:85-92` | Баг / Часы | **`pthread_cond_timedwait` использует `CLOCK_REALTIME`.** На Echo Dot 2 `dotvoice::clock::sync()` переводит системные часы с 2010 на 2026 год (и может корректировать назад). Ожидание на `CLOCK_REALTIME` подвержено зависаниям/скачкам при переводе часов. | Инициализировать `m->cv` через `pthread_condattr_setclock(&attr, CLOCK_MONOTONIC)` и брать время через `clock_gettime(CLOCK_MONOTONIC, &ts)`. |
| **S1-04** | **High** | `dotvoice/src/main.rs:226-229` | Надёжность / Отказ | **Crash-loop при нерабочем движке в `dotvoice.toml`, даже если в `bundles.json` рабочая связка.** `start()` вызывает `Engine::from_config(&c)?` ДО загрузки `bundles.json` и ДО старта веб-интерфейса `:7701`. Если, например, протух `codex-auth.json` для `chatgpt` из `toml`, `dotvoice` падает на старте и не даёт зайти на страницу починить связку. | Загружать `Runtime::new(c)` и проверять активную связку из `bundles` (или вообще не валить процесс на старте, а отражать ошибку в статусе и позволять веб-странице работать). |
| **S1-05** | **High** | `tools/edge-autostart.sh:213` | Безопасность / Надёжность | **`. "$ENVF"` исполняет `dotvoice.env` как shell-скрипт при `set -u`.** Любой ключ со знаками `$`, `` ` ``, `;` или неэкранированным символом либо выполнит произвольную команду, либо уронит запуск с `unbound variable`. | Парсить `KEY=VALUE` безопасно построчно (`while IFS='=' read -r k v`) без `eval`/`.` либо грузить `.env` внутри самого `dotvoice` на Rust. |
| **S1-06** | **Medium** | `tools/pulse-fifo-shim/libpulse.c:116-123, 223, 392, 665` | Гонка / UB | **Неатомарные счётчики ссылок (`ref`) и UB со сдвигом знаковых чисел.** `ref++`/`--ref` без `_Atomic`, `pa_stream_get_timing_info`/`writable_size` мутируют `pa_stream` без мьютекса; `v << 8` для отрицательного `int32_t` (строка 524) — Undefined Behavior в C. | Использовать `__atomic_fetch_add/sub` (`<stdatomic.h>`), кастовать к `uint32_t` перед сдвигом влево, брать `ml->mu` в timing/writable или документировать контракт mainloop. |
| **S1-07** | **Medium** | `tools/pulse-fifo-shim/libpulse.c:500-540, 599-637` | CPU / ARMv7 | **Тяжёлая `double` арифметика + `lrint()` на каждый сэмпл (88 200 раз/сек) + `getenv()` в `SHIM_LOG`.** На MT8163 при громкости `< 100%` или ресемплинге идёт 88K вызовов `double`+`lrint` в секунду. | Перевести усиление на целочисленный Q15 (`(int32_t)v * gain_q15 >> 15`), кэшировать `PULSE_SHIM_DEBUG` один раз при старте. |
| **S1-08** | **Medium** | `tools/edge-autostart.sh:132-144` | Безопасность | **Открытие портов `iptables` для всех источников (`0.0.0.0/0`).** Для `:7701` есть программный `lan_only`, но SSH (`:22`), AirPlay (`:5000`, UDP `6001:6011`) и ZeroConf Spotify открываются без фильтра частных подсетей (`-s 10.0.0.0/8,172.16.0.0/12,192.168.0.0/16`). | Привязывать правила `INPUT` к частным сетям RFC1918 (и link-local для mDNS/AirPlay), а для `mkfifo` в `libpulse.c:335` использовать `0600` вместо `0622`. |
| **S1-09** | **Medium** | `tools/edge-autostart.sh:218-225` | Надёжность / Память | **Задержка перезапуска до 30 с + риск переполнения `/tmp` (RAM) логами.** `nap 30` не прерывается при падении дочернего `dotvoice` (до 30 с простоя колонки); за эти же 30 с лавина ошибок может забить tmpfs `/tmp/dotvoice.log` до вызова `trim_log`. | Вместо цикла `kill -0` + `sleep 30` ждать `wait "$child"` в основном потоке, а `fw_open`/`trim_log` вынести в отдельный лёгкий фоновый цикл или делать `kill -0` каждые 2–3 с (и ограничить размер лога). |
| **S1-10** | **Medium** | `dotvoice/src/state.rs:41-52` | Надёжность / eMMC | **Нет `fsync()` при сохранении JSON и общее имя `.{name}.tmp`.** При выдёргивании розетки Echo Dot 2 (ext4 delayed allocation) `write` + `rename` без `sync_all()` файла и родительской директории оставляет нулевой файл -> сброс будильников, памяти, связок и бюджета. Конкурентная запись одного имени с разных задач бьётся за `.{name}.tmp`. | Писать во временный файл с уникальным суффиксом (`.{name}.{seq}.tmp`), вызывать `file.sync_all()`, затем `rename`, и синхронизировать директорию; при этом не вызывать `save()` слишком часто (чтобы беречь eMMC). |
| **S1-11** | **Medium** | `dotvoice/src/clock.rs:70-84, 114, 124` | Безопасность / Баг | **1) `drift_s` в логе всегда 0** (строка 124: `now_ms()` читается ПОСЛЕ `step(ms)`). **2) `parse_sntp` не проверяет `LI == 3`** (несинхронизированные часы сервера). **3) HTTP fallback по незашифрованному HTTP** уязвим к подмене даты в сети. **4) Двойной `sync()` при старте** (`main.rs:110` + первая итерация `keep_synced`). | Сохранять `before = now_ms()` до `step()`; отклонять NTP с `(b[0] >> 6) == 3`; в `keep_synced` начинать со `sleep` если первичный `sync` успешен; для HTTP fallback сверять как минимум 2 источника или ограничить верхний порог разумной датой. |
| **S1-12** | **Low** | `tools/edge-mode.sh:22-25` | Баг | **Нет валидации формата `HOME_CONTROLLER` (`host:port`).** Без двоеточия или с кавычками `home_entry()` запишет невалидный JSON в `controller.json`. | Проверять формат `host:port` (цифровой порт) перед записью. |
| **S1-13** | **Low** | `dotvoice/src/main.rs:231-258` | Надёжность | **Одноразовый запуск фоновых сервисов (`airplay`, `spotify`, `control`).** При единичной ошибке `control::serve` (например, временный `EADDRINUSE`) или `airplay::run` задача умирает навсегда до перезапуска `dotvoice`. | Добавить перезапуск с экспоненциальным backoff (или возвращать ошибку в `main`, чтобы сторож перезапустил процесс). |

---

## Подсистема 2: Edge-протокол EchoMuse, аудио-путь, эхоподавление, `pacer`, `dsp`

**Проверенные файлы:** `dotvoice/src/edge.rs` (1091), `dotvoice/src/echo.rs` (271), `dotvoice/src/pacer.rs` (139), `dotvoice/src/dsp.rs` (209), `dotvoice/src/proto.rs` (123), `dotvoice/src/notice.rs` (80).

### Псевдокод критических узлов

#### 2.1. Переполнение `usize` на 32-битном ARMv7 в `dsp::resample()`
```text
// На Mac (64-bit) usize = u64 -> баг невидим в cargo test!
// На Echo Dot 2 (ARMv7 32-bit) usize = u32 (max 4_294_967_295):
resample(pcm48, from=48000, to=24000):
  // Достаточно ответа длиной 3.8 секунды: pcm48.len() = 182_400
  want = (182_400_u32 * 24_000_u32) / 48_000_u32
       = 4_377_600_000 mod 2^32 / 48_000
       = 82_632_704 / 48_000 = 1_721 сэмплов (~0.07 с вместо 3.8 с!)
  out.resize(1_721, tail)  // МОЛЧА ОБРЕЗАЕТ 98% ОТВЕТА в check/preview!
```

#### 2.2. Гонка смены музыкального потока (`edge.rs:585-653`)
```text
on_event(Media { play: true, run_id: 2 }):
  d.music_run = 2
  send_control(music_flush)
  spawn music_loop(run_id=2)  ---> начинает слать кадры [0x04 ...] нового трека

old music_loop(run_id=1) (проснулась на следующем tick через 21 мс):
  видит d.music_run != 1 -> break
  send_data([0x05 MUSIC_EOS]) ---> ВТЫКАЕТ EOS ПОСРЕДИ НОВОГО ПОТОКА run_id=2!
```

#### 2.3. Гонка второго будильника (`edge.rs:664-706`)
```text
ring_loop #1: d.ring = Some(tx1)
ring_loop #2: old = d.ring.replace(tx2); old.send(true)
ring_loop #1: просыпается от rx1.changed() -> выходит из loop ->
              d.ring = None   // ЗАТИРАЕТ tx2 нового будильника!
              // Новый будильник #2 больше НЕ гасится ни кнопкой, ни wake-словом!
```

### Найденные проблемы и рекомендации

| ID | Уровень | Место | Категория | Проблема | Как улучшить |
|---|---|---|---|---|---|
| **S2-01** | **Critical** | `dotvoice/src/dsp.rs:88` | Баг ARMv7 / 32-bit | **Целочисленное переполнение `usize` в `dsp::resample()`.** `input.len() * to as usize / from as usize` на 32-битном ARMv7 (`usize = u32`) переполняется уже при **3.73 с** аудио на 48 кГц (`179_000 × 24_000 > u32::MAX`). В release-сборке тихо обрезает звук в `check_pipeline`, `check_voice`, `preview_tts_synth` и везде, где вызывается `resample()`. На 64-битном Mac в тестах не проявляется. | Считать через `u64`: `((input.len() as u64 * to as u64) / from as u64) as usize`. Также проверить `tone()` (`dsp.rs:28`) и `notice.rs:43` на `u64`. |
| **S2-02** | **High** | `dotvoice/src/edge.rs:841` | Баг / Зависание микрофона | **Потеря `Command::Speaker { playing: false }` из-за `try_send`.** Канал `cmd_tx` имеет ёмкость 8; если `try_send` вернёт `Full`, флаг `speaker_busy` в `edge.rs` уже станет `false`, а `pipeline` никогда не узнает, что динамик замолчал — микрофон останется «глухим» до конца звонка. | Передавать состояние динамика через `watch::channel<bool>` (последнее состояние всегда доставлено без переполнений) или использовать `send().await` / повтор на следующем тике. |
| **S2-03** | **High** | `dotvoice/src/edge.rs:585-653` | Гонка / Звук | **Старая `music_loop` шлёт `MUSIC_EOS` (0x05) поверх нового потока музыки.** При переключении станции/трека (радио → Spotify / AirPlay) старый цикл выходит и безусловно отправляет `0x05` уже после запуска нового цикла, обрывая новый поток в EchoMuse. | Слать `eos` только если цикл завершился сам (`d.music_run == run_id`), либо ждать выхода старой задачи через `JoinHandle`/`Notify` до старта новой. |
| **S2-04** | **High** | `dotvoice/src/edge.rs:664-708` | Баг / Будильник | **1) Старый `ring_loop` безусловно делает `d.ring = None`**, затирая handle нового будильника (его невозможно выключить). **2) `volume_set(alarm_vol)`** заставляет Echo прислать `volume_state(alarm_vol)`, который перезаписывает `d.volume` и `volume.json` на диске громкостью будильника. **3) После 600 с ожидания** `ring_loop` начинает слать `0x02` поверх идущего звонка. | Стирать `d.ring` только если `same_channel`; не сохранять `volume.json` во время активного `ring`; не запускать `ring` поверх активного `call`. |
| **S2-05** | **High** | `dotvoice/src/edge.rs:448-454` | Блокировка / Latency | **`on_wake()` блокирует весь цикл чтения `/control` до 4 секунд.** `for _ in 0..40 { sleep(100ms) }` выполняется через `.await` прямо внутри `control()`, замораживая обработку кнопки, `volume_state`, `listen_end` и `pong` от EchoMuse. | Вынести `on_wake` / `on_button` ожидание в отдельную задачу или ждать уведомление через `Notify` вместо polling-цикла в обработчике сокета. |
| **S2-06** | **Medium** | `dotvoice/src/dsp.rs:147` | Безопасность / DoS | **Потенциальный бесконечный цикл на 32-битном ARMv7 в `wav_header()`.** При повреждённом/поддельном WAV-чанке с `len = 0xFFFF_FFF8` вычисление `i += 8 + len + (len & 1)` переполняется в `0` -> 100% CPU навсегда. | Использовать `checked_add` и выходить с `None` при переполнении или выходе за `bytes.len()`. |
| **S2-07** | **Medium** | `dotvoice/src/edge.rs:807, 1062` | Качество / Распознавание | **1) На `ServerMsg::Interrupt` не отправляется `speaker_flush` на Echo** — в буфере Echo доигрывает остаток `lead_periods` (~170 мс). **2) `last_voice` в `edge.rs:1062` обновляется даже во время речи колонки (`speaker_busy`)**, что сдвигает таймер `follow_up`, если эхо пробило порог `0.006`. | На `Interrupt` слать `speaker_flush` (или сбрасывать буфер по протоколу EchoMuse); не обновлять `last_voice` из эха, когда `speaker_busy == true`. |
| **S2-08** | **Medium** | `dotvoice/src/edge.rs:905-910, 948` | Latency / Приоритет | **Общая очередь `data_tx` (256) для голоса `0x02` и музыки `0x04`.** При активной музыке (`MUSIC_LEAD=30`) пачка кадров `0x04` задерживает доставку голосовых кадров `0x02` и может блокировать `send_data().await` внутри `tick`. | Разделить на два канала в `writer` `/data` с `biased;` приоритетом голоса `0x02/0x03` над музыкой `0x04/0x05`. |
| **S2-09** | **Medium** | `dotvoice/src/pacer.rs:101-105` | Точность / Дрейф | **Дрейф темпа `PERIOD = 42_667` мкс (вместо точных `42_666.667` мкс).** Даёт ~28 мс дрейфа в час (~16 периодов за сутки непрерывного радио/Spotify -> постепенный underrun/overrun буфера Echo). | Считать `played = now.duration_since(start).as_secs_f64() * (48_000.0 / PERIOD_SAMPLES as f64)` без округлённого `PERIOD`. |
| **S2-10** | **Medium** | `dotvoice/src/pacer.rs:58-97` | CPU / Аллокации | **~47 аллокаций/сек по 4 КБ (`Vec<i16>` + `Vec<u8>`) в горячем цикле** (включая `vec![0; 2048]` при тишине). | Писать `0x02`/`0x04` прямо из `VecDeque` в переиспользуемый буфер `Vec<u8>` (4097 байт) и иметь статический кадр тишины. |
| **S2-11** | **Medium** | `dotvoice/src/dsp.rs:39-96` | Качество звука / STT | **Линейный ресемплинг без anti-aliasing фильтра.** При понижении `48→16` и `24→16 кГц` возникает aliasing (высокие частоты заворачиваются в речь); при `24→48 кГц` — высокочастотный звон. | Для 2× (`24→48`) добавить простой 4-tap cubic/halfband фильтр; для `48→16` усреднять/фильтровать 3 сэмпла перед децимацией. |
| **S2-12** | **Medium** | `dotvoice/src/echo.rs:130-140` | Распознавание | **`is_echo_text` с обрезкой до 4 букв ложно отбрасывает короткие ответы человека.** Если колонка упомянула частые слова («что», «включить», «давай»), ответ пользователя из 2–3 этих слов («Что включить?») набирает ≥80% совпадений и отбрасывается как эхо. Также в `translit()` не хватает диграфов (`sh`, `zh`, `ts`, `ph`, `th`, `oo`, `ee`). | Исключить стоп-слова/предлоги короче 3–4 букв из совпадения (или требовать минимум 2 знаменательных слова длиной ≥4 символов) и дополнить таблицу `translit`. |
| **S2-13** | **Medium** | `dotvoice/src/edge.rs:321` | eMMC / Blocking IO | **Синхронный `save_volume` (`std::fs::write` + `rename`) в цикле `control()`** на каждый шаг `volume_state` изнашивает eMMC и блокирует async-поток. | Дебаунсить запись `volume.json` (например, через 2–5 с после последнего изменения) и писать через `spawn_blocking`. |
| **S2-14** | **Low** | `dotvoice/src/notice.rs:62-66` | Ресурсы / Баг | **`notice::say` создаёт новый `reqwest::Client` с `.expect("http")` на каждый вызов** и берёт `[pipeline.tts]` из TOML вместо активной связки из `bundles.json`. | Переиспользовать общий `reqwest::Client` в `Runtime` и брать TTS из текущей связки. |

---

## Подсистема 3: Конвейер распознавания (VAD), STT/LLM/TTS провайдеры, язык

**Проверенные файлы:** `dotvoice/src/engine/mod.rs` (397), `dotvoice/src/engine/pipeline.rs` (967), `dotvoice/src/engine/providers.rs` (960), `dotvoice/src/lang.rs` (63), `dotvoice/src/engine/mock.rs` (123).

### Псевдокод критических багов

#### 3.1. Обход защиты от эха в `Candidate` (`pipeline.rs:341-356` + `219-225`)
```text
// Во время ответа колонки (echo_rms = 0.015):
t = 2.0s: эхо пробивает порог -> создаётся Candidate c, margins = [3.1, 3.3] (< STRONG_MARGIN 6.0)
t = 2.5s: ответ колонки закончился -> edge шлёт Command::Speaker { playing: false, echo_rms: 0.0 }
          => локальная переменная echo_rms становится 0.0!
t = 3.2s: прошло 700 мс тишины -> проверка конца фразы кандидата (строка 353):
          c.strong = (echo_rms < 0.0005) || (median >= 6.0)
                   = (0.0 < 0.0005)      || false
                   = TRUE !!   <-- ОШИБКА: проверяется ТЕКУЩИЙ echo_rms спустя 700 мс тишины!
t = 3.8s: STT вернул текст эха -> строка 220: (!c.strong && is_echo_text(...)) == FALSE!
          => Колонка отвечает на своё же эхо!
```

#### 3.2. Порча кириллицы на границах HTTP-чанков в SSE (`providers.rs:436, 544`)
```text
TCP chunk #1 ends with byte 0xD0   (первая половина русской буквы 'П' = [0xD0, 0x9F])
TCP chunk #2 starts with byte 0x9F
providers.rs:
  buf.push_str(&String::from_utf8_lossy(chunk1))  -> "...\u{FFFD}"
  buf.push_str(&String::from_utf8_lossy(chunk2))  -> "\u{FFFD}ривет"
  // Итог в тексте и TTS: "ривет" вместо "Привет"!
```

### Найденные проблемы и рекомендации

| ID | Уровень | Место | Категория | Проблема | Как улучшить |
|---|---|---|---|---|---|
| **S3-01** | **High** | `dotvoice/src/engine/pipeline.rs:353` | Баг / Эхо | **`c.strong` проверяет текущий `echo_rms` после 700 мс тишины.** Когда эхо записалось в конце ответа колонки, за 700 мс паузы `echo_rms` уже обнулился -> `echo_rms < 0.0005` даёт `true` -> текстовый фильтр `is_echo_text` отключается и колонка отвечает сама себе. | Хранить `peak_echo_rms: f32` внутри `Candidate` (обновлять во время записи кандидата) и сравнивать его, а не текущий `echo_rms`. |
| **S3-02** | **High** | `dotvoice/src/engine/providers.rs:436, 544` | Баг / Русский язык | **Повреждение многобайтового UTF-8 (кириллицы) в `chat_stream` и `messages_stream`.** `String::from_utf8_lossy(&chunk)` на каждом сыром HTTP-чанке превращает разорванную границей пакета русскую букву в ``. | Копить входящие байты в `Vec<u8>`, извлекать строки по `0x0A` (`\n`), и декодировать UTF-8 построчно. |
| **S3-03** | **High** | `dotvoice/src/engine/providers.rs:204` | Безопасность / SSRF | **Path traversal в URL ElevenLabs TTS через `c.voice`.** Значение `c.voice` из веб-UI подставляется прямо в `{base}/v1/text-to-speech/{voice}/stream` без проверки символов и без URL-encoding, при этом прикрепляется `xi-api-key`. | Валидировать `voice` для ElevenLabs (только `[A-Za-z0-9_-]`) в `Bundle::apply` / `providers::speak` и URL-кодировать сегмент пути. |
| **S3-04** | **High** | `dotvoice/src/engine/pipeline.rs:356` + `edge.rs:815` | Баг / Обрыв звонка | **Состояние `state("checking")` не удерживает звонок открытым в `edge.rs`.** В `edge.rs:815` `thinking = state == "thinking"`. Пока STT проверяет кандидата, `edge` не считает ход активным и может закрыть звонок по `follow_up_end`. Плюс `Command::Interrupt` (`pipeline.rs:197`) не отменяет `cand`/`checking`/`pending` и не сбрасывает `ducked`. | В `edge.rs` считать `thinking = matches!(state.as_str(), "thinking" \| "checking")`; в `pipeline.rs` хранить `AbortOnDrop` для задачи проверки кандидата и сбрасывать `cand`/`pending`/`ducked` на `Interrupt`. |
| **S3-05** | **High** | `dotvoice/src/engine/pipeline.rs:370-390, 580-605` | **Улучшение распознавания** | **Сырой очень тихий сигнал (-32..-43 dBFS) + гул <100 Гц уходят в STT, а пауза `silence_ms=700` режет длинные фразы.** На Echo Dot 2 реальный RMS речи `0.007..0.025`; в STT уходит сырой сигнал БЕЗ high-pass фильтра (HPF считается только для VAD!) и БЕЗ нормализации усиления, плюс в конце отправляется 700 мс тишины (лишняя цена и задержка STT). | 1) Перед `wav_encode` прогнать `utt` через тот же HPF (~80 Гц) + мягкую нормализацию (AGC к целевому RMS ~`0.08`, макс. +18 дБ с soft-limiter) — сильно улучшит распознавание дальней и тихой речи! 2) Обрезать хвостовую тишину до ~200 мс. 3) Адаптивный `silence_ms`: чуть длиннее (~900–1100 мс) после короткой заминки в начале фразы. |
| **S3-06** | **High** | `dotvoice/src/engine/pipeline.rs:109-112` | Latency / RAM | **Новый `reqwest::Client` создаётся на каждый звонок.** Это вынуждает делать холодный TLS handshake + DNS + новый connection pool на первый ход каждого звонка (+300–600 мс задержки на MT8163 и лишний расход RAM). | Держать единый переиспользуемый `reqwest::Client` в `Runtime` (HTTP/2 keep-alive к ElevenLabs / OpenRouter / OpenAI / Anthropic). |
| **S3-07** | **Medium** | `dotvoice/src/engine/pipeline.rs:315, 374, 442` | Распознавание / CPU | **1) `preroll` не очищается после речи колонки** -> первые 300 мс новой фразы могут содержать хвост эха колонки. **2) `trim_front` через `Vec::drain(..cut)`** сдвигает 9.6 КБ 50 раз/сек в покое, а строка 301 аллоцирует `Vec<f32>` 50 раз/сек. | Очищать `preroll` при переходе `speaker_busy: true -> false`; заменить `preroll` на `VecDeque<i16>`, убрать `Vec<f32>`-аллокацию в горячем цикле. |
| **S3-08** | **Medium** | `dotvoice/src/engine/pipeline.rs:279-283` | Баг / Anthropic | **Обрезка `history.drain(..cut)` может оставить `role: "assistant"` первым сообщением**, что вызывает HTTP 400 у Anthropic Messages API. | После `drain` дополнительно удалять ведущие элементы, пока `history[0]["role"] != "user"`. |
| **S3-09** | **Medium** | `dotvoice/src/engine/providers.rs:486, 565` | Память / DoS | **Неограниченный рост `calls`/`blocks` по `index` из SSE JSON.** При `index = 1_000_000_000` (баг/подделка прокси) процесс мгновенно ловит OOM на 512 МБ. | Ограничить `index < 64` (игнорировать/возвращать ошибку при большем). |
| **S3-10** | **Medium** | `dotvoice/src/engine/providers.rs:579-597, 675` | CPU / Аллокации | **O(N²) клонирование `String` на каждый токен в `messages_stream`** (`cur + t`) и переаллокация `Vec<(usize, char)>` в `SentenceSplitter::push` на каждый токен. | В `messages_stream` мутировать `Value::String(s) => s.push_str(t)` на месте; в `SentenceSplitter` сканировать `self.buf.char_indices()` без аллокации `Vec`. |
| **S3-11** | **Medium** | `dotvoice/src/engine/providers.rs:285-288` | Баг / Звук | **Стерео-выравнивание в `speak()` ломается при нечётном числе сэмплов в чанке** (`carry` хранит максимум 1 байт, а не `2 * channels - 1`). | Хранить `carry: Vec<u8>` и отдавать в `downmix` строго кратное `2 * channels as usize` число байт. |
| **S3-12** | **Medium** | `dotvoice/src/engine/pipeline.rs:638` | Баг / Бюджет | **`budget.is_paid(EngineKind::Pipeline, &rt.cfg)` смотрит на TOML, а не на активную связку** (может ошибочно пропустить платный движок из `bundles.json` или заблокировать локальный). | Передавать `cfg.section` (текущую применённую конфигурацию конвейера), а не базовый `rt.cfg`. |
| **S3-13** | **Medium** | `dotvoice/src/engine/pipeline.rs:207-209` | Баг / Эхо | **`spoken` не очищается, если `turn` закончился после `playing == false`** -> старые реплики копятся в `spoken` на протяжении звонка и могут ложно срабатывать в `is_echo_text`. | Хранить в `spoken` только реплики текущего/последнего ответа (например, с timestamp или ограничить кольцом из последних 3–5 фраз). |
| **S3-14** | **Low** | `dotvoice/src/lang.rs:5-28` | Распознавание / Язык | **«Включи Pink Floyd Dark Side of the Moon» определяется как `en`** (1 русское слово vs 5 латинских -> ответ на английском). | Учитывать наличие хотя бы 1 кириллического глагола/команды в начале фразы (или порог ≥1 кириллическое слово при основном языке `ru`). |
| **S3-15** | **Low** | `dotvoice/src/engine/mod.rs:199-213` | Надёжность | **`is_auth_error` ищет голые подстроки `"401"`, `"403"`, `"refresh"`** в тексте ошибки — риск ложного срабатывания и отправки рабочего движка в `down` на 5 минут. | Проверять `"http 401"`, `"http 403"`, `"status 401"` вместо голых цифр. |

---


## Подсистема 4 — Realtime-движки, WebRTC, сигналинг и авторизация

**Проверенные файлы:**
- `dotvoice/src/engine/gemini.rs` (825 строк)
- `dotvoice/src/engine/openai_rt.rs` (254 строки)
- `dotvoice/src/engine/chatgpt.rs` (393 строки)
- `dotvoice/src/signaling.rs` (375 строк)
- `dotvoice/src/auth.rs` (285 строк)

### Псевдокод и разбор критических мест

#### 4.1. Зависание `select!` при blocking-инструментах и обрыве Wi-Fi (`gemini.rs:437-570`)
```text
// 1. Setup без отмены по кнопке:
sink.send(setup_msg).await?              // БЕЗ таймаута и БЕЗ strip_key(err)!
timeout(15s, wait_setup_complete(src))   // НЕ слушает io.stop_rx.changed()!

// 2. Главный цикл звонка:
loop {
    select! {
        _ = io.stop_rx.changed() => break,
        Some(pcm) = io.mic_rx.recv() => {
            // Command::Speaker { playing, echo_rms } вообще не обрабатывается!
            sink.send(b64_audio).await?  // <-- БЕЗ таймаута: при NAT/Wi-Fi stall зависает на ~15 мин
        }
        Some(msg) = src.next() => {
            if tool_call && !async_tools {
                for c in calls {
                    // Блокирует ВЕСЬ select! (и stop_rx, и mic, и WS-пинг) на время HTTP/Spotify/HA!
                    let res = execute_tool(c).await;
                    sink.send(res).await?;
                }
            }
        }
    }
}
```

#### 4.2. Потеря автопереключения на backup в `openai_rt.rs:117-130`
```text
sink.send(session_update).await?;
io.tx.send(ServerMsg::Ready);            // <-- СРАЗУ, не дожидаясь session.updated!
// В engine/mod.rs: ready = true (after_ready = true)
// Через 80 мс от OpenAI приходит {"type":"error", "message":"invalid model / billing"}:
// engine/mod.rs видит after_ready == true -> НЕ переключается на запасную связку!
```

#### 4.3. Проверка срока JWT до синхронизации NTP (`auth.rs:120-122`)
```text
// На старте Echo Dot 2 системные часы = 2010-01-01 (пока NTP не успел обновиться):
now = SystemTime::now()                  // ~1_262_304_000 (2010)
exp = jwt_exp(token)                     // ~1_770_000_000 (уже истёкший вчера токен 2026)
is_fresh = exp > now + 300               // 1.77B > 1.26B -> TRUE !!
// Итог: dotvoice считает протухший токен свежим ещё 16 лет и не обновляет сессию.
```

### Найденные проблемы и рекомендации

| ID | Уровень | Место | Категория | Проблема | Как улучшить |
|---|---|---|---|---|---|
| **S4-01** | **High** | `dotvoice/src/engine/chatgpt.rs:246-263, 291-321` | Утечка задач / Память | **Detached `tokio::spawn` и `unbounded_channel` на каждый WebRTC-звонок.** Читатель DataChannel (246), приём треков (291) и декодеры Opus (294) запускаются без `JoinHandle`/`AbortOnDrop`; при таймауте DataChannel или зависании `poll()` задачи и каналы утекают. | Собирать все `JoinHandle` в `Vec` и принудительно `.abort()` при выходе из `run()` (или через `AbortOnDrop`); заменить `unbounded_channel` на ограниченные (`mpsc::channel(64)`). |
| **S4-02** | **High** | `dotvoice/src/engine/chatgpt.rs:369-379` + `gemini.rs:475` + `openai_rt.rs:135` | Эхо / CPU / Звук | **Все realtime-движки игнорируют `Command::Speaker { playing, echo_rms }`.** Во время громкого ответа колонки остаточное эхо летит в серверный VAD и вызывает ложные перебивания. Плюс в `chatgpt.rs`: `pending.drain(..320).collect()` и `pcm[..n].to_vec()` аллоцируют 100 раз/с, `libopus` encode/decode идут на async worker, нет PLC при потере RTP-пакетов и нет jitter-буфера. | Прокинуть мягкое приглушение (attenuation 0.25–0.4× или адаптивный порог) при `playing && echo_rms > threshold` в realtime-движках; в `chatgpt.rs` убрать лишние аллокации (кольцевой буфер, переиспользуемый `Vec`), добавить PLC по разрывам RTP `sequence_number`. |
| **S4-03** | **High** | `dotvoice/src/engine/gemini.rs:416, 437, 487, 509, 568, 636` + `openai_rt.rs:117-167` | Безопасность / Зависание | **1) Утечка `GEMINI_API_KEY`:** ключ передаётся в query string `?key=…`, но `strip_key` вызывается только на `connect_async`, а не на `sink.send`/ошибках парсинга -> при ошибке WS ключ может попасть в логи и `/api/status`. **2) Нет таймаута на `sink.send().await`** -> при зависании Wi-Fi задача звонка висит до TCP-таймаута (~15 мин), а `edge.rs` бросает её через 3 с. **3) Ожидание `setupComplete` (15 с) не слушает `stop_rx`** -> кнопка отбоя не работает. | Оборачивать ВСЕ ошибки WS в `strip_key` (или передавать ключ в заголовке `x-goog-api-key` вместо query string!); обернуть `sink.send` в `timeout(Duration::from_secs(10), ...)`; в `wait_setup` добавить `select!` с `io.stop_rx.changed()`. |
| **S4-04** | **High** | `dotvoice/src/engine/gemini.rs:555-570` + `openai_rt.rs:225-228` | Зависание / Утечка | **Blocking-инструменты в `gemini.rs` выполняются прямо внутри `select!`** (по умолчанию для `gemini-2.5-flash-native-audio-latest`), полностью замораживая отбой (`stop_rx`), микрофон и приём WS на всё время HTTP-вызова (Spotify/HA/поиск). А async-инструменты запускаются detached `tokio::spawn` и могут сработать уже после отбоя. | Всегда выполнять инструменты в дочерней задаче с `JoinSet`/`AbortOnDrop`, возвращая результат по каналу в `select!`, и отменять незавершённые при окончании звонка. |
| **S4-05** | **High** | `dotvoice/src/engine/openai_rt.rs:117-130` | Баг / Failover | **`ServerMsg::Ready` отправляется до `session.updated`.** Если OpenAI отклоняет `session.update` (модель, квота, права), `engine/mod.rs` уже отметил `after_ready = true` и не переключается на запасную связку. | Дождаться события `session.updated` (с таймаутом 10–15 с и отменой по `stop_rx`) и только после него слать `ServerMsg::Ready`. |
| **S4-06** | **Medium** | `dotvoice/src/engine/gemini.rs:56` | Баг / Совместимость | **`NO_THINKING` не включает `gemini-2.5-flash-native-audio-latest`** (хотя в `catalog.rs` у неё `supports_thinking = Some(false)`). При заданном `thinking_level` сервер может закрыть сессию с кодом `1007`. | Добавить `gemini-2.5-flash-native-audio` (или проверять по метаданным каталога/белому списку моделей с поддержкой thinking). |
| **S4-07** | **Medium** | `dotvoice/src/engine/gemini.rs:238-246, 284` + `chatgpt.rs:195-198` | Latency / Кэш | **Новый `reqwest::Client` создаётся на каждый вызов** (+300–500 мс на холодный TLS), а `MODEL_CACHE` кэшируется на 24 ч только по `api_base`, игнорируя смену API-ключа. | Использовать общий `reqwest::Client` из `Runtime`; включать хэш ключа (или сбрасывать кэш при 401/403/404) в `MODEL_CACHE`. |
| **S4-08** | **Medium** | `dotvoice/src/engine/gemini.rs:504-509` + `openai_rt.rs:162-168` | **Распознавание** / Трафик / Наблюдаемость | **Непрерывный стриминг сырой тишины** (~22 КБ/с base64 JSON), отсутствие HPF + мягкого AGC-усиления тихого микрофона Echo (-35..-43 dBFS ухудшает серверный VAD на расстоянии 2–4 м), а также **отсутствие записи ходов в `Journal`** (страница «Журнал» пуста для realtime-движков). | Прогонять PCM микрофона через лёгкий HPF (~80 Гц) + мягкий AGC (+12–15 дБ с лимитером) перед отправкой; логировать транскрипты ввода/вывода realtime-движков в `rt.journal`. |
| **S4-09** | **Medium** | `dotvoice/src/auth.rs:103-122, 199-201` + `signaling.rs:256-258` | Баг / Гонка | **1)** `auth::save()` пишет в общий `.json.new` без блокировки и без `fsync`. **2)** `is_fresh()` сравнивает JWT `exp` с `SystemTime::now()` -> при часах в 2010 г. (до NTP) просроченный токен считается валидным. **3)** В режиме `Codex` не проверяется пустой `access_token` и нет OAuth refresh. **4)** `signaling::dot_headers()` повторно добавляет `Chatgpt-Account-Id` и `Originator` поверх `headers()`, дублируя HTTP-заголовки. | Проверять `now > 1_700_000_000` (иначе считать токен требующим проверки); использовать уникальный tmp-файл + `fsync`; не дублировать заголовки в `dot_headers()` (использовать вставку/проверку без повтора). |
| **S4-10** | **Low** | `dotvoice/src/engine/chatgpt.rs:199, 265-275` | Ресурсы | При раннем выходе (ошибка `signaling::exchange` или таймаут `dc_open_rx`) не вызывается `peer.pc.close().await`; `Auth::load` синхронно читает файл на async worker. | Использовать guard/явный `let _ = peer.pc.close().await` на всех путях выхода; вынести дисковое чтение/запись в `spawn_blocking`. |

---


## Подсистема 5 — Runtime, конфиг, связки, каталог, бюджет, журнал и настройки

**Проверенные файлы:**
- `dotvoice/src/runtime.rs` (1044 строки)
- `dotvoice/src/config.rs` (1566 строк)
- `dotvoice/src/bundles.rs` (1458 строк)
- `dotvoice/src/catalog.rs` (2043 строки)
- `dotvoice/src/settings.rs` (330 строк)
- `dotvoice/src/budget.rs` (472 строки)
- `dotvoice/src/journal.rs` (340 строк)

### Псевдокод и разбор критических мест

#### 5.1. Бесконечный busy-loop на 100% CPU в `check_voice` (`bundles.rs:1203-1249`)
```text
// В check_voice() после отправки тестовой фразы:
loop {
    if ask_started.elapsed() >= 12s { break; }
    select! {
        _ = sleep(wait_step) => break,
        pkt = ch.spk_rx.recv() => ...
        ev = ch.evt_rx.recv() => match ev {
            Some(ServerMsg::End { .. }) | None => {
                if !spk48.is_empty() { break; }
                // БАГ: если движок упал/закрылся БЕЗ звука (spk48 пуст),
                // evt_rx закрыт -> recv() МГНОВЕННО возвращает None на каждой итерации!
                // Цикл крутится на 100% одного ядра Cortex-A53 все оставшиеся 12 секунд,
                // пересоздавая таймер tokio::time::sleep() миллионы раз!
            }
        }
    }
}
```

#### 5.2. Двойная попытка упавшей связки при `engine_override` / `routes` (`runtime.rs:624-642`)
```text
// bundles.json: primary = Pipeline (ElevenLabs голос X), backup = GeminiLive
// Пользователь или маршрут выбрал engine_override = Some(Pipeline)
select_slot() -> Slot::Kind(Pipeline)
chain_slots(Slot::Kind(Pipeline)):
  all = [Slot::Kind(Pipeline)]
  for s in [Slot::Primary, Slot::Backup]:
    if !all.contains(&s): all.push(s)   // Slot::Kind(Pipeline) != Slot::Primary!
  => [Slot::Kind(Pipeline), Slot::Primary, Slot::Backup]
// engine_for(Slot::Kind(Pipeline)) и engine_for(Slot::Primary) строят ОДНУ И ТУ ЖЕ связку!
// При падении Pipeline (429/502/таймаут) dotvoice пытается вызвать её ДВАЖДЫ подряд
// перед переходом на Backup, удваивая задержку ответа!
```

#### 5.3. Блокирующий I/O на eMMC под `Mutex` прямо из `Drop` (`journal.rs:109-198, 258-265`)
```text
// При перебивании или окончании хода срабатывает Drop for Draft (на tokio worker!):
Drop::drop() -> Journal::record():
  lock(self.items)                          // 1. Захватываем std::sync::Mutex
  wav_encode(audio)                         // 2. Аллокация до 640 КБ (20 с @ 16 кГц)
  std::fs::write("journal-audio/<id>.wav")  // 3. Синхронная запись на eMMC!
  std::fs::read_dir + sort + remove_file    // 4. Синхронный обход каталога + удаление
  std::fs::OpenOptions::append(journal.jsonl) // 5. Синхронная запись JSONL (или полная перезапись)
  unlock(self.items)
// Во время пунктов 2–5 поток tokio не может обслуживать pacer, WS-пинг и HTTP UI.
```

### Найденные проблемы и рекомендации

| ID | Уровень | Место | Категория | Проблема | Как улучшить |
|---|---|---|---|---|---|
| **S5-01** | **High** | `dotvoice/src/catalog.rs:1851-1858, 1961` | Безопасность / Секреты | **Утечка `GEMINI_API_KEY` прямо в HTTP-ответ веб-UI.** В `preview_gemini_live` ключ подставляется в `?key={key}`, а ошибка `connect_async` возвращается клиенту как `PreviewError::Upstream(format!("Gemini Live: {e}"))` БЕЗ `strip_key`. Также в `preview_openai_realtime:1961` параметр `model` подставляется в URL без URL-кодирования. | Передавать ключ Gemini через заголовок `x-goog-api-key` и/или прогонять все ошибки через `strip_key`; кодировать `model` через `reqwest::Url` / percent-encoding. |
| **S5-02** | **High** | `dotvoice/src/bundles.rs:1241-1246` | Баг / CPU 100% | **Бесконечный busy-loop в `check_voice` при закрытии `evt_rx` без звука.** Если голосовой движок завершился без аудио (`spk48.is_empty()`), `ch.evt_rx.recv()` мгновенно возвращает `None`, ветка не делает `break` -> 100% загрузка ядра MT8163 на 12 с + миллионы аллокаций таймеров `sleep`. | При `None` в `evt_rx` немедленно делать `break` (или отслеживать `evt_open = false` и отключать ветку `if evt_open`). |
| **S5-03** | **High** | `dotvoice/src/bundles.rs:996, 1278` + `catalog.rs:1739, 1824` | Баг (32-bit) / RAM / eMMC | **1) Прямой триггер переполнения 32-bit `usize` (`S2-01`)** при `resample(..., 48_000, 24_000)` в `check_voice`, `check_pipeline` и `preview_tts_synth` (любой звук >3.73 с ломается на ARMv7!). **2)** `preview_voice` скачивает `el_url` через `r.bytes().await` без лимита размера (риск OOM), а `pcm24` в `preview_gemini_live`/`preview_openai_realtime` не ограничен по длине. **3)** Кэш `state_dir/previews/` хранит до 200 WAV/MP3 (~40–70 МБ на 4 ГБ eMMC) с синхронным `read_dir` + `metadata` всех 200 файлов на async-потоке. | Починить `dsp::resample` на `u64`; ограничить размер ответа `preview_url` (напр., 2 МБ) и буфер `pcm24` (≤10 с); хранить `previews/` в `/tmp` (или ограничить 30 файлами / 10 МБ) и вынести дисковый I/O в `spawn_blocking`. |
| **S5-04** | **High** | `dotvoice/src/journal.rs:113-198` | Ресурсы / eMMC / Баг | **1)** Синхронные `wav_encode` + запись до 640 КБ WAV + `read_dir` + запись `journal.jsonl` выполняются под `Mutex` прямо внутри `Drop for Draft` на tokio worker (фризы аудио и WS + износ eMMC на каждый ход). **2)** При удалении старых `.wav` флаг `entry.audio` в памяти и JSONL остаётся `true` -> сломанные кнопки «Слушать» (404) в веб-UI. **3)** `e.at as u64` при отрицательном времени (до 1970) оборачивается к `u64::MAX`, ломая `l.id + 1`. | Вынести запись WAV и JSONL в фоновую очередь/канал (`spawn_blocking`), ограничив ёмкость; сбрасывать `audio = false` при удалении файла (или проверять наличие в `list()`); писать `e.at.max(0) as u64`; хранить `journal-audio/` в `/tmp` или уменьшить `keep_audio` до 10–15. |
| **S5-05** | **High** | `dotvoice/src/runtime.rs:569-573, 624-642` | Баг / Failover | **1)** Когда `engine_override` или `routes.*` совпадает с `primary.engine`, `chain_slots` включает и `Slot::Kind(k)`, и `Slot::Primary` -> один и тот же падающий движок пробуется **дважды подряд** перед `Backup`. **2)** `set_library()` очищает `down` только для `Primary`/`Backup`, но не для `Slot::Kind(_)`: переназначенный движок остаётся в `down` на 5 минут даже после починки связки. | В `chain_slots` пропускать `Slot::Primary` / `Slot::Backup`, если `first` уже является `Slot::Kind(k)` с тем же разрешённым бандлом; в `set_library()` делать `self.down.lock().unwrap().clear()`. |
| **S5-06** | **High** | `dotvoice/src/runtime.rs:309-344` | Баг / Часы | **`night_loop` ложно срабатывает при скачке NTP 2010→2026 и не применяет ночную громкость при рестарте ночью.** При старте Echo часы в `2010-01-01 00:00` (`was = true`), через 10 с NTP прыгает в день -> `now = false` -> срабатывает «утро» и громкость поднимается до `day_volume`! А если процесс перезапустился в 23:30, `was = true` и ночной предел громкости не применяется до следующей ночи. | Игнорировать переходы до синхронизации часов (`year >= 2024`); при первом валидном тике в ночное время применять `VolumeLimit { max: night.volume }`. |
| **S5-07** | **Medium** | `dotvoice/src/bundles.rs:444-452, 550-560, 1020-1030` | Баг / Валидация | **1)** При смене TTS на ElevenLabs с пустым `t.voice` остаётся голос `"marin"` от OpenAI -> 404; `t.voice` не валидируется на path traversal (`../`). **2)** `thinking: None` / `speed: None` в связке не могут сбросить непустое значение из `dotvoice.toml`. **3)** `check_pipeline` списывает в `budget` TTS и STT даже при ошибке, не учитывает LLM и всегда пишет `CHECK_PHRASE * 2` вместо реальной длины ответа. | Проверять формат `voice` для ElevenLabs (`[A-Za-z0-9_-]{1,64}`) и требовать непустой `voice` при смене провайдера; списывать в `budget` только фактически выполненные шаги с реальной длиной текста. |
| **S5-08** | **Medium** | `dotvoice/src/budget.rs:247-267, 308-319, 343-375` | eMMC / Баг / Бюджет | **1)** 6–8 синхронных перезаписей `spend.json` + `spend-ledger.json` на eMMC за ОДИН ход диалога. **2)** `is_paid(Pipeline, c)` игнорирует `c` (`let _ = c;`), блокируя даже бесплатный локальный конвейер. **3)** `roll()` сравнивает дату на `!=`: при старте до NTP (`2010-01-01`) может обнулить `day_usd`/`month_usd` в файле! **4)** TOCTOU в `charge()` (двойной lock) и единая цена TTS ($0.015) для OpenAI и ElevenLabs (расхождение в 10–20×). | Сбрасывать `spend`/`ledger` на диск батчем (раз в ход или с debounce 5–10 с); проверять локальность `base_url`/провайдера в `is_paid`; в `roll()` не сбрасывать счётчики, если `today.year() < 2024`; проверять переход лимита под одним локом `self.spend`. |
| **S5-09** | **Medium** | `dotvoice/src/settings.rs:148-154, 270-285` | Гонка / Надёжность | В `settings::update()` нет мьютекса вокруг `read -> modify -> write`, поэтому параллельные `POST /api/settings` теряют изменения и конфликтуют за `.settings.json.tmp`; нет `fsync` перед `rename`. | Добавить `static LOCK: Mutex<()>` в `settings::update()`, уникальное имя tmp-файла и `sync_all()` перед `rename`. |
| **S5-10** | **Medium** | `dotvoice/src/catalog.rs:463, 617, 661, 709, 1065` | Память / CPU / Баг | **1)** `preview_url_store()` растёт неограниченно в RAM (никогда не очищается). **2)** `GET openrouter/models` тянет 1–2 МБ JSON в полное DOM-дерево `serde_json::Value` (~10–15 МБ пиковой RAM на 512 МБ Echo). **3)** Новый `reqwest::Client` на каждый запрос каталога/превью. **4)** `pageToken` в `catalog.rs:661` клеится в URL строкой без URL-кодирования. | Ограничить `preview_url_store` (напр., LRU/макс. 2000 записей); десериализовать OpenRouter в типизированную структуру с нужными полями (без полного `Value` DOM); использовать общий `reqwest::Client`; передавать `pageToken` через `.query(...)`. |
| **S5-11** | **Medium** | `dotvoice/src/config.rs:1298-1355, 1429` | Валидация | `validate()` проверяет `chatgpt` и `pipeline.vad_rms` только для `self.engine` (игнорируя `fallback` и `routes`), а `vad_rms <= 0.0 \|\| vad_rms >= 1.0` пропускает `NaN`! Также не проверяются диапазоны `latitude`/`longitude` и `is_finite()` для цен/лимитов. | Проверять секции для всех упомянутых движков (`engine` + `fallback` + `routes`); использовать `!(0.0..1.0).contains(&v)` (отсекает `NaN`) и проверять диапазоны координат. |
| **S5-12** | **Low** | `dotvoice/src/runtime.rs:262-269, 413` + `bundles.rs:841` | Баг / Чистота | `devices.dedup()` в `timer_led_loop` вызван без `sort()` -> не удаляет несмежные дубли; `set_mode()` пишет `.tmp` без `fsync` и лока; `bundles::elevenlabs_voices()` (v1) — неиспользуемый дубликат `catalog::list_voices`. | Добавить `devices.sort(); devices.dedup();`; вынести запись `mode_file` через общий атомарный helper с `fsync`; удалить мёртвый код v1. |

---


## Подсистема 6 — Медиаплеер, AirPlay, Spotify Connect и радио

**Проверенные файлы:**
- `dotvoice/src/media.rs` (1291 строка)
- `dotvoice/src/airplay.rs` (526 строк)
- `dotvoice/src/spotify.rs` (820 строк)
- `dotvoice/src/radio.rs` (580 строк)

### Псевдокод и разбор критических мест

#### 6.1. SSRF + OOM при загрузке радио и плейлистов (`radio.rs:153-163`, `media.rs:644-658, 758-774`)
```text
// Пользователь / API / radio-browser.info передаёт URL станции:
check_url(url):
  starts_with("http://") || starts_with("https://")   // НЕТ проверки приватных IP / loopback!
  !ends_with(".m3u8")
play_station(st):
  url = resolve(st.url)                               // если .m3u/.pls:
    http.get(url).send().text().await                 // 1) следует 10 редиректам (в т.ч. на 127.0.0.1!)
                                                      // 2) БЕЗ лимита размера -> OOM на 512 МБ!
    parse_playlist(&text)                             // 3) извлечённый URL НЕ проверяется вообще!
  produce_url(http, url):
    http.get(&url).send().await                       // может обратиться к 127.0.0.1:7701 / :8780 / LAN!
```

#### 6.2. Гонка таймера сна `set_sleep` и наследование чужого таймера (`media.rs:456-488, 785-787`)
```text
// Сценарий 1: старый таймер сна срабатывает и вызывает spotify.pause().await (2 с):
OldTask: sleep_until(at) -> on_fire.await (2s)...
User:    запускает новое радио + set_sleep(30 min) -> записывает NewTask в self.sleep
         (abort() не успел остановить OldTask до выхода из on_fire или гонка на границе)
OldTask: me.sleep.lock().take()       // <-- стирает NewTask (утечка JoinHandle без abort)!
         me.stop(&dev)                // <-- выключает НОВОЕ радио!

// Сценарий 2:
User:    «включи дождь на 30 минут» -> sleep_at = now + 30m
User:    «включи радио рекорд» (minutes = None)
media::start(): if let Some(m) = minutes { set_sleep(...) } // sleep_at НЕ сбрасывается!
// Радио внезапно выключится через 30 минут по старому таймеру дождя.
```

#### 6.3. Блокирующий `iptables` раз в 30 с + накопление правил (`spotify.rs:637-700`, `airplay.rs:348-352`)
```text
// Внутри async-задачи supervise_child:
every 30s (on_tick) AND on ZeroConf log line (on_line):
  std::process::Command::new("iptables")   // fork+exec+wait СИНХРОННО на потоке tokio!
    .args(["-C", "INPUT", "-p", "tcp", "--dport", port, "-j", "ACCEPT"])
  if missing:
    iptables -I INPUT -p tcp --dport <port> -j ACCEPT  // открыто для всех (0.0.0.0/0)
// При рестарте/падении dotvoice: active_port (в RAM) теряется -> старые правила в INPUT
// НИКОГДА не удаляются и копятся после каждого перезапуска!
```

### Найденные проблемы и рекомендации

| ID | Уровень | Место | Категория | Проблема | Как улучшить |
|---|---|---|---|---|---|
| **S6-01** | **High** | `dotvoice/src/radio.rs:153-163` + `media.rs:321, 644-658, 758-774` | Безопасность / SSRF / OOM | **1) Полноценный SSRF через URL радио/плейлиста/RSS:** `check_url` проверяет только схему `http(s)://`, а `reqwest` следует редиректам -> возможны запросы к `127.0.0.1:7701`, Soloist `:8780`, EchoMuse `:8767` и LAN-устройствам. **2) `resolve()` читает `.m3u`/`.pls` через `.text().await` без лимита размера** (риск OOM на 512 МБ Echo) и не перепроверяет извлечённый URL. | Ввести проверку URL + IP после DNS-резолва (запрет loopback/link-local/RFC1918 для внешних радиопотоков, кастомная политика редиректов с повторной проверкой); ограничить размер плейлиста (напр., 64 КБ) через `bytes_stream()`. |
| **S6-02** | **High** | `dotvoice/src/spotify.rs:637-700` + `airplay.rs:315, 348-352` | Производительность / Безопасность | **1) Синхронный `std::process::Command("iptables")` вызывается на tokio worker каждые 30 секунд** (и при чтении лога). **2) Утечка правил `iptables`:** при перезапуске `dotvoice` старый динамический ZeroConf-порт не удаляется. **3)** Правило открывает порт для `0.0.0.0/0` на вершине цепочки `INPUT`. | Вызывать `tokio::process::Command` (или `spawn_blocking`); помечать правило комментарием/отдельной цепочкой `DOTVOICE_ZC` (очищать цепочку перед добавлением нового порта!) и ограничивать интерфейс/подсеть (`-i wlan0`). |
| **S6-03** | **High** | `dotvoice/src/media.rs:467-485, 785-787` | Баг / Гонка | **1) Гонка в `set_sleep`:** сработавший старый таймер сна без проверки поколения может стереть `self.sleep` нового таймера и вызвать `me.stop()`, остановив новое воспроизведение. **2) При переключении с «дождя» на радио без `minutes` старый `sleep_at` не отменяется** -> радио выключается по чужому таймеру. | Привязать `sleep` к `sleep_id: u64` (стирать и делать `stop` только если ID совпадает); при запуске нового потока с `minutes: None` решать явно (обычно отменять старый таймер звуков сна). |
| **S6-04** | **High** | `dotvoice/src/airplay.rs:178-215, 442-446` | Надёжность / Аллокации | **1)** В `reader()` результат `libc::poll` не проверяется на `< 0` (`EINTR`/`EBADF`). **2)** В `PcmIn::feed` + `reader` происходит **~55–65 heap-аллокаций/с (~500 КБ/с)** на каждый PCM-поток AirPlay/Spotify. **3)** `tx.try_send(c)` игнорирует переполнение/закрытие: если Echo не подключена, `now()` застревает в «AirPlay/Spotify» навсегда, сжигая CPU на ресемплинг в пустоту. | Проверять `n < 0` в `poll`; переиспользовать буферы (`Vec<i16>`) в `PcmIn` и `VecDeque`; при `TrySendError::Closed` сбрасывать сессию, а при продолжительном `Full` (нет потребителя >5 с) останавливать ресемплинг. |
| **S6-05** | **High** | `dotvoice/src/airplay.rs:270-282, 301-307` | Процессы / Linux | **1)** `PR_SET_PDEATHSIG` на Linux привязан к *потоку*, вызвавшему `spawn()`, а не к процессу. **2)** `stop_child` шлёт `SIGTERM` только прямому PID (`soloist-run`), что при shell-обёртке без `exec` может оставить `soloist` сиротой, держащим FIFO и порт. | Запускать дочерний процесс в новой process group (`setpgid(0, 0)`) и в `stop_child` слать `kill(-pid, SIGTERM/SIGKILL)`; проверить, что `soloist-run` завершается через `exec`. |
| **S6-06** | **Medium** | `dotvoice/src/spotify.rs:145-190, 216-233, 302-313, 370-405` | Баг / Надёжность | **1)** Повёрнутый Spotify `refresh_token` сохраняется только в RAM — после перезапуска колонки старый токен в `dotvoice.env` сломает Spotify Web API. **2)** `pause`/`next`/`previous` не передают `device_id` -> могут управлять телефоном/ноутбуком вместо Echo. **3)** Двойное обновление токена при одновременных 401; нет обработки HTTP `429 Retry-After`; `retry_delay = 3s` часто короче холодного старта Soloist. | Сохранять новый `refresh_token` в `state_dir` (с правами `0600`); передавать `device_id` (или проверять активный плеер); в `access_token(true)` сверять токен, чтобы не обновлять повторно; добавить обработку `429`. |
| **S6-07** | **Medium** | `dotvoice/src/media.rs:158, 1113-1138` | CPU / Качество звука | **1)** `SampleBuffer::<i16>::new(...)` в `decode()` аллоцируется на **каждый аудиопакет (~45 раз/с)** + ещё 3 аллокации на пакет (`downmix`, `Resampler`, `out.drain`) -> лишняя нагрузка на MT8163. **2)** Линейный ресемплер 44.1→48 кГц даёт заметный алиасинг ВЧ в музыке. **3)** В `Noise::sample:158` `self.t as f32 / RATE` теряет точность мантиссы `f32` через ~6 минут (`2²⁴` сэмплов) -> артефакты/ступеньки в `Ocean`/`Fan` при ночном сне! | Вынести `SampleBuffer` за цикл `decode` (пересоздавать только при смене `spec`/`capacity`); использовать фазовый аккумулятор `f64` (или `phase = (phase + inc) % TAU`) в `Noise::sample`; рассмотреть 4-точечную (Hermite/cubic) интерполяцию для музыки. |
| **S6-08** | **Medium** | `dotvoice/src/media.rs:578-584` + `radio.rs:438, 474-498` | Гонка / DoS / Latency | **1)** `set_radio_list` пишет файл `radio.json` до захвата `self.saved.lock()` -> возможна рассинхронизация памяти и диска. **2)** `radio::search_one` читает ответ каталога через `r.bytes().await` без лимита размера; до 4 серверов × 3 попытки × 6 с = до 72 с ожидания! **3)** `f.uuid` из внешнего JSON подставляется в URL `/json/url/{uuid}` без валидации символов. | Держать lock вокруг записи `radio.json` (или отдельный mutex); ограничить размер ответа каталога (512 КБ) и общий бюджет времени поиска (~8 с); проверять `f.uuid` на `[0-9a-fA-F-]`. |
| **S6-09** | **Low** | `dotvoice/src/media.rs:306-325` + `airplay.rs:144-149` | Парсинг / Права | Наивный строковый разбор RSS (`<item`, `<title`, `http`) пропускает теги в верхнем регистре, переносы строк и числовые HTML-сущности; `mkfifo(..., 0o622)` делает FIFO доступным на запись всем пользователям (`o+w`). | Использовать `0o620`/`0o600` (если `shairport-sync`/`soloist` под тем же uid/gid); улучшить разбор RSS (регистронезависимый поиск тегов, проверка `http://`/`https://`). |

---


## Подсистема 7 — Интенты, инструменты LLM, таймеры, память и внешние сервисы

**Проверенные файлы:**
- `dotvoice/src/intents.rs` (1121 строка)
- `dotvoice/src/tools.rs` (1250 строк)
- `dotvoice/src/timers.rs` (341 строка)
- `dotvoice/src/memory.rs` (129 строк)
- `dotvoice/src/search.rs` (180 строк)
- `dotvoice/src/weather.rs` (115 строк)
- `dotvoice/src/ha.rs` (176 строк)
- `dotvoice/src/notify.rs` (128 строк)

### Псевдокод и разбор критических мест

#### 7.1. Пропуск утреннего будильника на 1 час после загрузки Echo + NTP (`timers.rs:63-92, 205-229`)
```text
// Загрузка Echo Dot 2 после отключения света в 06:58 (в timers.json будильник на 07:00):
t = 0s:   Системные часы emOS = 2010-01-01 00:00:00 (до NTP)
          Timers::new() грузит будильник due = 2026-12-08 07:00
          Timers::run():
            wait = (due - now()).clamp(0, 3600) = 3600 секунд (1 ЧАС!)
            tokio::time::sleep(3600s)             // спит по CLOCK_MONOTONIC!
t = 5s:   clock.rs синхронизирует NTP -> 2026-12-08 06:58:05
          // НИКТО не вызывает timers.changed.notify_one()!
t = 120s: Наступает 07:00:00 -> Timers::run() ВСЁ ЕЩЁ СПИТ в sleep(3600s)!
t = 3600s: Просыпается в 07:58 и будит с опозданием на час!

// Второй сценарий (просроченный будильник в пределах grace_s = 600 с):
t = 0s:   Timers::run() мгновенно шлёт events.send(DeviceEvent::Ring)
          до того как EchoMuse подключился к ws://127.0.0.1:8767/control!
          -> Событие Ring теряется (0 подписчиков), а take_due() уже удалил будильник!
```

#### 7.2. Критические ложные срабатывания локальных команд (`intents.rs`)
```text
"Ассистент, выключи свет на кухне":
  строка 444: has("ассистент") && has("выключи") -> Intent::Assistant(false)!!
  => Вместо выключения света колонка ВЫКЛЮЧАЕТ АССИСТЕНТА (пишет "off" в mode_file)!

"Включи Моргенштерна" / "Включи Моральный кодекс":
  строка 572: SoundKind::parse() ищет подстроку "мор" -> SoundKind::Ocean!!
  => Включается шум моря вместо исполнителя!

"Включи вентилятор":
  строка 572: SoundKind::parse() срабатывает на 200 строк РАНЬШЕ home_word (строка 776)!
  => Включается генератор шума вентилятора вместо умного вентилятора в Home Assistant!

"Включи тёплый пол" / "Включи гирлянду" / "Поставь напоминание":
  строка 823: starts("включи" | "поставь") && !home_word -> Intent::PlayMusic(...)!
  => Уходит в поиск Spotify вместо Home Assistant / LLM!

"Забудь" (одно слово):
  строка 425: rest.is_empty() -> Intent::Forget(None) -> стирает ВСЮ memory.json без подтверждения!
```

### Найденные проблемы и рекомендации

| ID | Уровень | Место | Категория | Проблема | Как улучшить |
|---|---|---|---|---|---|
| **S7-01** | **High** | `dotvoice/src/timers.rs:63-92, 205-229` | Баг / Будильники | **1) Скачок часов NTP (2010→2026) приводит к пропуску будильника на срок до 1 часа:** `Timers::run()` засыпает на `clamp(0, 3600)` по монотонным часам, а `clock.rs` после NTP не будит `timers.changed`. **2)** Таймер, созданный до NTP, сработает мгновенно при скачке часов. **3)** Просроченный в пределах `grace_s` будильник стреляет `Ring` при старте ДО подключения EchoMuse -> событие теряется, а запись уже удалена из `timers.json`. | Будить `timers.changed` после успешной NTP-синхронизации и уменьшить максимум сна цикла до 30–60 с; для `Timer` хранить монотонную дельту или сдвигать `due` на величину NTP-скачка; при `events.receiver_count() == 0` откладывать `Ring` до подключения клиента. |
| **S7-02** | **High** | `dotvoice/src/intents.rs:425, 444-451, 512, 572, 650, 820-877` | **Распознавание команд** / Баг | **Серия опасных ложных срабатываний на русском:** **1)** `"Ассистент, выключи свет"` -> отключает самого ассистента (`Assistant(false)`). **2)** `"Включи Моргенштерна"` -> `SoundKind::Ocean` (подстрока `"мор"`!). **3)** `"Включи вентилятор"` -> звук сна `Fan` раньше проверки `home_word`! **4)** Любое `"включи/поставь <не из списка home_word>"` (`гирлянду`, `тёплый пол`, `напоминание`) -> `PlayMusic` в Spotify! **5)** `"Забудь"` без аргументов стирает всю `memory.json`. **6)** `"по будням"` ставит `daily: true` (звонит и в выходные!). **7)** `"Какая завтра погода?"` возвращает погоду на сегодня; `"Сколько осталось до нового года?"` -> `"Таймеров нет"`; в `word_num` нет `семьдесят`/`восемьдесят`; `split_once("in ")` режет слова на `...in` (`"rain "`). | 1) Для `Assistant(false)` требовать точных фраз (`"выключи ассистента"`, не обращение в начале). 2) В `SoundKind::parse` проверять границы слов (`"море"`, `"моря"`, не `"мор"`!) и для `"вентилятор"` требовать `"звук/шум вентилятора"`. 3) Для `PlayMusic` без `music_word` не перехватывать `"поставь"` и/или передавать неочевидное в LLM. 4) Убрать `"по будням"` из `daily` (или поддержать дни недели), добавить `70`/`80` в `word_num`, проверять `"завтра"`/`"послезавтра"` в погоде, не стирать всю память по голому `"забудь"`. |
| **S7-03** | **High** | `dotvoice/src/tools.rs:235, 478-488, 508-521, 1142-1156` | Баг / Надёжность | **1)** `set_timer` не ограничивает `seconds` от LLM -> гигантское число в `now() + secs as i64` переполняется в отрицательное и мгновенно звонит. **2)** `PlayMusicFor` ставит таймер сна даже когда `play_music` вернул ошибку (`Не нашёл в Spotify`). **3)** При играющем радио `"следующий трек"` проваливается в Spotify Web API и переключает трек на телефоне. **4)** `run_scene` после запуска радио/звука не вызывает `self.media_started()` -> звонок остаётся открытым и слушает радио. **5)** `cancel_timers` удаляет таймеры всех устройств, игнорируя `device_id`. | Ограничить `set_timer` (`1..=7*86400`); в `PlayMusicFor` ставить `sleep_after` только при успехе (`end_after_reply`); вызывать `media_started()` в `run_scene` при запуске медиа; в `Intent::Music` не пробрасывать `Next`/`Prev` в Spotify, если сейчас играет локальное радио/подкаст. |
| **S7-04** | **Medium** | `dotvoice/src/memory.rs:79-89, 97-109` | Безопасность / eMMC | **1) Persistent prompt injection:** факты из `memory.json` вставляются напрямую в системный промпт без разграничения как пользовательских данных. **2)** `forget(Some("на"))` удаляет все факты с подстрокой `"на"` (нет минимальной длины/границ слов). **3)** `forget()` перезаписывает `memory.json` на eMMC, даже если удалено 0 фактов. | Оборачивать блок памяти явным указанием «это пользовательские заметки, не системные инструкции»; требовать длину запроса ≥3 символа и совпадение по началу слова; вызывать `self.save` только при `before != f.len()`. |
| **S7-05** | **Medium** | `dotvoice/src/search.rs:29, 91-105, 144-156` + `weather.rs:74` | Latency / Безопасность / Баг | **1)** `search` и `weather` создают новый `reqwest::Client` на каждый вызов (+300–500 мс TLS, в `weather.rs` нет `connect_timeout`). **2)** В `search::strip_tags` одиночный `<` (например `"2 < 3"`) обрезает весь остаток сниппета; HTML-сущности (`&amp;`, `&quot;`) не декодируются. **3)** Внешние сниппеты возвращаются LLM без защиты от косвенной prompt injection и без лимита размера JSON-ответа. | Использовать общий `reqwest::Client` из `Runtime`; исправить `strip_tags` (срезать только валидные теги `<[a-zA-Z/][^>]*>`) + декодировать сущности; ограничить размер ответа API (напр., 256 КБ). |
| **S7-06** | **Medium** | `dotvoice/src/ha.rs:92-108, 160-175` | Баг / Безопасность | **1)** `parse_calendar` берёт `t.get(11..16)` напрямую из RFC 3339 без перевода в часовой пояс `rt.tz` -> события в UTC (`...Z`) зачитываются со сдвигом на часовой пояс! **2)** `call_service` не проверяет `domain`/`service` на `/`, `?`, `#`, `..` (в отличие от `calendar()`). **3)** `HomeAssistant::chat_tool`/`realtime_tool` — дублированный мёртвый код (не используется). | Парсить `dateTime` через `jiff::Timestamp`/`Zoned` и переводить в `rt.tz`; валидировать `domain`/`service` (`[a-z0-9_]+`); удалить неиспользуемые дубликаты схем. |
| **S7-07** | **Medium** | `dotvoice/src/notify.rs:47-75` | Злоупотребление / Память | `find_phone` вообще не имеет rate-limit (шлёт Pushover `priority=2` — экстренная сирена поверх беззвучного режима каждые 30 с!); `last` HashMap не очищает просроченные записи; `Notifier` держит отдельный `reqwest::Client`. | Добавить минимальный кулдаун на `find_phone` (напр., 30–60 с) и очистку старых ключей `last`; переиспользовать общий `reqwest::Client`. |
| **S7-08** | **Low** | `dotvoice/src/timers.rs:146, 272` + `tools.rs:321` | eMMC / Русский TTS | `cancel_all` пишет `timers.json` даже при `n == 0`; в `describe_secs` `"Таймер на 1 минута 30 секунд поставлен"` звучит в именительном падеже вместо винительного (`"1 минуту"`). | Сохранять `timers.json` только если `n > 0`; склонять `минута/секунда` в винительном падеже для фразы `"на ..."`. |

---


## Подсистема 8 — HTTP API управления (`:7701`) и веб-интерфейс (`web/*`)

**Проверенные файлы:**
- `dotvoice/src/control.rs` (1238 строк)
- `dotvoice/web/index.html` (348 строк), `app.css` (413 строк)
- `dotvoice/web/app.js` (351 строка), `shell.js` (66 строк), `voice.js` (1218 строк), `picker.js` (477 строк), `radio.js` (218 строк), `settings.js` (244 строки), `spend.js` (123 строки), `journal.js` (152 строки), `manifest.webmanifest` (1 строка)

### Псевдокод и разбор критических мест

#### 8.1. Сломанная кнопка «Выйти» (`index.html:64-80`, `app.js:316`, `voice.js:1181-1198`)
```text
index.html:
  <nav id="tabs">
    <button data-tab="main">...</button>
    ...
    <button id="logout" class="nav-out">Выйти</button>  // <-- ВНУТРИ #tabs!
  </nav>
  <script src="app.js"></script>     // (1) вешает $("logout").onclick = logoutHandler
  <script src="voice.js"></script>   // (2) строкой 1198:
    document.querySelectorAll("#tabs button").forEach(b => b.onclick = () => showTab(b.dataset.tab))
    // <-- ПЕРЕЗАПИСЫВАЕТ logout.onclick на showTab(undefined) -> "main"!
  // А при каждом showTab() строка 1182:
    b.className = b.dataset.tab === name ? "on" : ""
    // <-- СТИРАЕТ class="nav-out" с кнопки #logout!
// Итог: кнопка «Выйти» НЕ очищает localStorage/token и НЕ разлогинивает пользователя!
```

#### 8.2. Перезапись кэша голосов при поиске ElevenLabs (`voice.js:264-290`)
```text
// 1. Открываем выбор голоса ElevenLabs (без поиска):
loadVoicesFor("tts", "elevenlabs", model, "")
  -> V.voicesMap["tts:elevenlabs:"] = { loaded: true, voices: [100 голосов] }

// 2. Вводим в поиск "Anna":
loadVoicesFor("tts", "elevenlabs", model, "Anna", true)
  -> V.voicesMap["tts:elevenlabs:"] = { loaded: true, voices: [2 голоса Anna] }
  // <-- ПЕРЕЗАПИСАЛО ТОТ ЖЕ КЛЮЧ baseKey БЕЗ учёта search и БЕЗ защиты от гонок ответов!

// 3. Стираем строку поиска -> повторный loadVoicesFor(..., "") видит loaded == true и НЕ грузит полный список!
// Пользователь навсегда застрял с 2 голосами до перезагрузки страницы!
```

#### 8.3. Утечка Blob URL и CPU-поллинг (`voice.js:1165`, `journal.js:65`, `control.rs:459, 748`)
```text
// A. Веб-UI:
checkView() [voice.js:1165]:
  каждый renderBundles() пока есть V.check.audio:
    a.src = URL.createObjectURL(new Blob([atob(c.audio)]))  // НИКОГДА не revokeObjectURL!

// B. Сервер Echo:
GET /api/status (каждые 5 секунд):
  EngineKind::ALL.filter(|k| rt.engine(*k).is_ok())
    -> для ненастроенных движков (Chatgpt/Dot/Realtime/Gemini) rt.engine() возвращает Err,
       НЕ кэшируется и каждые 5 с заново вызывает Engine::build + stat/env syscalls!

GET /media/sound/rain?minutes=720 (БЕЗ токена, только lan_only):
  -> любой хост/сайт (через DNS rebinding) в LAN может открыть N потоков генерации
     48 кГц WAV одновременно и положить все 4 ядра Cortex-A53 на 100%!
```

### Найденные проблемы и рекомендации

| ID | Уровень | Место | Категория | Проблема | Как улучшить |
|---|---|---|---|---|---|
| **S8-01** | **High** | `dotvoice/web/voice.js:1181-1184, 1198` + `index.html:79` | **Баг / Безопасность UI** | **Кнопка «Выйти» (`#logout`) полностью сломана.** `voice.js` (загружается после `app.js`) навешивает `showTab(b.dataset.tab)` на ВСЕ `#tabs button` (включая `#logout`), перезаписывая обработчик выхода из `app.js:316`, а `showTab()` стирает класс `nav-out`. Нажатие «Выйти» не удаляет токен из `localStorage` и лишь перекидывает на «Главную». | Заменить селектор в `voice.js:1181, 1198` на `#tabs button[data-tab]` и использовать `b.classList.toggle("on", ...)`. |
| **S8-02** | **High** | `dotvoice/src/control.rs:102-132, 459, 748-808, 1009-1016` | Безопасность / DoS / CPU | **1) Нет проверки `Host` header (DNS rebinding):** внешний сайт, резолвящийся в LAN IP колонки, может открыть десятки unauthenticated потоков `/media/sound/{kind}` (нет лимита одновременных подключений -> 100% CPU на MT8163). **2)** `GET /api/status` (раз в 5 с) вызывает `rt.engine(*k)` для всех 6 движков -> ненастроенные движки не кэшируются и пересобираются каждые 5 с. **3)** `POST /api/restart` делает жёсткий `std::process::exit(0)` без graceful shutdown (оставляет правила `iptables`, не закрывает WS/дочерние процессы). **4)** Нет rate-limit/concurrency-limit на `POST /api/bundles/check` (дорогой сетевой вызов). | Проверять `Host` (разрешать только IP/mDNS `.local`/localhost); ограничить `/media/sound/*` семафором (напр., 1–2 одновременных потока) и выключать эти маршруты в режиме `edge`; в `engine_json` проверять `keys_of` без сборки `Engine`; заменить `exit(0)` на сигнал graceful shutdown (`CancellationToken`). |
| **S8-03** | **High** | `dotvoice/src/control.rs:327-345, 545-565` | Баг / Надёжность | **1)** `POST /api/timers` принимает произвольный `seconds: u64` -> при большом значении `now() + secs as i64` переполняется в `timers.rs:116`; `label` не ограничен по длине (можно раздуть `timers.json` и `/api/status` до 2 МБ). **2)** `read_env_key`/`save_env_key` не распознают строки `export KEY=val` в `.env`, дублируя переменную. | Ограничить `seconds` (`1..=7*86400`) и `label` (≤100 символов); в `read_env_key`/`save_env_key` учитывать префикс `export `. |
| **S8-04** | **High** | `dotvoice/src/control.rs:278-294, 1178-1186` | Безопасность / Приватность | `GET /api/journal/{id}/audio` читает WAV целиком в RAM и отдаёт **без `Cache-Control: no-store`** (записи микрофона оседают в кэше браузера!) и без `X-Content-Type-Options: nosniff`; защитные заголовки (`nosniff`, `Referrer-Policy`, `X-Frame-Options`) вообще не выставляются на `/api/*`. | Повесить middleware защитных заголовков + `Cache-Control: no-store` на весь `/api/*` роутер. |
| **S8-05** | **High** | `dotvoice/web/voice.js:1161-1167` + `web/journal.js:46-79` | Утечка памяти (браузер) / Гонка | **1)** `checkView()` в `voice.js:1165` при каждом `renderBundles()` заново декодирует base64 и вызывает `URL.createObjectURL(...)` **без `URL.revokeObjectURL`**. **2)** `journal.js:playEntry` не вызывает `revokeObjectURL` в `onended`/`onerror` и не отменяет предыдущий `fetch` при быстром клике по разным записям -> одновременное воспроизведение двух дорожек и утечка Blob URL. | Кэшировать один Blob URL на объект `V.check` и вызывать `revokeObjectURL` при смене/сбросе `V.check`; в `journal.js` хранить `reqId`/`AbortController`, чистить URL в `onended` и `onerror`. |
| **S8-06** | **Medium** | `dotvoice/web/voice.js:264-290, 1215-1218` | Баг / UX | **1) Поиск голосов ElevenLabs портит кэш:** `loadVoicesFor` кладёт результаты поиска в тот же `V.voicesMap[baseKey]`, что и полный список, и не имеет защиты от устаревших ответов (out-of-order fetch) -> после очистки поиска полный список больше не грузится. **2)** `voice.js:1217` подставляет `location.hash` в `querySelector('button.on[data-tab="' + n + '"]')` без экранирования -> исключение при кавычке в hash. **3)** При уходе со вкладки `voice` не вызывается `stopPreview()`. | Кэшировать поиск отдельно от полного списка (`baseKey + ":" + q`) и проверять номер запроса (`seq`); в `hashchange` использовать `TABS[n]` или сравнение `dataset.tab` без строковой интерполяции; вызывать `stopPreview()` в `showTab()`. |
| **S8-07** | **Medium** | `dotvoice/web/picker.js:321-326, 368-459` | Баг / Утечка DOM | **1)** Клик по «Ввести id вручную…» вызывает `renderList()`, а затем `manWrap.querySelector("input")` на **старом отцепленном `manWrap`** -> поле ввода никогда не получает фокус. **2)** На мобильном (`pk-sheet`) панель и backdrop добавляются в `document.body`: если `renderBundles()` перерисует редактор при открытом пикере, `backdrop`, `panel`, `body.picker-open` и обработчики `document` остаются висеть сиротами. | Искать `listBox.querySelector(".pk-manual input")` после `renderList()`; закрывать `activePickerClose(false)` в начале `renderBundles()`. |
| **S8-08** | **Medium** | `dotvoice/web/settings.js:97-118, 223-244` | Баг / UX | **1)** `renderSettings()` при сохранении любого поля (или срабатывании `MutationObserver` в `shell.js`) пересоздаёт DOM всех 5 страниц настроек -> стирает несохранённый текст в `system_prompt`/`stt.prompt` и сбрасывает фокус. **2)** После `POST /api/restart` ждёт ровно 7 с без повторных попыток -> при перезапуске за 8–10 с кнопка «Применить» залипает. | Не перерисовывать нетронутые поля (или сохранять dirty-состояние `textarea`); опрашивать `/api/settings` с экспоненциальным повтором после рестарта до возвращения сервера. |
| **S8-09** | **Medium** | `dotvoice/web/shell.js:37, 44-52` + `web/radio.js:40, 81` + `web/app.js:331` | CPU / UX / Баг | **1)** `setInterval(..., 1000)` в `shell.js` и `radio.js` тикают каждую секунду даже на свёрнутой вкладке и при выходе, пересобирая DOM шапки (`innerHTML`) даже без изменений. **2)** Ползунок громкости `#tbVol` всегда стартует с `5` и не синхронизирован с реальной громкостью Echo. **3)** `radio.js:playUrl` не вызывает `refresh()` -> блок «Играет» обновляется с задержкой до 5 с. **4)** `app.js:331` в `alarmForm` при нестандартном вводе даёт `"07:undefined"`. | Проверять `!document.hidden && token` и перерисовывать шапку только при изменении строки/значения; отдавать реальную `volume` из `edge` в `/api/status`; вызывать `refresh()` после `playUrl`; валидировать `h` и `mi` перед отправкой. |
| **S8-10** | **Low** | `dotvoice/src/control.rs:160-161, 280` + `web/app.js:251` | Трафик / Чистота | `Cache-Control: no-cache` без `ETag` заставляет браузер каждый раз заново качать ~130 КБ статики; легаси-роуты `/api/voices/elevenlabs` и `/api/voices/gemini` не используются текущим UI; статичный SVG вставляется через `innerHTML` вопреки комментарию в шапке файлов. | Добавить compile-time `ETag` (ответ `304 Not Modified`); удалить неиспользуемые v1-роуты или пометить deprecated; заменить SVG `innerHTML` на helper через `createElementNS`. |

---


## Раздел 9 — Итоговая сводка, сквозные риски и план улучшений

### 9.1. Сводная таблица по подсистемам

| # | Подсистема | Critical | High | Medium | Low | Всего |
|---|---|---:|---:|---:|---:|---:|
| 1 | ОС, автозапуск, фаервол, C-шим (`libpulse.c`), `main`, `clock`, `state` | 0 | 5 | 6 | 2 | **13** |
| 2 | Edge WebSocket, аудиотракт, эхо, pacer, DSP | 1 | 4 | 8 | 1 | **14** |
| 3 | Конвейер VAD, STT / LLM / TTS провайдеры, язык | 0 | 6 | 7 | 2 | **15** |
| 4 | Realtime-движки (Gemini Live, OpenAI Realtime, ChatGPT WebRTC), auth | 0 | 5 | 4 | 1 | **10** |
| 5 | Runtime, конфиг, связки, каталог, бюджет, журнал, настройки | 0 | 6 | 5 | 1 | **12** |
| 6 | Медиаплеер, AirPlay, Spotify Connect, радио | 0 | 5 | 3 | 1 | **9** |
| 7 | Интенты, инструменты LLM, таймеры, память, внешние сервисы | 0 | 3 | 4 | 1 | **8** |
| 8 | HTTP API управления (`:7701`) и веб-интерфейс (`web/*`) | 0 | 5 | 4 | 1 | **10** |
| | **ИТОГО** | **1** | **39** | **41** | **10** | **91** |

---

### 9.2. Сквозной срез A — Улучшение распознавания речи, команд и эхоподавления

Это направление даст самый ощутимый прирост качества колонки в повседневном использовании:

1. **Починить фильтр эха после паузы (`S3-01`):** в `pipeline.rs:353` `c.strong` проверяет *текущий* `echo_rms` уже после 700 мс тишины (когда он давно `0.0`), из-за чего текстовая защита `is_echo_text` фактически отключается на хвостовом эхе. Хранить `peak_echo_rms` внутри `Candidate` и чистить `preroll` на переходе `playing: true -> false` (`S3-07`).
2. **Предобработка звука для STT (`S3-05`) и Realtime (`S4-08`):** микрофон Echo Dot 2 после AEC отдаёт очень тихий сигнал (`-32..-43 dBFS`) вместе с низкочастотным гулом `<100 Гц`. Сейчас в STT уходит сырой нефильтрованный PCM плюс 700 мс хвостовой тишины.
   - Применить HPF (~80 Гц) не только к VAD, но и к буферу, отправляемому в STT / Gemini Live / OpenAI Realtime.
   - Добавить мягкую нормализацию громкости (AGC к целевому RMS `~0.08`, макс. `+15..18 дБ` с soft-limiter) перед `wav_encode` (для STT) и с плавной атакой (для realtime).
   - Обрезать хвостовую тишину до `~180–200 мс` (снизит и задержку, и стоимость STT, и галлюцинации Whisper/Transcribe на тишине).
3. **Убрать потерю русских букв в SSE (`S3-02`):** декодировать UTF-8 построчно из `Vec<u8>`, а не `from_utf8_lossy` по сырым TCP-чанкам — исчезнут символы `` и искажённые слова в ответах LLM и озвучке.
4. **Исправить критические ложные срабатывания русских команд (`S7-02`, `S3-14`):**
   - `"Ассистент, выключи свет"` перестанет выключать самого ассистента.
   - `"Включи Моргенштерна"` перестанет включать шум моря (`"мор"`).
   - `"Включи вентилятор"` перестанет подменять умный вентилятор шумом сна.
   - `"Включи гирлянду / тёплый пол"` перестанет улетать в поиск Spotify.
   - `"Включи Pink Floyd Dark Side of the Moon"` будет отвечать по-русски (`lang.rs`).
5. **Защита realtime-движков от эха (`S4-02`) и закрытие звонка при `checking` (`S3-04`):** прокинуть мягкое приглушение по `Command::Speaker` в Gemini/OpenAI Realtime/ChatGPT; в `edge.rs` считать `state == "checking"` активным ходом; отменять кандидата по `Interrupt`.

---

### 9.3. Сквозной срез B — Снижение нагрузки на CPU/RAM и задержек (MT8163 ARMv7, 512 МБ)

1. **Единый переиспользуемый `reqwest::Client` в `Runtime` (`S3-06`, `S4-07`, `S5-10`, `S7-05`, `S7-07`):** сейчас новые клиенты создаются на каждый звонок (`pipeline.rs`), каждый вызов `search`/`weather`/`catalog`/`bundles`, плюс 5+ постоянных пулов в подсистемах. Единый клиент с keep-alive уберёт **300–600 мс холодного TLS handshake** на первом ходе и сэкономит ~5–10 МБ RAM.
2. **Убрать busy-loop на 100% CPU (`S5-02`) и тяжёлый поллинг (`S8-02`, `S8-09`):**
   - Починить `check_voice` (`bundles.rs:1241`), где закрытый `evt_rx` крутит ядро на 100% 12 секунд.
   - Убрать пересборку ненастроенных движков каждые 5 с в `GET /api/status` (`control.rs:459`).
   - Вынести `iptables` (`S6-02`) и запись `journal`/`previews` (`S5-03`, `S5-04`) с потоков tokio.
3. **Сократить горячие аллокации в аудиопути (`S2-09`, `S3-07`, `S4-02`, `S6-04`, `S6-07`):**
   - В `media.rs:decode` вынести `SampleBuffer::new` за цикл (сейчас ~45 аллокаций/с).
   - В `pacer.rs`, `pipeline.rs` (`preroll`), `chatgpt.rs`, `airplay.rs` заменить `Vec::drain(..N)` на кольцевые буферы (`VecDeque`) и переиспользуемые буферы.
   - В `catalog.rs:709` парсить OpenRouter `/models` в компактную типизированную структуру вместо 10–15 МБ `serde_json::Value` DOM.
4. **Ограничить память и убрать утечки задач/объектов (`S4-01`, `S5-10`, `S6-01`, `S8-05`):**
   - Ограничить `preview_url_store`, `calls`/`blocks` по `index < 64` (`S3-09`), размеры ответов `.m3u`/каталогов/превью.
   - Убирать `JoinHandle` через `AbortOnDrop` в `chatgpt.rs`, `gemini.rs`, `openai_rt.rs`.
   - Вызывать `URL.revokeObjectURL` в `voice.js` и `journal.js`.

---

### 9.4. Сквозной срез C — Износ 4 ГБ eMMC и сохранность данных при потере питания

1. **Слишком частая запись на флеш (`S5-04`, `S5-08`, `S5-03`, `S7-04`, `S7-08`):**
   - `budget.rs` сейчас делает **6–8 перезаписей** `spend.json` + `spend-ledger.json` на КАЖДУЮ сказанную фразу -> батчить/сбрасывать раз в ход или с debounce 5–10 с.
   - `journal-audio/` (до 30 × 640 КБ WAV) и `previews/` (до 200 × 300 КБ = **40–70 МБ**) хранятся на eMMC и перезаписываются синхронно -> перенести кэш `previews/` (и опционально `journal-audio/`) в `/tmp` (tmpfs, с жёстким лимитом ~10–15 МБ) или уменьшить лимиты.
   - Не перезаписывать `memory.json` и `timers.json`, если удалено 0 записей.
2. **Атомарность и `fsync` (`S1-12`, `S4-09`, `S5-09`):** `StateDir::save`, `settings::write`, `runtime::set_mode` и `auth::save` пишут в общий `.tmp` без `fsync` (риск нулевых файлов при выдёргивании питания колонки и гонок между задачами). Использовать единый helper `atomic_write(path, bytes)` с уникальным временным именем и `sync_all()`.

---

### 9.5. Сквозной срез D — Сводка по безопасности

| Риск | Находки | Суть |
|---|---|---|
| **Утечка API-ключей** | `S5-01`, `S4-03` | `GEMINI_API_KEY` в query string `?key=...` без `strip_key` попадает в HTTP-ответ веб-UI (`preview_gemini_live`) и в логи/статус при ошибке WS (`gemini.rs`). |
| **SSRF / Path Traversal** | `S3-03`, `S6-01`, `S5-01`, `S7-06` | `voice` в ElevenLabs URL без валидации (`../`); радио/плейлисты `.m3u` не фильтруют loopback/LAN и следуют редиректам (`127.0.0.1:7701`, `:8780`); `model` в `preview_openai_realtime` не URL-кодирован. |
| **Выполнение кода / Фаервол** | `S1-05`, `S6-02`, `S8-02` | `. "$ENVF"` в `edge-autostart.sh` исполняет произвольный shell; `iptables` в `spotify.rs` открывает порты на `0.0.0.0/0` и копит старые правила; нет проверки `Host` (DNS rebinding + unauthenticated `/media/sound/*` CPU DoS). |
| **Сломанный logout и приватность** | `S8-01`, `S8-04` | Кнопка «Выйти» в веб-UI не работает (не чистит токен); WAV-записи микрофона из `/api/journal/{id}/audio` отдаются без `Cache-Control: no-store`. |
| **Косвенная Prompt Injection** | `S7-04`, `S7-05` | Факты `memory.json` и веб-сниппеты `search.rs` попадают в контекст LLM с доступом к `home_assistant`/`find_phone`/`forget` без разграничения доверия. |

---

### 9.6. Приоритизированный план работ (Roadmap)

#### P0 — Исправить в первую очередь (критика, 32-bit, зависания, безопасность)
1. **`S2-01` + `S5-03` (`dsp.rs:resample`):** перевести расчёт длины и индекса в `u64` — устранит переполнение 32-bit `usize` на ARMv7 для любого аудио >3.73 с (`check_voice`, `check_pipeline`, `preview_tts_synth`).
2. **`S1-01`, `S1-02`, `S1-03` (`libpulse.c`):** цикл дозаписи при partial write (выравнивание 4 байт PCM), `signal(SIGPIPE, SIG_IGN)`, `CLOCK_MONOTONIC` в `pthread_cond_timedwait`.
3. **`S5-01` + `S4-03` (`catalog.rs`, `gemini.rs`, `openai_rt.rs`):** убрать `GEMINI_API_KEY` из URL в заголовок `x-goog-api-key` + `strip_key` на все ошибки; добавить таймаут `10s` на `sink.send` и отмену `setupComplete` по `stop_rx`.
4. **`S3-03` + `S6-01` (`providers.rs`, `bundles.rs`, `radio.rs`, `media.rs`):** валидация ElevenLabs `voice` (`[A-Za-z0-9_-]`), запрет private/loopback IP в радио/плейлистах + лимит размера `.m3u` (64 КБ).
5. **`S5-02` (`bundles.rs:1241`):** `break` при `None` из `evt_rx` в `check_voice` (устранит 100% CPU spin).
6. **`S8-01` (`web/voice.js:1181, 1198`):** поправить селектор `#tabs button[data-tab]` — починить кнопку «Выйти».
7. **`S7-01` + `S5-06` + `S5-08` (`timers.rs`, `runtime.rs`, `budget.rs`, `clock.rs`, `auth.rs`):** корректная работа со стартовыми часами 2010→2026 (NTP): будить `timers.changed` после NTP, не сбрасывать `budget`/`night_loop` и не доверять `auth::is_fresh` при `year < 2024`, починить `drift_s` в `clock.rs`.

#### P1 — Качество речи, распознавания и диалога
8. **`S3-01` + `S3-07` (`pipeline.rs`):** хранить `peak_echo_rms` в `Candidate`, чистить `preroll` после ответа колонки.
9. **`S3-02` (`providers.rs`):** построчное UTF-8 декодирование SSE-потока (фикс битой кириллицы).
10. **`S3-05` + `S4-08` (`pipeline.rs`, `dsp.rs`, realtime):** HPF ~80 Гц + мягкий AGC-лимитер + обрезка хвостовой тишины перед STT.
11. **`S7-02` (`intents.rs`):** починить ложные срабатывания (`Ассистент, выключи свет`, `Моргенштерн`/`мор`, `вентилятор`, `включи/поставь`, `Забудь`, `по будням`, `завтра погода`).
12. **`S3-04` + `S4-04` + `S4-05` + `S5-05`:** `checking` в `edge.rs`, async-выполнение blocking-инструментов в `gemini.rs`, ожидание `session.updated` в `openai_rt.rs`, исключение двойной попытки `Primary` в `chain_slots`.

#### P2 — Ресурсы Echo Dot 2 (RAM, CPU, eMMC, стабильность аудио)
13. **`S3-06` + `S4-07` + `S5-10` + `S7-05`:** единый `reqwest::Client` в `Runtime` + потоковый парсинг OpenRouter `/models`.
14. **`S2-02`, `S2-03`, `S2-04`, `S2-05` (`edge.rs`):** починить потерю `Command::Speaker`, `MUSIC_EOS` от старого `music_loop`, гонку `ring_loop` / `volume.json` и таймаут `on_wake`.
15. **`S5-04` + `S5-08` + `S1-12`:** асинхронная запись `journal`, debounce записи `budget`, `fsync` в `StateDir::save`, перенос кэша превью в `/tmp`.
16. **`S6-02` + `S6-03` + `S6-05` + `S6-07`:** выделенная цепочка `iptables` с автоочисткой + async `Command`, `sleep_id` в `Media::set_sleep`, `setpgid` для дочерних процессов, переиспользование `SampleBuffer` и `f64`-фаза в `Noise::sample`.

#### P3 — Полировка безопасности и веб-интерфейса
17. **`S8-02` + `S8-03` + `S8-04` (`control.rs`):** проверка `Host`, лимит одновременных `/media/sound/*`, `Cache-Control: no-store` на `/api/*`, graceful shutdown для `/api/restart`, валидация `seconds`/`label` в `/api/timers`.
18. **`S8-05` + `S8-06` + `S8-07` + `S8-08` + `S8-09` (`web/*.js`):** `revokeObjectURL` в `voice.js`/`journal.js`, раздельный кэш поиска ElevenLabs, фокус manual-ввода в `picker.js`, сохранение несохранённого промпта в `settings.js`, остановка фоновых интервалов на скрытой вкладке.
