#!/bin/sh
# tools/bootstrap-ssh.py without an Echo: a local sh on a pty plays the serial
# console, paths go under a test folder (--root), dropbear is a fake that records
# its arguments. Run: sh tools/tests/test_bootstrap_ssh.sh
set -eu
HERE=$(cd "$(dirname "$0")/../.." && pwd)
T=$(mktemp -d)
trap 'rm -rf "$T"' EXIT
R="$T/root"
mkdir -p "$R/data/local/bin" "$T/path" "$T/local"
fail() { echo "FAIL: $*" >&2; exit 1; }

# Fake dropbearmulti: dropbearkey writes a host key, dropbear writes its pid file.
cat > "$T/dropbear-armv7" <<EOT
#!/bin/sh
case "\$(basename "\$0")" in
  dropbearkey) while [ \$# -gt 0 ]; do [ "\$1" = -f ] && echo key > "\$2"; shift; done ;;
  dropbear) echo "\$*" > "$T/dropbear.args"
            while [ \$# -gt 0 ]; do [ "\$1" = -P ] && echo \$\$ > "\$2"; shift; done ;;
esac
exit 0
EOT
# Big enough for many base64 lines.
head -c 300000 /dev/urandom >> "$T/dropbear-armv7"
chmod 755 "$T/dropbear-armv7"
printf '#!/bin/sh\necho "2: wlan0    inet 192.168.1.77/24 brd 192.168.1.255 scope global wlan0"\n' > "$T/path/ip"
chmod 755 "$T/path/ip"
echo "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIBootstrapTestKeyOnlyForTests0000000000 test@bootstrap" > "$T/key.pub"

run() {
  DV_LOCAL="$T/local" python3 "$HERE/tools/bootstrap-ssh.py" --root "$R" --key "$T/key.pub" \
    --dropbear "$T/dropbear-armv7" --exec "env \"PATH=$T/path:\$PATH\" \"DV_LOG=$T/dotvoice.log\" sh"
}

out=$(run 2>&1) || fail "bootstrap failed: $out"
cmp -s "$T/dropbear-armv7" "$R/data/local/bin/dropbearmulti" || fail "dropbear arrived different"
cmp -s "$HERE/tools/edge-autostart.sh" "$R/data/local/bin/edge-autostart.sh" || fail "edge-autostart.sh arrived different"
[ -x "$R/data/local/bin/dropbearmulti" ] || fail "dropbear is not executable"
ak="$R/data/local/etc/dropbear/root/.ssh/authorized_keys"
grep -qxF "$(cat "$T/key.pub")" "$ak" || fail "key not in authorized_keys"
[ "$(ls -l "$ak" | cut -c1-10)" = "-rw-------" ] || fail "authorized_keys is not 600"
grep -q -- "-s -j -k" "$T/dropbear.args" || fail "dropbear not started key-only: $(cat "$T/dropbear.args" 2>/dev/null)"
grep -q '^ECHO=192.168.1.77$' "$T/local/echo.env" || fail "IP not saved: $out"
ls "$R/data/local/bin" | grep -q 'b64\|\.new' && fail "temp files left: $(ls "$R/data/local/bin")"
echo "OK: dropbear, script and key uploaded, dropbear started, IP saved"

# Second run: the key is not added twice, the existing install is replaced cleanly.
out=$(run 2>&1) || fail "second bootstrap failed: $out"
[ "$(grep -c . "$ak")" = 1 ] || fail "key added twice"
echo "OK: second run keeps one key"

# A damaged release file is refused before touching the Echo.
echo "0000 dropbear-armv7" > "$T/dropbear-armv7.sha256"
out=$(run 2>&1) && fail "damaged dropbear accepted"
echo "$out" | grep -q "does not match" || fail "no checksum message: $out"
echo "OK: damaged dropbear refused"
