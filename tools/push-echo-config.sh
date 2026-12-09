#!/bin/sh
# Upload deploy/local/dotvoice.toml to the Echo.
#   tools/push-echo-config.sh diff     show the difference with the speaker, change nothing
#   tools/push-echo-config.sh pull     copy the speaker's config into deploy/local/
#   tools/push-echo-config.sh          check it on the speaker (check-config), keep a .prev
#                                      copy, replace and restart dotvoice once nothing
#                                      plays (FORCE=1: right away)
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
. "$ROOT/tools/lib.sh"
need_echo
SRC="${DV_CONFIG:-$LOCAL/dotvoice.toml}"
DST=/data/local/etc/dotvoice.toml

case "${1:-push}" in
  diff)
    remote "cat $DST" 2>/dev/null | quiet | diff -u --label speaker --label "$SRC" - "$SRC" && echo "same"
    exit 0 ;;
  pull)
    mkdir -p "$(dirname "$SRC")"
    remote "cat $DST" 2>/dev/null | quiet > "$SRC.tmp" && mv "$SRC.tmp" "$SRC"
    echo "saved $SRC"
    exit 0 ;;
  push) ;;
  *) die "unknown: $1 (diff | pull | no argument)" ;;
esac

[ -f "$SRC" ] || die "no $SRC: tools/push-echo-config.sh pull, or tools/provision.sh init"
if remote "cat $DST" 2>/dev/null | quiet | cmp -s - "$SRC"; then
  echo "the speaker already has this config"; exit 0
fi
scp -O -q "$SRC" "root@$ECHO:$DST.new"
# Checked by the binary that runs on the speaker, with its environment (keys,
# SSL_CERT_FILE of older builds). The exit code comes from ssh, not from the
# filter: sh has no pipefail.
check="set -a; . /data/local/etc/dotvoice.env; set +a; /data/local/bin/dotvoice check-config --config $DST.new"
if out=$(remote "$check" 2>&1); then ok=1; else ok=0; fi
printf '%s\n' "$out" | quiet
if [ "$ok" = 0 ]; then
  remote "rm -f $DST.new" 2>/dev/null || true
  die "check-config failed, config not replaced"
fi

TOKEN=$(panel_token)
wait_quiet
# The edge-autostart.sh watchdog brings dotvoice back in a couple of seconds.
remote "cp $DST $DST.prev && mv $DST.new $DST && pid=\$(pidof dotvoice); [ -n \"\$pid\" ] && kill \$pid; true" 2>&1 | quiet
sleep 5
panel_status
echo "config uploaded, the previous one is $DST.prev"
