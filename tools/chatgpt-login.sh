#!/bin/sh
# Sign the speaker in to ChatGPT with its own session (engines chatgpt, chatgpt_dot).
#
#   tools/chatgpt-login.sh          log in, save deploy/local/codex-auth.json (600)
#   tools/chatgpt-login.sh push     also upload it to the Echo
#
# Uses the Codex CLI login (https://github.com/openai/codex: npm i -g @openai/codex
# or brew install codex): a browser opens, you sign in to ChatGPT, Codex writes
# auth.json. The login runs in a temporary CODEX_HOME, so the speaker gets a
# session of its own. Don't copy ~/.codex/auth.json instead: the refresh token is
# single-use, and the speaker and your Codex CLI would keep logging each other out.
# dotvoice refreshes the session itself (about every 8 days); log in again only if
# the panel or `dotvoice check-config` says the session ended.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
. "$ROOT/tools/lib.sh"
OUT="$LOCAL/codex-auth.json"
DST=/data/local/etc/dotvoice/codex-auth.json

command -v codex >/dev/null || die "no codex CLI: npm i -g @openai/codex (or brew install codex)"
command -v python3 >/dev/null || die "python3 is needed"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM
echo "A browser will open: sign in to the ChatGPT account the speaker should use."
CODEX_HOME="$tmp" codex login -c 'cli_auth_credentials_store="file"'
[ -s "$tmp/auth.json" ] || die "codex login wrote no auth.json"
python3 - "$tmp/auth.json" <<'PY' || die "auth.json has no ChatGPT session (signed in with an API key?)"
import json, sys
t = json.load(open(sys.argv[1])).get("tokens") or {}
sys.exit(0 if t.get("access_token") and t.get("refresh_token") else 1)
PY
mkdir -p "$LOCAL"
umask 077
cp "$tmp/auth.json" "$OUT.tmp" && chmod 600 "$OUT.tmp" && mv "$OUT.tmp" "$OUT"
echo "saved $OUT"

[ "${1:-}" = push ] || { echo "upload it: tools/chatgpt-login.sh push (or tools/provision.sh install)"; exit 0; }
need_echo
remote "mkdir -p /data/local/etc/dotvoice && umask 077 && cat > $DST.tmp && chmod 600 $DST.tmp && { [ ! -f $DST ] || cp -p $DST $DST.prev; } && mv $DST.tmp $DST" < "$OUT" \
  || die "upload to $ECHO failed"
echo "uploaded to $ECHO:$DST: the next conversation uses it (no restart needed)"
echo "config: [chatgpt] auth_kind = \"codex\", auth_file = \"$DST\""
