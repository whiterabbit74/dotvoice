#!/bin/sh
# tools/provision.sh without an Echo: a fake ssh runs the commands locally, the
# paths /data, /tmp/dotvoice*, /proc/* go to the test folder (so the test runs the
# same on Linux and macOS, which has no /proc).
# Run: sh tools/tests/test_provision.sh
set -eu
HERE=$(cd "$(dirname "$0")/../.." && pwd)
T=$(mktemp -d)
R="$T/root"
cleanup() {
  p=$(cat "$R/tmp/dotvoice.lock/pid" 2>/dev/null || true)
  [ -n "$p" ] && kill "$p" 2>/dev/null || true
  rm -rf "$T"
}
trap cleanup EXIT
mkdir -p "$R/data/local/bin" "$R/data/local/share/echomuse/oww" "$R/tmp" "$R/proc/net" "$T/path" "$T/kit/bin" "$T/local/wake"

# Fake Echo.
printf '#!/system/bin/sh\n# ── Retry loop\nwhile true; do sleep 1; done\n' > "$R/data/local/bin/start_server.sh"
printf 'MemAvailable:     250000 kB\n' > "$R/proc/meminfo"
printf '  sl  local_address rem_address   st\n' > "$R/proc/net/tcp"
printf '#!/bin/sh\necho armv7l\n' > "$T/path/uname"
chmod 755 "$T/path/uname"

# Fake ssh: everything after root@HOST is the command; paths go to the test folder.
cat > "$T/ssh" <<EOT
#!/bin/sh
while [ \$# -gt 0 ]; do case "\$1" in root@*) shift; break ;; *) shift ;; esac; done
cmd=\$(printf '%s' "\$1" | sed -e 's#/data\([/ ]\)#$R/data\1#g' -e 's#/tmp/dotvoice#$R/tmp/dotvoice#g' -e 's#/proc/meminfo#$R/proc/meminfo#g' -e 's#/proc/net/#$R/proc/net/#g' -e 's#/proc/\[0-9\]#$R/proc/[0-9]#g')
export PATH="$T/path:\$PATH" DV_ROOT="$R" DV_LOCK="$R/tmp/dotvoice.lock" DV_LOG="$R/tmp/dotvoice.log" DV_WAIT_SERVER_S=0 DV_MEM_MIN_KB=0 DV_CHECK_S=1
exec sh -c "\$cmd"
EOT
chmod 755 "$T/ssh"

# Files to upload: a fake dotvoice "listens" on 8767 and logs the registration.
cat > "$T/kit/bin/dotvoice-armv7" <<EOT
#!/bin/sh
case "\$1" in
  --version) echo "dotvoice 0.1.0" ;;
  check-config) grep -q '^engine' "\$3" || { echo "Error: разбор конфига: missing field engine" >&2; exit 1; } ;;
  edge) mkdir -p "$R/proc/\$\$"; printf '%s\0' "\$0" "\$@" > "$R/proc/\$\$/cmdline"
        printf '   0: 0100007F:223F 00000000:0000 0A\n' >> "$R/proc/net/tcp"
        echo "2026-12-05T10:00:00Z  INFO dotvoice::edge: edge: Echo зарегистрировалась"
        sleep 30 ;;
esac
EOT
chmod 755 "$T/kit/bin/dotvoice-armv7"
(cd "$T/kit/bin" && sha256sum dotvoice-armv7 > dotvoice-armv7.sha256)
echo 'engine = "mock"' > "$T/local/dotvoice.toml"
printf 'OPENAI_API_KEY=sk-test\n' > "$T/local/dotvoice.env"
chmod 600 "$T/local/dotvoice.env"
echo model > "$T/local/wake/my_word.onnx"

export DV_SSH="$T/ssh" DV_LOCAL="$T/local" DV_BIN="$T/kit/bin/dotvoice-armv7" SPS_BIN="$T/none" DROPBEAR_BIN="$T/none" DV_VERIFY_S=10 ECHO=echo
P="$HERE/tools/provision.sh"
fail() { echo "FAIL: $*" >&2; exit 1; }
ENV_ON="$R/data/local/etc/dotvoice.env"

# 1. No wake word models: check fails with a hint.
out=$(sh "$P" check 2>&1) && fail "check passed without models"
echo "$out" | grep -q "no wake word models" || fail "no hint about models: $out"
echo "OK: check without models fails with a hint"

touch "$R/data/local/share/echomuse/oww/libonnxruntime.so"
for m in melspectrogram embedding hey_jarvis; do touch "$R/data/local/share/echomuse/oww/$m.onnx"; done
sh "$P" check >/dev/null || fail "check with models"
echo "OK: check with models"

# 2. Damaged binary: install doesn't start.
cp "$T/kit/bin/dotvoice-armv7.sha256" "$T/sum"
echo "0000  dotvoice-armv7" > "$T/kit/bin/dotvoice-armv7.sha256"
out=$(sh "$P" install 2>&1) && fail "install with a bad checksum"
echo "$out" | grep -q "is damaged" || fail "no checksum message: $out"
cp "$T/sum" "$T/kit/bin/dotvoice-armv7.sha256"
echo "OK: a bad checksum stops install"

# 3. No session or key yet: install goes on (they can come later) and says how.
echo 'engine = "chatgpt"' > "$T/local/dotvoice.toml"
out=$(sh "$P" install 2>&1) || fail "install without a ChatGPT session: $out"
echo "$out" | grep -q "WARNING.*chatgpt-login.sh" || fail "no login hint: $out"
echo 'engine = "gemini_live"' > "$T/local/dotvoice.toml"
out=$(sh "$P" install 2>&1) || fail "install with Gemini and no key: $out"
echo "$out" | grep -q "WARNING.*no GEMINI_API_KEY yet" || fail "no key hint: $out"
echo "OK: no ChatGPT session or Gemini key: install goes on with a hint"

# 4. Broken config: install stops at check-config.
echo 'engne = "mock"' > "$T/local/dotvoice.toml"
out=$(sh "$P" install 2>&1) && fail "install with a broken config"
echo "$out" | grep -q "config error" || fail "no config message: $out"
echo 'engine = "mock"' > "$T/local/dotvoice.toml"
echo "OK: a broken config stops install"

# 5. Full install: files in place, modes, own wake model, autostart, verify green.
out=$(sh "$P" install 2>&1) || fail "install: $out"
echo "$out" | grep -q "firmware connected" || fail "verify: $out"
[ "$(ls -l "$ENV_ON" | cut -c1-10)" = "-rw-------" ] || fail "env mode"
cmp -s "$T/local/wake/my_word.onnx" "$R/data/local/share/echomuse/oww/my_word.onnx" || fail "own wake model not uploaded"
grep -q dotvoice-autostart "$R/data/local/bin/start_server.sh" || fail "no autostart line"
grep -q 127.0.0.1 "$R/data/local/etc/echomuse/controller.json" || fail "controller.json"
echo "OK: install uploads everything, env 600, own wake model, autostart, edge works"

# 6. Keys changed on the speaker (keys page) survive a later install; local
#    changes go through while the speaker's copy is still the one install put there.
printf 'OPENAI_API_KEY=sk-test2\n' > "$T/local/dotvoice.env"
sh "$P" install >/dev/null 2>&1 || fail "second install"
grep -q sk-test2 "$ENV_ON" || fail "local env change not uploaded"
printf 'OPENAI_API_KEY=sk-from-page\n' > "$ENV_ON"
out=$(sh "$P" install 2>&1) || fail "third install: $out"
grep -q sk-from-page "$ENV_ON" || fail "install overwrote keys changed on the speaker"
echo "$out" | grep -q "kept the speaker's copy" || fail "no warning about the kept env: $out"
DV_FORCE_PUSH=1 sh "$P" install >/dev/null 2>&1 || fail "forced install"
grep -q sk-test2 "$ENV_ON" && grep -q sk-from-page "$ENV_ON.prev" || fail "DV_FORCE_PUSH did not replace with a .prev copy"
echo "OK: keys changed on the speaker are kept; DV_FORCE_PUSH replaces them with a .prev copy"

# 6b. page: the link carries the token from the speaker's env, then the Keys password.
printf 'DOTVOICE_CONTROL_TOKEN=fake-panel-token-for-tests\n' >> "$ENV_ON"
out=$(sh "$P" page 2>&1) || fail "page: $out"
[ "$out" = "http://echo:7701/#token=fake-panel-token-for-tests" ] || fail "page link: $out"
printf 'DOTVOICE_KEYS_PASSWORD=fake-keys-pass\n' >> "$ENV_ON"
out=$(sh "$P" page 2>&1) || fail "page: $out"
[ "$(echo "$out" | sed -n 2p)" = "Keys tab password: fake-keys-pass" ] || fail "page password: $out"
echo "OK: page prints the link with the token and the Keys password"

# 7. Rollback.
sh "$P" rollback >/dev/null || fail "rollback"
! grep -q dotvoice-autostart "$R/data/local/bin/start_server.sh" || fail "line left behind"
echo "OK: rollback removes autostart"

# 8. init: a default config and a private env with a panel token.
rm -rf "$T/local2"
DV_LOCAL="$T/local2" sh "$P" init >/dev/null || fail "init"
grep -q '^engine = "chatgpt"' "$T/local2/dotvoice.toml" || fail "init config is not ChatGPT"
[ "$(ls -l "$T/local2/dotvoice.env" | cut -c1-10)" = "-rw-------" ] || fail "init env mode"
grep -Eq '^DOTVOICE_CONTROL_TOKEN=[0-9a-f]{32}$' "$T/local2/dotvoice.env" || fail "no panel token"
echo "OK: init makes a ChatGPT config and a private env with a panel token"

# 9. init ENGINE: the copy uses that engine; an unknown one is refused.
rm -rf "$T/local3"
out=$(DV_LOCAL="$T/local3" sh "$P" init gemini_live) || fail "init gemini_live"
grep -q '^engine = "gemini_live"' "$T/local3/dotvoice.toml" || fail "init engine not set"
echo "$out" | grep -q GEMINI_API_KEY || fail "no key hint after init: $out"
out=$(DV_LOCAL="$T/local5" sh "$P" init grok_bot) || fail "init grok_bot"
grep -q '^engine = "grok_bot"' "$T/local5/dotvoice.toml" || fail "init grok_bot: engine not set"
echo "$out" | grep -q 'grok-login.sh.*agent_id' || fail "no Grok Bot hint after init: $out"
DV_LOCAL="$T/local4" sh "$P" init alexa >/dev/null 2>&1 && fail "init accepted an unknown engine"
echo "OK: init ENGINE sets the engine and names its key"
