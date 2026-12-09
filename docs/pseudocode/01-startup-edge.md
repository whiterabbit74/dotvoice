# 01. Запуск, сторож, edge-протокол

Файлы: `tools/edge-autostart.sh`, `dotvoice/src/main.rs`, `runtime.rs` (start, night_loop, timer_led_loop), `edge.rs`, `pacer.rs`.

## Псевдокод

```
start_server.sh (прошивка EchoMuse, строка от нас):
  if exists MARK: edge-autostart.sh run &

edge-autostart run:
  mkdir LOCK или выйти (если pid в LOCK жив)
  fw_open (iptables -I для 7701 [+5000, 6001:6011, 22]); ssh_up (dropbear, если есть ключи)
  ждать процесс /data/local/bin/server до 180 с
  while MARK:
    ждать MemAvailable >= 60 МБ до 60 с
    reapply строки в start_server.sh; fw_open; ssh_up; trim_log (>1 МБ → хвост 256 КБ)
    (source dotvoice.env; exec dotvoice edge --config) >> /tmp/dotvoice.log &
    while child жив: раз в 1 с kill -0; раз в 30 с reapply/fw_open/ssh_up/trim_log
    rc = wait; backoff 2..60 с (сброс, если прожил >= 60 с)

dotvoice edge (main.rs):
  clock = Clock(ntp_servers, can_step=true, auto_sync из state.json)
  если auto_sync: sync_now() с таймаутом 10 с  (TLS нужны верные часы)
  Engine::from_config(cfg)?                      (ошибка движка = выход процесса, S1-04)
  rt = Runtime::new_with_clock → загрузка state.json, timers.json, bundles.json …
  rt.start(): spawn clock.run, timers.run, night_loop, timer_led_loop, sysmon.run,
              SIGTERM→sysmon.save_on_exit+exit(0), mcp.refresh_all (+15 с, +60 с)
  spawn airplay::run, spotify::run, control::serve  (ошибка = лог, без повтора, S1-13)
  edge::serve: bind [edge] listen; volume = volume.json или 0.5
    spawn: for ev in rt.events (broadcast 64; Lagged → пропустить): on_event(ev)
    accept_lan → ws: /control → control(), /data → data()

control(ws):  (один читатель; все обработчики ждутся по очереди)
  writer: из канала в сокет, ping 20 с, запись ≤ 10 с
  loop read (молчание 60 с = мёртв):
    register → ack, config (startupVolume = наша громкость, owwThreshold …)
    oww_wake(session) → on_wake
    button(down/up) → on_button
    listen_state → local_wake = (state=="local"); если /data готова и нет звонка: mic_start
    listen_end → если звонок ещё на сессии 0x07: перейти на поток 0x01 (mic_stop, mic_start lock_mic)
    volume_state(level) → on_volume_state
  при выходе: если этот сокет ещё текущий — control_tx=None, hangup

on_wake(session):
  ringing = stop_ring(); clear_missed()
  if ringing or mode=off or (ночь и ignore_wake): listen_close; led off; return
  до 4 с ждать, пока кладётся прошлый звонок            (блокирует чтение /control, S2-05)
  if звонок идёт: listen_close; cmd Interrupt; return
  start_call(session)

on_button(up): stop_ring или clear_missed → return; звонок → hangup;
  короткое при музыке → stop_playback; иначе mode on → start_call(None)

start_call:
  dev.call = ActiveCall{session, mic_tx, cmd_tx, stop_tx, trim=WakeTrim если сессия}
  duck(on); listen_ack(session) или mic_stop+mic_start(lock_mic); led синий
  engine::spawn(params)
  spawn цикл звонка:
    select:
      stop → "stopped"
      spk_rx(pcm) → leveler → pacer.feed
      evt: Interrupt → pacer.clear+speaker_flush; End → ending; FollowUp/Turn → окно
      tick 21 мс: отправить pacer::due(...) периодов (0x02), эхо-метр,
                  Command::Speaker{busy, echo_rms} через try_send (S2-02)
                  конец: ending доиграл | max_call | тишина > окна продолжения
      led_refresh 20 с
    EOS; запомнить уровень голоса; stop_tx=true; ждать движок ≤ 3 с; finish_call

data(ws):
  identify → data_identified; если local_wake и нет звонка: mic_start
  0x01 [0x04|0x05] (конец хода lock_mic) → если звонок на потоке: mic_stop+mic_start
  0x01 PCM → закрыть сессию 0x07 (listen_close) → PCM
  0x07 PCM своей сессии → PCM
  PCM: last_voice, эхо-метр, beam_lock при первом громком кадре, WakeTrim, mic_tx.try_send

on_event:
  VolumeLimit (ночь/утро) → подвинуть громкость в границы, set_level, сохранить
  Volume (голос/страница) → volume = level | volume+0.1*step; set_level; сохранить
  Ring → spawn ring_loop
  Led → если нет звонка/будильника: led_anim
  Media(play, run_id) → music_run = run_id; flush старого; duck при звонке; spawn music_loop

ring_loop(volume, tone, preview):
  до 10 мин ждать конца звонка (ring ещё не выставлен)
  ring = новый watch (старый звонок гасится); duck; громкость будильника (ring_restore)
  led красный (не preview); пищать до кнопки/слова или 60 с (preview 6 с)
  если нас сменили — выйти не трогая; иначе EOS, вернуть громкость, unduck,
  не погасили → missed=true + оранжевое кольцо; иначе led off

music_loop(run_id): пока music_run == run_id: кормить pacer ≤ 30 периодов вперёд,
  слать 0x04 (или 0x02 на старой прошивке; там при звонке/будильнике media.stop); EOS
```

## Находки

| ID | Серьёзность | Где | Суть | Статус |
|---|---|---|---|---|
| PS-01-1 | Средняя | `edge.rs:794-880`, `edge.rs:1124-1129` | Будильник срабатывает, пока Echo не подключена (перезапуск прошивки, обрыв Wi-Fi): `ring_loop` 60 с «пищит» в `data_tx = None`, `missed` ставится, но кольцо тоже уходит в никуда; после `register` оранжевое кольцо не восстанавливается. Будильник пропадает молча. | исправлено, коммит 84b31d4: ring_loop ждёт /control и /data до 2 мин, `on_register` возвращает оранжевое кольцо (тест `alarm_waits_for_echo_data_plane`) |
| PS-01-2 | Низкая | `edge.rs:796-802` | Пока идёт разговор, будильник ждёт до 10 мин, а `ring` ещё не выставлен: кнопка и слово его не гасят, а каждое новое «Джарвис» продлевает ожидание. | см. FINDINGS.md |
| PS-01-3 | Низкая | `edge.rs:663-682`, `861-865` | Громкость, выставленная во время звонка будильника (страница/HA), затирается `ring_restore` после него. | см. FINDINGS.md |
| PS-01-4 | Средняя | `tools/edge-autostart.sh:223-234` | Сторож видит только смерть процесса. Зависший dotvoice (взаимная блокировка, застрявший runtime) живёт вечно: колонка молчит до ручного рестарта. Нужен признак жизни (файл-пульс в /tmp от задачи tokio, сторож проверяет его возраст). | см. FINDINGS.md |
| PS-01-5 | Низкая | `pacer.rs:101-105` + аппаратные часы | Помимо округления `PERIOD` (S2-09) темп считается по системным часам CPU, а Echo играет по часам кодека; у этой колонки расхождение ~150 ppm (`[mic] clock … capture fast`). За ночь звуков для сна это секунды: запас 1,3 с кончится или переполнится. Обратной связи об уровне буфера Echo нет. | см. FINDINGS.md |
| PS-01-7 | Средняя | `edge.rs:836-845`, `runtime.rs:308-312` | Громкость будильника задаётся только в `[night] alarm_volume` и только при включённой ночи. На колонке `[night]` нет: будильник звенит на текущей громкости, а она сейчас 0,16 (≈ −43 дБ; «громкость 1» на ночь = −48 дБ). Ежедневный будильник 10:00 почти не слышен. | исправлено, коммит ef8fd31: без своей громкости звонок не тише 0,4 (≈ −29 дБ), потом громкость возвращается (тест `alarm_not_quieter_than_floor`) |
| PS-01-6 | Низкая | `runtime.rs:368-375` | `dedup()` по несортированному списку: две колонки с таймерами вперемешку дают повторные вспышки. На одной колонке безвредно. | принято |
