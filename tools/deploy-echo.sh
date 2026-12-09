#!/bin/sh
# Upload a dotvoice binary to the Echo and restart it once the speaker is quiet.
# A restart cuts radio, AirPlay and sleep sounds, so the script waits until
# /api/media shows "now": null (checked once a minute, up to WAIT_MIN minutes).
#   tools/deploy-echo.sh [binary]        default bin/dotvoice-armv7
#   FORCE=1 tools/deploy-echo.sh         don't wait for silence
# Needs ssh root@ECHO (tools/bootstrap-ssh.py). The old binary stays as dotvoice.prev.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
. "$ROOT/tools/lib.sh"
need_echo
BIN=${1:-$ROOT/bin/dotvoice-armv7}
[ -f "$BIN" ] || die "no $BIN (tools/fetch-release.sh or tools/build-release.sh)"

TOKEN=$(panel_token)
wait_quiet
want=$(shasum -a 256 "$BIN" | cut -d' ' -f1)
scp -O -q "$BIN" "root@$ECHO:/data/local/bin/dotvoice.new"
got=$(remote 'sha256sum /data/local/bin/dotvoice.new' 2>/dev/null | cut -d' ' -f1)
[ "$want" = "$got" ] || die "sha256 mismatch after upload: $got"
# Once more right before the restart: something may have started while copying.
if [ "${FORCE:-0}" != 1 ] && [ -n "$(playing)" ]; then
  die "something started playing while copying: restart postponed, run again"
fi
remote 'cd /data/local/bin && chmod 755 dotvoice.new && cp dotvoice dotvoice.prev && mv dotvoice.new dotvoice &&
  pid=$(pidof dotvoice); [ -n "$pid" ] && kill $pid; sleep 4; pidof dotvoice' 2>&1 | quiet
sleep 2
panel_status
echo "deployed: $want ($(remote '/data/local/bin/dotvoice --version' 2>/dev/null | quiet))"
