#!/bin/sh
# Режим «только колонка» на самой Echo (docs/ON-DEVICE.md). Запускать НА ECHO
# (по SSH): переключает, к какому контроллеру ходит прошивка EchoMuse.
#   edge-mode.sh on      — dotvoice edge на 127.0.0.1 + автозапуск; домашний контроллер запасным, если задан
#   edge-mode.sh off     — обратно: домашний контроллер (или поиск по mDNS), автозапуск снят
#   edge-mode.sh status
# Переменные: HOME_CONTROLLER=host:port (необязательно), EDGE_PORT=8767, DV_ROOT (для тестов).
#
# TLS: edge слушает только 127.0.0.1 без TLS. Прошивка с ca.pem ходит лишь по
# wss, поэтому on откладывает ca.pem в ca.pem.dotvoice-off, off возвращает.
# Запасной домашний контроллер тогда идёт по ws без TLS, и токен EchoMuse
# уходит в сеть открытым — задавайте HOME_CONTROLLER только в доверенной сети.
set -eu
R="${DV_ROOT:-}"
DIR="$R/data/local/etc/echomuse"
CFG="$DIR/controller.json"
CA="$DIR/ca.pem"
CA_OFF="$DIR/ca.pem.dotvoice-off"
AUTO="$R/data/local/bin/edge-autostart.sh"
EDGE_PORT="${EDGE_PORT:-8767}"

# host:port без кавычек и пробелов: строка идёт в JSON и в shell.
if [ -n "${HOME_CONTROLLER:-}" ]; then
  case "$HOME_CONTROLLER" in
    *[!A-Za-z0-9.:_-]*|*:|:*|*[!0-9]) echo "HOME_CONTROLLER должен быть host:port" >&2; exit 2 ;;
  esac
  case "$HOME_CONTROLLER" in *:*) ;; *) echo "HOME_CONTROLLER должен быть host:port" >&2; exit 2 ;; esac
fi
home_entry() {
  h="${HOME_CONTROLLER%:*}"; p="${HOME_CONTROLLER##*:}"
  printf '{"host":"%s","port":%s,"tls_port":0}' "$h" "$p"
}
write() {
  mkdir -p "$DIR"
  [ -f "$CFG.orig" ] || { [ -f "$CFG" ] && cp "$CFG" "$CFG.orig" || true; }
  printf '%s\n' "$1" > "$CFG.tmp" && mv "$CFG.tmp" "$CFG"
}
case "${1:-status}" in
  on)
    if [ -n "${HOME_CONTROLLER:-}" ]; then
      write "{\"endpoints\":[{\"host\":\"127.0.0.1\",\"port\":$EDGE_PORT,\"tls_port\":0},$(home_entry)],\"mdns\":false}"
      echo "внимание: запасной контроллер $HOME_CONTROLLER без TLS, токен EchoMuse идёт открытым" >&2
    else
      write "{\"endpoints\":[{\"host\":\"127.0.0.1\",\"port\":$EDGE_PORT,\"tls_port\":0}],\"mdns\":false}"
    fi
    if [ -f "$CA" ]; then mv "$CA" "$CA_OFF"; echo "ca.pem отложен: edge работает без TLS на 127.0.0.1"; fi
    if [ -f "$AUTO" ]; then sh "$AUTO" install; else echo "нет $AUTO: запускайте dotvoice edge вручную" >&2; fi
    echo "edge: on. Echo переподключится к dotvoice edge (обрыв связи или перезагрузка)." ;;
  off)
    if [ -n "${HOME_CONTROLLER:-}" ]; then
      write "{\"endpoints\":[$(home_entry)],\"mdns\":true}"
    elif [ -f "$CFG.orig" ]; then
      mv "$CFG.orig" "$CFG"
    else
      rm -f "$CFG"
    fi
    # Запасной контроллер записан без TLS (tls_port 0); с ca.pem прошивка
    # пошла бы только по wss и не подключилась. Поэтому ca.pem — только без него.
    if [ -n "${HOME_CONTROLLER:-}" ]; then
      [ -f "$CA_OFF" ] && echo "ca.pem оставлен в стороне: $HOME_CONTROLLER без TLS" >&2
    elif [ -f "$CA_OFF" ] && [ ! -f "$CA" ]; then mv "$CA_OFF" "$CA"; echo "ca.pem возвращён"; fi
    if [ -f "$AUTO" ]; then sh "$AUTO" remove; fi
    echo "edge: off. Echo вернётся к домашнему контроллеру." ;;
  status)
    cat "$CFG" 2>/dev/null || echo "нет $CFG: Echo ищет контроллер по mDNS"
    if [ -f "$CA" ]; then echo "ca.pem: есть (TLS)"; else echo "ca.pem: нет"; fi
    if [ -f "$AUTO" ]; then sh "$AUTO" status; fi ;;
  *) echo "использование: $0 on|off|status" >&2; exit 2 ;;
esac
