#!/bin/sh
# Статическая сборка Dropbear SSH под Echo Dot 2 (ARMv7 musl): SSH-сервер для emOS,
# где своего sshd нет. Один файл dropbearmulti = dropbear + dropbearkey + scp.
# Запуск и ключи на Echo — tools/edge-autostart.sh (ssh_up), docs/ON-DEVICE.md.
#
# Нужно: curl, tar, bzip2, make; компилятор zig (python3 -m pip install ziglang).
# Удобно в том же образе, что и dotvoice (Mac, Docker):
#   docker run --rm -v "$PWD":/work dotvoice-arm-builder:local sh -c \
#     'apt-get update -qq && apt-get install -y -qq bzip2 && sh tools/build-dropbear-arm.sh'
# (bzip2 в образе по умолчанию нет — без него tar не распакует .tar.bz2.)
# Результат: bin/dropbear-armv7 и bin/dropbear-armv7.sha256.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
VER="${DROPBEAR_VER:-2026.94}"
# sha256 тарбола с matt.ucc.asn.au (сверено с релизом на GitHub mkj/dropbear).
SUM="${DROPBEAR_SHA256:-e098034a843699200c8c977a991fff73159735bf795d5f72ef672c41a6b1ae81}"
W="${DROPBEAR_BUILD_DIR:-/tmp/dropbear-arm}"
SRC="$W/dropbear-$VER"

mkdir -p "$W"
TB="$W/dropbear-$VER.tar.bz2"
if [ ! -f "$TB" ]; then
  echo "Скачиваю dropbear $VER..."
  curl -fsSL -o "$TB.part" "https://matt.ucc.asn.au/dropbear/releases/dropbear-$VER.tar.bz2"
  mv "$TB.part" "$TB"
fi
got=$( (sha256sum "$TB" 2>/dev/null || shasum -a 256 "$TB") | cut -d' ' -f1)
[ "$got" = "$SUM" ] || { echo "sha256 тарбола не совпал: $got" >&2; exit 1; }
rm -rf "$SRC" && tar -xjf "$TB" -C "$W"

printf '#!/bin/sh\nexec python3 -m ziglang cc -target arm-linux-musleabihf -mcpu=cortex_a7 "$@"\n' > "$W/zcc"
printf '#!/bin/sh\nexec python3 -m ziglang ar "$@"\n' > "$W/zar"
printf '#!/bin/sh\nexec python3 -m ziglang ranlib "$@"\n' > "$W/zranlib"
chmod +x "$W/zcc" "$W/zar" "$W/zranlib"

cd "$SRC"
# emOS: всё своё в /data/local/bin, оболочка /system/bin/sh. Без X11, SFTP, MOTD.
cat > localoptions.h <<'EOF'
#define DEFAULT_PATH "/data/local/bin:/sbin:/system/bin:/system/xbin"
#define DEFAULT_ROOT_PATH "/data/local/bin:/sbin:/system/bin:/system/xbin"
#define DROPBEAR_X11FWD 0
#define DROPBEAR_SFTPSERVER 0
#define DO_MOTD 0
#define INETD_MODE 0
EOF
CC="$W/zcc" AR="$W/zar" RANLIB="$W/zranlib" ./configure --host=arm-linux-musleabihf \
  --enable-static --disable-zlib \
  --disable-lastlog --disable-utmp --disable-utmpx --disable-wtmp --disable-wtmpx \
  --disable-pututline --disable-pututxline --disable-syslog
# strip хоста на x86 (GitHub Actions) не знает ARM: берём strip для ARM из образа.
STRIP=$(command -v arm-linux-gnueabihf-strip || command -v llvm-strip || echo strip)
make -j"$(nproc 2>/dev/null || sysctl -n hw.ncpu)" PROGRAMS="dropbear dropbearkey scp" MULTI=1 STATIC=1 \
  STRIP="$STRIP" strip

mkdir -p "$ROOT/bin"
cp dropbearmulti "$ROOT/bin/dropbear-armv7"
chmod 755 "$ROOT/bin/dropbear-armv7"
cd "$ROOT/bin"
(sha256sum dropbear-armv7 2>/dev/null || shasum -a 256 dropbear-armv7) > dropbear-armv7.sha256
ls -la dropbear-armv7
cat dropbear-armv7.sha256
