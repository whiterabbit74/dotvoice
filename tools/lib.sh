# Shared by the scripts that talk to the Echo from this computer.
# Source it after setting ROOT:  ROOT=$(cd "$(dirname "$0")/.." && pwd); . "$ROOT/tools/lib.sh"
#
# Your own files live in deploy/local/ (git ignores it):
#   echo.env          ECHO=<speaker IP>, written by tools/bootstrap-ssh.py
#   dotvoice.toml     the speaker's config (tools/provision.sh init makes it)
#   dotvoice.env      keys, mode 600
#   codex-auth.json   ChatGPT session (tools/chatgpt-login.sh)
#   grok-auth.json    Grok Bot sign-in (tools/grok-login.sh)
# ECHO in the environment wins over echo.env.

LOCAL="${DV_LOCAL:-$ROOT/deploy/local}"
# Read, not sourced: echo.env is data.
[ -n "${ECHO:-}" ] || ECHO=$(sed -n 's/^ECHO=["]*\([^"]*\)["]*$/\1/p' "$LOCAL/echo.env" 2>/dev/null | tail -n 1)
SSH="${DV_SSH:-ssh -o ConnectTimeout=10 -o StrictHostKeyChecking=accept-new}"

die() { echo "error: $*" >&2; exit 1; }

need_echo() {
  [ -n "${ECHO:-}" ] || die "speaker address unknown: run tools/bootstrap-ssh.py once, or put ECHO=<IP> in $LOCAL/echo.env"
  case "$ECHO" in *[!A-Za-z0-9.:_-]*) die "ECHO=$ECHO is not a host name or IP" ;; esac
}

remote() { $SSH "root@$ECHO" "$1"; }

# Bionic's linker warns on every static binary run over SSH; drop that line.
quiet() { grep -v bionic || true; }

panel_token() {
  remote 'grep "^DOTVOICE_CONTROL_TOKEN=" /data/local/etc/dotvoice.env 2>/dev/null | cut -d= -f2-' 2>/dev/null | tr -d '"\r'
}

# Title of what the speaker plays now, empty when silent, "?" when the panel doesn't answer.
playing() {
  curl -s -m 10 -H "Authorization: Bearer ${TOKEN:-}" "http://$ECHO:7701/api/media" |
    python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["now"]["title"] if d.get("now") else "")' 2>/dev/null ||
    echo "?"
}

# Restarting dotvoice cuts radio, AirPlay and sleep sounds: wait for silence,
# checking once a minute up to WAIT_MIN minutes. FORCE=1 skips the wait.
wait_quiet() {
  [ "${FORCE:-0}" = 1 ] && return 0
  n=0
  while p=$(playing); [ -n "$p" ]; do
    n=$((n + 1))
    [ "$n" -gt "${WAIT_MIN:-600}" ] && die "the speaker never went quiet ($p)"
    [ "$n" = 1 ] && echo "playing \"$p\": waiting for silence (checking once a minute, FORCE=1 to skip)"
    sleep 60
  done
}

panel_status() {
  curl -s -m 10 -o /dev/null -w "panel: HTTP %{http_code}\n" -H "Authorization: Bearer ${TOKEN:-}" "http://$ECHO:7701/api/status" || true
}
