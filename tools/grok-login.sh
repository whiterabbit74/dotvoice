#!/bin/sh
# Sign the speaker in to Grok Bot with its own session (engine grok_bot).
#
#   tools/grok-login.sh          sign in, save deploy/local/grok-auth.json (600), list your Bots
#   tools/grok-login.sh push     upload it to the Echo (signs in first if there is no file)
#
# The speaker renews the session itself, and each renewal replaces the refresh
# token. So once it is uploaded the speaker's copy is the live one: don't use or
# renew the file on this computer, and an upload never replaces a copy that has
# changed on the speaker (DV_FORCE_PUSH=1 after a new sign-in does).
# Needs a dotvoice for this computer: DV_HOST_BIN, or cargo builds one.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
. "$ROOT/tools/lib.sh"
OUT="$LOCAL/grok-auth.json"
DST=/data/local/etc/dotvoice/grok-auth.json
case "${1:-}" in ""|push) ;; *) die "usage: $0 [push]" ;; esac

if [ "${1:-}" != push ] || [ ! -s "$OUT" ]; then
  mkdir -p "$LOCAL"
  host() {
    if [ -n "${DV_HOST_BIN:-}" ]; then "$DV_HOST_BIN" "$@"
    else (cd "$ROOT/dotvoice" && cargo run --locked -q -- "$@"); fi
  }
  [ -n "${DV_HOST_BIN:-}" ] || command -v cargo >/dev/null || die "Rust is needed: https://rustup.rs"
  host grok-login --auth-file "$OUT"
  [ -s "$OUT" ] || die "the sign-in saved nothing"
  echo "Your Bots (id, name):"
  host grok-bots --auth-file "$OUT" || echo "no list now: dotvoice grok-bots --auth-file $OUT"
fi
[ "${1:-}" = push ] || { echo "upload it: tools/grok-login.sh push (or tools/provision.sh install)"; exit 0; }

need_echo
want=$(shasum -a 256 "$OUT" | cut -d' ' -f1)
st=$(remote "f=$DST; [ -s \$f ] || { echo none; exit 0; }
  cur=\$(sha256sum \$f | cut -d' ' -f1)
  [ \"\$cur\" = \"\$(cat \$f.pushed 2>/dev/null)\" ] && echo same || echo changed" 2>/dev/null) || die "no SSH to $ECHO"
if [ "$st" = changed ] && [ "${DV_FORCE_PUSH:-0}" != 1 ]; then
  die "the speaker has renewed its sign-in since the upload; its copy is kept (after a new sign-in: DV_FORCE_PUSH=1)"
fi
remote "mkdir -p /data/local/etc/dotvoice && umask 077 && cat > $DST.tmp && chmod 600 $DST.tmp && mv $DST.tmp $DST && echo $want > $DST.pushed" < "$OUT" \
  || die "upload to $ECHO failed"
echo "uploaded to $ECHO:$DST"
echo "config: [grok_bot] auth_file = \"$DST\", agent_id = the id of your Bot"
