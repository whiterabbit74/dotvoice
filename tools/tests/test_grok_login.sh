#!/bin/sh
# tools/grok-login.sh without Grok: a fake dotvoice writes the session, a fake ssh
# runs the upload locally. Run: sh tools/tests/test_grok_login.sh
set -eu
HERE=$(cd "$(dirname "$0")/../.." && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
mkdir -p "$T/root" "$T/path"
fail() { echo "FAIL: $*" >&2; exit 1; }
cat > "$T/dotvoice" <<EOT
#!/bin/sh
[ "\$1 \$2" = "grok-bots --auth-file" ] && { echo "bot-1  Test Bot"; exit 0; }
[ "\$1 \$2" = "grok-login --auth-file" ] || exit 9
echo x >> "$T/logins"
umask 077; printf '%s' "\${FAKE_AUTH:-}" > "\$3"
EOT
cat > "$T/ssh" <<EOT
#!/bin/sh
while [ \$# -gt 0 ]; do case "\$1" in root@*) shift; break ;; *) shift ;; esac; done
exec sh -c "\$(printf '%s' "\$1" | sed 's#/data#$T/root/data#g')"
EOT
printf '#!/bin/sh\nexec shasum -a 256 "$@"\n' > "$T/path/sha256sum"
chmod 755 "$T/dotvoice" "$T/ssh" "$T/path/sha256sum"
export PATH="$T/path:$PATH" DV_LOCAL="$T/local" DV_SSH="$T/ssh" DV_HOST_BIN="$T/dotvoice" ECHO=echo.test
P="$HERE/tools/grok-login.sh"
L="$T/local/grok-auth.json"; R="$T/root/data/local/etc/dotvoice/grok-auth.json"

FAKE_AUTH= sh "$P" >/dev/null 2>&1 && fail "empty sign-in accepted"
export FAKE_AUTH=one
sh "$P" > "$T/out" || fail "sign-in failed"
grep -q "bot-1  Test Bot" "$T/out" || fail "no list of Bots"
[ ! -e "$R" ] || fail "uploaded without push"
: > "$T/logins"
sh "$P" push >/dev/null || fail "push failed"
[ ! -s "$T/logins" ] || fail "push signed in again"
cmp -s "$L" "$R" || fail "not uploaded"
[ "$(ls -l "$R" | cut -c1-10)" = "-rw-------" ] || fail "uploaded file is not 600"
sh "$P" push >/dev/null || fail "repeated push failed"
echo "OK: saved and uploaded (600)"

printf renewed > "$R"
sh "$P" push >/dev/null 2>&1 && fail "replaced a renewed sign-in"
[ "$(cat "$R")" = renewed ] || fail "the speaker's copy was changed"
DV_FORCE_PUSH=1 sh "$P" push >/dev/null || fail "forced push failed"
cmp -s "$L" "$R" || fail "forced push did not replace"
echo "OK: a renewed sign-in on the speaker is kept"
