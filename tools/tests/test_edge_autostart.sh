#!/bin/sh
# Проверка edge-autostart.sh без Echo: поддельные пути (DV_ROOT), настоящий
# start_server.sh EchoMuse (если передан), поддельные dotvoice и iptables.
# Запуск: sh tools/tests/test_edge_autostart.sh [путь/к/start_server.sh]
set -eu
HERE=$(cd "$(dirname "$0")/.." && pwd)
T=$(mktemp -d)
cleanup() {
  p=$(cat "$T/lock/pid" 2>/dev/null || true)
  [ -n "$p" ] && kill "$p" 2>/dev/null || true
  rm -rf "$T"
}
trap cleanup EXIT
export DV_ROOT="$T/root" DV_LOCK="$T/lock" DV_LOG="$T/dv.log" DV_WAIT_SERVER_S=0 DV_CHECK_S=1 DV_MEM_MIN_KB=0
B="$DV_ROOT/data/local/bin"; E="$DV_ROOT/data/local/etc"
mkdir -p "$B" "$E" "$T/path"
if [ -n "${1:-}" ]; then cp "$1" "$B/start_server.sh"; else
  printf '#!/system/bin/sh\necho hw\n# ── Retry loop with auto-rollback\nwhile true; do sleep 1; done\n' > "$B/start_server.sh"
fi
cp "$HERE/edge-autostart.sh" "$B/edge-autostart.sh"
S="$B/edge-autostart.sh"
# Поддельный dotvoice: пишет аргументы и переменную из env-файла, живёт 2 с.
printf '#!/bin/sh\necho "args:$* key:${OPENAI_API_KEY:-}" >> "%s/calls"\nsleep 2\n' "$T" > "$B/dotvoice"
chmod 755 "$B/dotvoice" "$S"
echo 'engine = "mock"' > "$E/dotvoice.toml"
printf 'OPENAI_API_KEY=sk-test\nDV_FW_TCP="7701 5000"\nDV_FW_UDP="6001:6011"\n' > "$E/dotvoice.env"
# Поддельный iptables: -C смотрит в файл правил, -I/-D меняют его.
for t in iptables ip6tables; do
cat > "$T/path/$t" <<EOT
#!/bin/sh
f="$T/rules.$t"; touch "\$f"
op=\$1; shift; r="\$*"
case \$op in
  -C) grep -qxF "\$r" "\$f" ;;
  -I) echo "\$r" >> "\$f" ;;
  -D) grep -vxF "\$r" "\$f" > "\$f.n"; mv "\$f.n" "\$f" ;;
esac
EOT
chmod 755 "$T/path/$t"
done
export PATH="$T/path:$PATH"
fail() { echo "FAIL: $*"; exit 1; }
# Ждать условия до N секунд (машина под нагрузкой — фиксированные паузы ненадёжны).
until_ok() { n=$(($1 * 10)); shift; while [ $n -gt 0 ] && ! "$@" 2>/dev/null; do sleep 0.1; n=$((n - 1)); done; }

cp "$B/start_server.sh" "$T/orig.sh"
sh "$S" install >/dev/null
[ "$(grep -c dotvoice-autostart "$B/start_server.sh")" = 1 ] || fail "строка не одна"
sh -n "$B/start_server.sh" || fail "синтаксис"
grep -n "dotvoice-autostart" "$B/start_server.sh" | grep -q "^[0-9]*:\[ -f $E/dotvoice/autostart \]" || fail "вид строки"
# Строка стоит прямо перед циклом запуска.
awk '/dotvoice-autostart/{getline n; if (index(n, "# ── Retry loop") != 1) exit 1}' "$B/start_server.sh" || fail "не перед циклом"
cmp -s "$T/orig.sh" "$E/dotvoice/start_server.sh.orig" || fail "нет резервной копии"
# Повтор не дублирует.
sh "$S" install >/dev/null
[ "$(grep -c dotvoice-autostart "$B/start_server.sh")" = 1 ] || fail "дубль строки"
until_ok 10 grep -q "args:edge --config $E/dotvoice.toml key:sk-test" "$T/calls"
grep -q "args:edge --config $E/dotvoice.toml key:sk-test" "$T/calls" || fail "dotvoice не запущен: $(cat "$T/calls" 2>/dev/null)"
for r in "INPUT -p tcp --dport 7701 -j ACCEPT" "INPUT -p tcp --dport 5000 -j ACCEPT" "INPUT -p udp --dport 6001:6011 -j ACCEPT"; do
  grep -qxF "$r" "$T/rules.iptables" || fail "нет правила $r"
done
[ "$(grep -c "" "$T/rules.iptables")" = 3 ] || fail "правила дублируются"
# «OTA» стёр строку и сбросил файрвол: сторож возвращает обе вещи.
cp "$T/orig.sh" "$B/start_server.sh"; : > "$T/rules.iptables"
until_ok 10 sh -c "grep -q dotvoice-autostart '$B/start_server.sh' && grep -q 7701 '$T/rules.iptables'"
grep -q dotvoice-autostart "$B/start_server.sh" || fail "строка не вернулась после OTA"
grep -qxF "INPUT -p tcp --dport 7701 -j ACCEPT" "$T/rules.iptables" || fail "правило не вернулось"
# Упал — перезапуск с паузой.
until_ok 15 sh -c "[ \$(grep -c args: '$T/calls') -ge 2 ]"
[ "$(grep -c args: "$T/calls")" -ge 2 ] || fail "нет перезапуска"
# Второй сторож не стартует.
sh "$S" run & sleep 0.5
[ "$(cat "$T/lock/pid")" != "$!" ] || fail "второй сторож"
sh "$S" status | grep -q "сторож: pid" || fail "status"
# Откат.
sh "$S" remove >/dev/null
cmp -s "$T/orig.sh" "$B/start_server.sh" || fail "после remove файл не как оригинал"
[ ! -f "$E/dotvoice/autostart" ] || fail "метка осталась"
[ ! -s "$T/rules.iptables" ] || fail "правила остались"
sleep 1.5
[ ! -d "$T/lock" ] || fail "сторож жив после remove: $(ls -la "$T/lock"; cat "$T/lock/pid"; ps -ef | grep -v grep | grep edge-autostart)"

# SSH: без ключей не запускается; с ключами — passwd, ключ хоста, dropbear, порт 22.
# Фоновый процесс поддельного dropbear — `sh -c ... dropbear`: на Linux ssh_up
# узнаёт живой dropbear по /proc/PID/cmdline.
cat > "$B/dropbearmulti" <<EOT
#!/bin/sh
case "\$(basename "\$0")" in
  dropbearkey) echo "key:\$*" >> "$T/ssh"; f=""; while [ \$# -gt 0 ]; do [ "\$1" = -f ] && f=\$2; shift; done; echo k > "\$f" ;;
  dropbear) echo "sshd:\$*" >> "$T/ssh"; sh -c 'sleep 30; :' dropbear & while [ \$# -gt 0 ]; do [ "\$1" = -P ] && echo \$! > "\$2"; shift; done ;;
esac
EOT
chmod 755 "$B/dropbearmulti"
sh "$S" ssh
[ ! -f "$T/ssh" ] || fail "ssh запущен без authorized_keys"
mkdir -p "$E/dropbear/root/.ssh"; echo "ssh-ed25519 AAAA test" > "$E/dropbear/root/.ssh/authorized_keys"
sh "$S" ssh
grep -qx "root:x:0:0:root:$E/dropbear/root:/system/bin/sh" "$DV_ROOT/etc/passwd" || fail "нет root в passwd"
grep -qx /system/bin/sh "$DV_ROOT/etc/shells" || fail "нет shells"
[ -s "$E/dropbear/dropbear_ed25519_host_key" ] || fail "нет ключа хоста"
grep -q "^sshd:-r $E/dropbear/dropbear_ed25519_host_key -p 22 -s -j -k -K 60 -P $E/dropbear/dropbear.pid" "$T/ssh" || fail "dropbear: $(cat "$T/ssh")"
grep -qxF "INPUT -p tcp --dport 22 -j ACCEPT" "$T/rules.iptables" || fail "порт 22 закрыт"
[ "$(stat -c %a "$E/dropbear/root" 2>/dev/null || stat -f %Lp "$E/dropbear/root")" = 700 ] || fail "права домашней папки"
sh "$S" ssh
[ "$(grep -c '^sshd:' "$T/ssh")" = 1 ] || fail "второй dropbear"
[ "$(grep -c '^key:' "$T/ssh")" = 1 ] || fail "ключ хоста создан дважды"
[ "$(grep -c '^root:' "$DV_ROOT/etc/passwd")" = 1 ] || fail "дубль в passwd"
sh "$S" status | grep -q "ssh: dropbear pid" || fail "status ssh"
sh "$S" remove >/dev/null
grep -qxF "INPUT -p tcp --dport 22 -j ACCEPT" "$T/rules.iptables" || fail "remove закрыл порт SSH"
kill "$(cat "$E/dropbear/dropbear.pid")" 2>/dev/null || true
echo "OK: edge-autostart install/reapply/firewall/restart/remove/ssh"

# Зависший dotvoice: жив, но пульс старый — сторож убивает и перезапускает.
: > "$T/calls"
echo "500.00 0" > "$T/uptime"
printf '#!/bin/sh\necho "args:$*" >> "%s/calls"\necho 100 > "$DOTVOICE_HEARTBEAT"\nsleep 60\n' "$T" > "$B/dotvoice"
DV_HEARTBEAT="$T/alive" DV_UPTIME="$T/uptime" sh "$S" install >/dev/null
until_ok 15 sh -c "[ \$(grep -c args: '$T/calls') -ge 2 ]"
[ "$(grep -c args: "$T/calls")" -ge 2 ] || fail "зависший не перезапущен"
grep -q "пульс старше 60 с" "$DV_LOG" || fail "нет записи о зависании"
# Свежий пульс — не трогать.
sh "$S" remove >/dev/null; sleep 1.5
: > "$T/calls"; echo "95.00 0" > "$T/uptime"
DV_HEARTBEAT="$T/alive" DV_UPTIME="$T/uptime" sh "$S" install >/dev/null
sleep 4
[ "$(grep -c args: "$T/calls")" = 1 ] || fail "живой dotvoice перезапущен"
sh "$S" remove >/dev/null; sleep 1.5
pkill -f "$B/dotvoice" 2>/dev/null || true
echo "OK: сторож перезапускает зависший dotvoice по пульсу"

# edge-mode.sh: ca.pem в сторону и обратно, controller.json без домашнего.
M="$T/m"; mkdir -p "$M/data/local/etc/echomuse"
echo CA > "$M/data/local/etc/echomuse/ca.pem"
echo '{"endpoints":[],"mdns":true}' > "$M/data/local/etc/echomuse/controller.json"
DV_ROOT="$M" sh "$HERE/edge-mode.sh" on >/dev/null 2>&1
grep -q '"127.0.0.1","port":8767' "$M/data/local/etc/echomuse/controller.json" || fail "controller.json on"
[ ! -f "$M/data/local/etc/echomuse/ca.pem" ] && [ -f "$M/data/local/etc/echomuse/ca.pem.dotvoice-off" ] || fail "ca.pem не отложен"
DV_ROOT="$M" sh "$HERE/edge-mode.sh" off >/dev/null 2>&1
[ -f "$M/data/local/etc/echomuse/ca.pem" ] || fail "ca.pem не вернулся"
grep -q '"mdns":true' "$M/data/local/etc/echomuse/controller.json" || fail "controller.json off"
DV_ROOT="$M" HOME_CONTROLLER=10.0.0.2:8767 sh "$HERE/edge-mode.sh" on 2>&1 | grep -q "токен EchoMuse" || fail "нет предупреждения"
DV_ROOT="$M" HOME_CONTROLLER=10.0.0.2:8767 sh "$HERE/edge-mode.sh" off >/dev/null 2>&1
[ ! -f "$M/data/local/etc/echomuse/ca.pem" ] || fail "ca.pem вернулся при запасном контроллере без TLS"
grep -q '"host":"10.0.0.2","port":8767' "$M/data/local/etc/echomuse/controller.json" || fail "off: нет домашнего"
if DV_ROOT="$M" HOME_CONTROLLER="x';reboot;':1" sh "$HERE/edge-mode.sh" status >/dev/null 2>&1; then fail "кривой HOME_CONTROLLER принят"; fi
echo "OK: edge-mode on/off, ca.pem, запасной контроллер"
