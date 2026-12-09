#!/system/bin/sh
# Автозапуск dotvoice edge на Echo (ROADMAP H7). Запускать НА ECHO.
#   edge-autostart.sh install   — метка + строка в start_server.sh + порты, и запустить сейчас
#   edge-autostart.sh remove    — убрать строку и метку, остановить dotvoice
#   edge-autostart.sh status
#   edge-autostart.sh reapply   — вернуть строку, если её стёр OTA (run делает это сам)
#   edge-autostart.sh run       — сторож: ждёт прошивку и память, держит dotvoice живым
#   edge-autostart.sh ssh       — поднять SSH (dropbear), если он установлен
#
# EchoMuse меняется одной строкой в /data/local/bin/start_server.sh (перед циклом
# запуска прошивки). Оригинал: /data/local/etc/dotvoice/start_server.sh.orig.
# Откат целиком: edge-autostart.sh remove (или вернуть .orig и перезагрузить).
# Порты для файрвола emOS: DV_FW_TCP / DV_FW_UDP в /data/local/etc/dotvoice.env
# (по умолчанию TCP 7701 — страница и API; для AirPlay: "7701 5000" и "6001:6011").
# SSH: в emOS v0.11 своего sshd нет. Если есть $BIN/dropbearmulti (tools/build-dropbear-arm.sh)
# и ключи в $ETC/dropbear/root/.ssh/authorized_keys, сторож держит dropbear на порту 22
# (только вход по ключу) и открывает порт. Поднимается раньше dotvoice и не зависит от него.
# Пути для тестов меняет DV_ROOT. Только POSIX sh: на Echo mksh или busybox ash.
set -u
R="${DV_ROOT:-}"
BIN="$R/data/local/bin"
ETC="$R/data/local/etc"
SS="${DV_START_SCRIPT:-$BIN/start_server.sh}"
DIR="$ETC/dotvoice"
MARK="$DIR/autostart"
ORIG="$DIR/start_server.sh.orig"
DV="$BIN/dotvoice"
CFG="$ETC/dotvoice.toml"
ENVF="$ETC/dotvoice.env"
LOCK="${DV_LOCK:-/tmp/dotvoice.lock}"
LOG="${DV_LOG:-/tmp/dotvoice.log}"
SELF="$BIN/edge-autostart.sh"
TAG="# dotvoice-autostart"
LINE="[ -f $MARK ] && $SELF run >/dev/null 2>&1 &  $TAG"
ANCHOR="# ── Retry loop"
SSHD="$BIN/dropbearmulti"
SSH_DIR="$ETC/dropbear"
SSH_HOME="$SSH_DIR/root"
SSH_KEY="$SSH_DIR/dropbear_ed25519_host_key"
SSH_PID="$SSH_DIR/dropbear.pid"
SSH_PORT="${DV_SSH_PORT:-22}"
MEM_MIN_KB="${DV_MEM_MIN_KB:-60000}"
WAIT_SERVER_S="${DV_WAIT_SERVER_S:-180}"
CHECK_S="${DV_CHECK_S:-30}"
# Пульс dotvoice (секунды с загрузки, раз в 10 с). Старше STALE_S — процесс завис.
HB="${DV_HEARTBEAT:-/tmp/dotvoice.alive}"
STALE_S="${DV_STALE_S:-60}"
UPTIME="${DV_UPTIME:-/proc/uptime}"

say() { echo "edge-autostart: $*"; }
# Сон, который прерывается сигналом (trap срабатывает сразу, а не после sleep).
nap() { sleep "$1" & wait $!; }
log() { echo "$(date '+%Y-%m-%d %H:%M:%S') $*" >> "$LOG"; }

# Вставить строку перед циклом запуска (или после shebang, если якоря нет).
reapply() {
  [ -f "$SS" ] || { say "нет $SS"; return 1; }
  grep -qF "$TAG" "$SS" && return 0
  mkdir -p "$DIR"
  [ -f "$ORIG" ] || cp "$SS" "$ORIG"
  tmp="$SS.dv.$$"
  if grep -qF "$ANCHOR" "$SS"; then
    awk -v line="$LINE" -v anchor="$ANCHOR" 'index($0, anchor) == 1 && !done { print line; done = 1 } { print }' "$SS" > "$tmp"
  else
    awk -v line="$LINE" 'NR == 2 { print line } { print }' "$SS" > "$tmp"
  fi
  # Проверка перед заменой: строка на месте, синтаксис цел.
  if grep -qF "$TAG" "$tmp" && sh -n "$tmp" 2>/dev/null; then
    chmod 755 "$tmp"
    mv "$tmp" "$SS"   # новый inode: работающий shell дочитает старый файл
    say "строка автозапуска добавлена в $SS"
  else
    rm -f "$tmp"
    say "не смог безопасно изменить $SS, файл не тронут"
    return 1
  fi
}

strip_line() {
  [ -f "$SS" ] && grep -qF "$TAG" "$SS" || return 0
  tmp="$SS.dv.$$"
  grep -vF "$TAG" "$SS" > "$tmp" && chmod 755 "$tmp" && mv "$tmp" "$SS"
  say "строка автозапуска убрана из $SS"
}

fw_ports() {
  TCP="7701"; UDP=""
  if [ -f "$ENVF" ]; then
    t=$(sed -n 's/^DV_FW_TCP=["]*\([^"]*\)["]*$/\1/p' "$ENVF" | tail -n 1)
    u=$(sed -n 's/^DV_FW_UDP=["]*\([^"]*\)["]*$/\1/p' "$ENVF" | tail -n 1)
    [ -n "$t" ] && TCP="$t"
    [ -n "$u" ] && UDP="$u"
  fi
  ssh_ready && TCP="$TCP $SSH_PORT"
  return 0
}

# SSH установлен и есть кому входить.
ssh_ready() {
  [ -x "$SSHD" ] && [ -s "$SSH_HOME/.ssh/authorized_keys" ]
}

# Поднять dropbear, если не запущен. Корень emOS в памяти и без /etc/passwd:
# запись root (домашняя папка с ключами на /data) создаётся при каждой загрузке.
ssh_up() {
  ssh_ready || return 0
  # pid-файл на /data переживает перезагрузку, а ранние pid повторяются:
  # живой процесс с тем же номером — ещё не dropbear.
  if [ -f "$SSH_PID" ] && read -r p < "$SSH_PID" 2>/dev/null && kill -0 "$p" 2>/dev/null \
    && { [ ! -r "/proc/$p/cmdline" ] || grep -q dropbear "/proc/$p/cmdline" 2>/dev/null; }; then
    return 0
  fi
  mkdir -p "$R/etc"
  grep -q '^root:' "$R/etc/passwd" 2>/dev/null \
    || echo "root:x:0:0:root:$SSH_HOME:/system/bin/sh" >> "$R/etc/passwd"
  grep -qx /system/bin/sh "$R/etc/shells" 2>/dev/null || echo /system/bin/sh >> "$R/etc/shells"
  chmod 700 "$SSH_HOME" "$SSH_HOME/.ssh"
  chmod 600 "$SSH_HOME/.ssh/authorized_keys"
  for n in dropbear dropbearkey scp; do
    [ -e "$BIN/$n" ] || ln -s dropbearmulti "$BIN/$n"
  done
  if [ ! -s "$SSH_KEY" ]; then
    "$BIN/dropbearkey" -t ed25519 -f "$SSH_KEY" >/dev/null 2>&1 || { log "ssh: не создал ключ хоста"; return 1; }
  fi
  chmod 600 "$SSH_KEY"
  # -s: без паролей, только ключ. -j -k: без проброса портов. -K 60: keepalive.
  # Журнал входов идёт в $LOG (сборка без syslog пишет в stderr).
  "$BIN/dropbear" -r "$SSH_KEY" -p "$SSH_PORT" -s -j -k -K 60 -P "$SSH_PID" >> "$LOG" 2>&1 \
    && log "ssh: dropbear на порту $SSH_PORT" || log "ssh: dropbear не запустился"
}

# На emOS v0.11 интерфейс lo при старте в состоянии DOWN и без 127.0.0.1.
lo_up() {
  command -v ip >/dev/null 2>&1 || return 0
  ip addr show dev lo 2>/dev/null | grep -q "127.0.0.1/" || ip addr add 127.0.0.1/8 dev lo 2>/dev/null
  ip link set lo up 2>/dev/null
}

# Идемпотентно открыть порты. net в emOS сбрасывает INPUT при перезапуске,
# поэтому run повторяет это каждые CHECK_S секунд.
fw_open() {
  lo_up
  fw_ports
  for T in iptables ip6tables; do
    command -v "$T" >/dev/null 2>&1 || continue
    for p in $TCP; do
      $T -C INPUT -p tcp --dport "$p" -j ACCEPT 2>/dev/null || $T -I INPUT -p tcp --dport "$p" -j ACCEPT 2>/dev/null
    done
    for p in $UDP; do
      $T -C INPUT -p udp --dport "$p" -j ACCEPT 2>/dev/null || $T -I INPUT -p udp --dport "$p" -j ACCEPT 2>/dev/null
    done
  done
}

fw_close() {
  fw_ports
  for T in iptables ip6tables; do
    command -v "$T" >/dev/null 2>&1 || continue
    # Порт SSH оставляем: remove по SSH не должен отрезать сам себя.
    for p in $TCP; do
      ssh_ready && [ "$p" = "$SSH_PORT" ] && continue
      $T -D INPUT -p tcp --dport "$p" -j ACCEPT 2>/dev/null
    done
    for p in $UDP; do $T -D INPUT -p udp --dport "$p" -j ACCEPT 2>/dev/null; done
  done
}

running_pid() {
  [ -f "$LOCK/pid" ] || return 1
  read -r p < "$LOCK/pid" 2>/dev/null || return 1
  kill -0 "$p" 2>/dev/null && echo "$p"
}

mem_kb() {
  while read -r k v _; do
    [ "$k" = "MemAvailable:" ] && { echo "$v"; return; }
  done < /proc/meminfo
  echo 0
}

server_up() {
  [ "${DV_WAIT_SERVER_S:-180}" = 0 ] && return 0
  ps 2>/dev/null | grep -v grep | grep -q "/data/local/bin/server"
}

# Пульс есть и не обновлялся дольше STALE_S. Нет файла — не судим
# (старый бинарник без пульса или ещё стартует).
stale() {
  [ -f "$HB" ] || return 1
  read -r beat < "$HB" 2>/dev/null || return 1
  read -r up _ < "$UPTIME" || return 1
  up=${up%.*}
  case "$beat" in ''|*[!0-9]*) return 1 ;; esac
  [ $((up - beat)) -gt "$STALE_S" ]
}

trim_log() {
  s=$(wc -c < "$LOG" 2>/dev/null || echo 0)
  if [ "${s:-0}" -gt 1048576 ]; then
    tail -c 262144 "$LOG" > "$LOG.1" 2>/dev/null
    : > "$LOG"
  fi
}

run() {
  # Один экземпляр: mkdir атомарен и есть везде.
  if ! mkdir "$LOCK" 2>/dev/null; then
    if running_pid >/dev/null; then exit 0; fi
    rm -rf "$LOCK"
    mkdir "$LOCK" 2>/dev/null || exit 0
  fi
  echo $$ > "$LOCK/pid"
  child=""
  trap '[ -n "$child" ] && kill "$child" 2>/dev/null; rm -rf "$LOCK"; exit 0' TERM INT
  trap 'rm -rf "$LOCK"' EXIT
  # SSH первым: вход на колонку нужен, даже если прошивка или dotvoice не поднялись.
  fw_open
  ssh_up
  i=0
  while ! server_up && [ $i -lt "$WAIT_SERVER_S" ]; do nap 2; i=$((i + 2)); done
  backoff=2
  while [ -f "$MARK" ]; do
    i=0
    while [ "$(mem_kb)" -lt "$MEM_MIN_KB" ] && [ $i -lt 60 ]; do nap 5; i=$((i + 5)); done
    [ $i -ge 60 ] && log "мало памяти: $(mem_kb) кБ, запускаю всё равно"
    reapply >/dev/null 2>&1
    fw_open
    ssh_up
    trim_log
    started=$(date +%s)
    rm -f "$HB"
    (
      export DOTVOICE_ENV_FILE="$ENVF"
      export DOTVOICE_HEARTBEAT="$HB"
      if [ -f "$ENVF" ]; then set -a; . "$ENVF"; set +a; fi
      exec "$DV" edge --config "$CFG"
    ) >> "$LOG" 2>&1 &
    child=$!
    log "dotvoice edge pid=$child"
    while kill -0 "$child" 2>/dev/null; do
      # Шагами по секунде: выход dotvoice замечаем сразу, а не через CHECK_S
      # (иначе после kill колонка молчала до 30 с).
      n=0
      while [ $n -lt "$CHECK_S" ] && kill -0 "$child" 2>/dev/null; do nap 1; n=$((n + 1)); done
      kill -0 "$child" 2>/dev/null || break
      [ -f "$MARK" ] || { kill "$child" 2>/dev/null; break; }
      if stale; then
        log "dotvoice не отвечает (пульс старше ${STALE_S} с), перезапуск"
        kill "$child" 2>/dev/null
        n=0
        while [ $n -lt 5 ] && kill -0 "$child" 2>/dev/null; do nap 1; n=$((n + 1)); done
        kill -9 "$child" 2>/dev/null
        break
      fi
      reapply >/dev/null 2>&1
      fw_open
      ssh_up
      trim_log
    done
    wait "$child" 2>/dev/null
    rc=$?
    child=""
    [ -f "$MARK" ] || break
    if [ $(( $(date +%s) - started )) -ge 60 ]; then backoff=2; else
      backoff=$((backoff * 2)); [ $backoff -gt 60 ] && backoff=60
    fi
    log "dotvoice вышел rc=$rc, перезапуск через ${backoff} с"
    nap "$backoff"
  done
  log "метка снята, сторож вышел"
}

install() {
  [ -x "$DV" ] || { say "нет $DV (скопируй бинарник и chmod 755)"; exit 1; }
  [ -f "$CFG" ] || { say "нет $CFG"; exit 1; }
  [ -f "$SELF" ] || say "внимание: строка вызывает $SELF — скопируй этот скрипт туда"
  mkdir -p "$DIR"
  : > "$MARK"
  reapply || exit 1
  fw_open
  if [ "${DV_NO_START:-0}" != 1 ] && ! running_pid >/dev/null; then
    nohup sh "$0" run >/dev/null 2>&1 &
    say "dotvoice запущен, лог $LOG"
  fi
  say "готово: после перезагрузки стартует сам"
}

remove() {
  rm -f "$MARK"
  strip_line
  p=$(running_pid) && kill "$p" 2>/dev/null && say "сторож остановлен"
  fw_close
  say "автозапуск выключен; оригинал скрипта: $ORIG"
}

status() {
  [ -f "$MARK" ] && echo "метка: есть" || echo "метка: нет"
  grep -qF "$TAG" "$SS" 2>/dev/null && echo "строка: есть" || echo "строка: нет"
  p=$(running_pid) && echo "сторож: pid $p" || echo "сторож: не запущен"
  fw_ports
  if command -v iptables >/dev/null 2>&1; then
    for p in $TCP; do
      iptables -C INPUT -p tcp --dport "$p" -j ACCEPT 2>/dev/null && echo "порт tcp $p: открыт" || echo "порт tcp $p: закрыт"
    done
  fi
  echo "свободно памяти: $(mem_kb) кБ"
  if ssh_ready; then
    if [ -f "$SSH_PID" ] && read -r p < "$SSH_PID" 2>/dev/null && kill -0 "$p" 2>/dev/null; then
      echo "ssh: dropbear pid $p, порт $SSH_PORT"
    else
      echo "ssh: установлен, не запущен"
    fi
  else
    echo "ssh: не установлен"
  fi
  [ -f "$LOG" ] && tail -n 5 "$LOG"
  return 0
}

case "${1:-status}" in
  install) install ;;
  remove) remove ;;
  status) status ;;
  reapply) reapply ;;
  run) run ;;
  ssh) fw_open; ssh_up ;;
  *) echo "использование: $0 install|remove|status|reapply|run|ssh" >&2; exit 2 ;;
esac
