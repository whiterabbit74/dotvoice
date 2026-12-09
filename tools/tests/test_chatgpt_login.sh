#!/bin/sh
# tools/chatgpt-login.sh without ChatGPT: a fake codex writes auth.json into
# CODEX_HOME, a fake ssh runs the upload locally. Run: sh tools/tests/test_chatgpt_login.sh
set -eu
HERE=$(cd "$(dirname "$0")/../.." && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
mkdir -p "$T/path" "$T/root"
fail() { echo "FAIL: $*" >&2; exit 1; }

cat > "$T/path/codex" <<EOT
#!/bin/sh
echo "\$CODEX_HOME" > "$T/codex_home"
[ "\$*" = 'login -c cli_auth_credentials_store="file"' ] || { echo "args: \$*" >&2; exit 9; }
printf '%s' "\${FAKE_AUTH:-}" > "\$CODEX_HOME/auth.json"
EOT
cat > "$T/ssh" <<EOT
#!/bin/sh
while [ \$# -gt 0 ]; do case "\$1" in root@*) shift; break ;; *) shift ;; esac; done
exec sh -c "\$(printf '%s' "\$1" | sed 's#/data#$T/root/data#g')"
EOT
chmod 755 "$T/path/codex" "$T/ssh"
export PATH="$T/path:$PATH" DV_LOCAL="$T/local" DV_SSH="$T/ssh" ECHO=echo.test
P="$HERE/tools/chatgpt-login.sh"

FAKE_AUTH='{"OPENAI_API_KEY":"sk-x","tokens":null}' sh "$P" >/dev/null 2>&1 && fail "API-key login accepted"
[ ! -e "$T/local/codex-auth.json" ] || fail "file saved for an API-key login"
[ ! -e "$(cat "$T/codex_home")" ] || fail "temporary CODEX_HOME left behind"
echo "OK: API-key login refused, nothing saved"

FAKE_AUTH='{"tokens":{"access_token":"a","refresh_token":"r","id_token":"i"}}' sh "$P" push >/dev/null || fail "login failed"
[ "$(ls -l "$T/local/codex-auth.json" | cut -c1-10)" = "-rw-------" ] || fail "saved file is not 600"
cmp -s "$T/local/codex-auth.json" "$T/root/data/local/etc/dotvoice/codex-auth.json" || fail "not uploaded"
[ "$(ls -l "$T/root/data/local/etc/dotvoice/codex-auth.json" | cut -c1-10)" = "-rw-------" ] || fail "uploaded file is not 600"
[ "$(cat "$T/codex_home")" != "$HOME/.codex" ] || fail "used the real ~/.codex"
echo "OK: own session saved (600) and uploaded (600)"
