# 04. Медиа: радио, звуки, подкасты, Spotify, AirPlay; громкость и выравнивание

Файлы: `dotvoice/src/media.rs`, `radio.rs`, `spotify.rs`, `airplay.rs`, `volume.rs`, `loudness.rs`, `tools/pulse-fifo-shim/libpulse.c` (шим смотрели CBH-11 и S1-01..07, здесь не повторяем).

## Псевдокод

```
Media.start(src, kind, title, minutes):
  minutes → set_sleep (общий таймер сна: sleep_until + задача, abort старой)
  abort прошлой задачи; run_id += 1; now = {kind, title}
  edge (local): канал QUEUE → i.rx (заберёт edge по run_id)
    задача: produce(src) → канал 4 → fader → канал → edge.music_loop
      produce: Sound → генератор шума; Url → HTTP → spawn_blocking декодер (symphonia);
               radio → produce_url в цикле переподключений; Live (AirPlay/Spotify fifo)
      fader: Leveler(MUSIC, поправка из loudness.json, кроме звуков сна и AirPlay)
             запомнить поправку раз в 5 мин и в конце; sleep_gain (затухание fade_s);
             через 3 с после срабатывания таймера сна — конец
    конец задачи → finished(run_id) → stop, если run_id всё ещё наш
  событие Media{play, run_id} → edge

produce_radio: loop
  produce_url(...) (connect 10 с, нет байт 30 с = обрыв; ICY-метаданные → set_track)
  канал закрыт / дедлайн → выход
  прожил > 60 с → станция «играла», счётчики сброшены
  играла: повторять до 10 мин подряд обрывов, пауза 2·n с (≤ 30 с)
  не играла (мёртвая ссылка): 5 попыток

Media.stop: now=None; run_id += 1; abort задачи; событие Media{play:false}
Runtime.stop_playback: пауза Spotify (если играет он) + cancel_sleep + stop

run_fifo (AirPlay / Spotify):
  ensure_fifo (0600, если писателя запускаем сами); supervise_child (backoff 2..60 с,
    PR_SET_PDEATHSIG, Spotify: строки → ZeroConf-порт → iptables в blocking pool, тик 30 с)
  поток-читатель: open(O_NONBLOCK|O_NOFOLLOW), poll 300 мс → Tick | Data; EOF → переоткрыть
  Data: Session gate (Muted/Start/Play) → play_live → PcmIn(44,1 кГц стерео → 48 кГц моно) → try_send
  Tick: тишина idle_s → конец потока

volume: шкала 0..1 → дБ (кусочно-линейно, как AOSP) → уровень Echo 0..127 (0,5 дБ/ступень)
  ButtonTracker: прыжок EchoMuse на 57 снизу распознаётся по следующему нажатию
```

## Находки

| ID | Серьёзность | Где | Суть | Статус |
|---|---|---|---|---|
| PS-04-1 | Средняя | `media.rs:1212-1241` (было) | Радио сдавалось после ~5 обрывов за ~30 с: перезагрузка роутера или минута без Wi-Fi ночью выключала радио насовсем. | исправлено, коммит cd30520: играющая станция переподключается до 10 мин (пауза ≤ 30 с), мёртвая ссылка по-прежнему 5 попыток; тест `radio_retries_through_short_outage` |
| PS-04-2 | Средняя | `spotify.rs:863-890`, вызовы из `on_line`/`on_tick` | `iptables -w` (fork+exec, ждёт замок xtables, который каждые 30 с берёт и сторож) вызывался синхронно в задаче tokio. На Echo 1–2 рабочих потока, на них же такт звука 21 мс: возможные щелчки голоса и музыки. | исправлено, коммит a877058 (`spawn_blocking`) |
| PS-04-3 | Низкая | `media.rs:918` (было) | Поправка громкости источника писалась в `loudness.json` с fsync каждые 30 с всё время, пока играет музыка: ~1000 записей на eMMC за ночь радио. | исправлено, коммит c2ebf2f (раз в 5 мин) |
| PS-04-4 | Низкая | `media.rs:877-1000` | При `stop()` задача абортится, и последняя `save(l)` в конце fader не выполняется: короткое прослушивание станции (< 5 мин) поправку не запоминает. | см. FINDINGS.md |
| PS-04-5 | Низкая | `media.rs:597-604`, `runtime.rs:164-176` | Поток кончился сам (`finished` → `stop`), а таймер сна остаётся взведённым: следующее включённое потом через N минут выключится «само». Таймер снимает только `stop_playback`. | см. FINDINGS.md |
| PS-04-6 | Низкая | `airplay.rs:440-447` | AirPlay/Spotify: при полном канале Media кадры молча выбрасываются (`try_send`), без счётчика в логе. Расхождение часов отправителя и Echo даёт редкие пропуски, которые не видно в диагностике. | см. FINDINGS.md |

Уже в прошлых аудитах: S6-03..07 (гонка таймера сна, AirPlay, Spotify), CBH-03 (SSRF радио), S2-03 (EOS старой музыки).
