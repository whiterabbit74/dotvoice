#!/bin/sh
# Собрать tools/pulse-fifo-shim/libpulse.c в libpulse.so.0 для Soloist (glibc armhf).
# Soloist на Echo грузит glibc из /data/local/lib/soloist (Debian 13, glibc 2.41),
# поэтому собираем в debian:trixie кросс-компилятором той же версии.
#   tools/build-pulse-shim.sh [выход]      по умолчанию bin/libpulse.so.0
# Залить: scp -O bin/libpulse.so.0 root@ECHO:/data/local/lib/soloist/libpulse.so.0.new,
# затем mv поверх и перезапустить Spotify (рестарт dotvoice перезапускает Soloist).
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT=${1:-$ROOT/bin/libpulse.so.0}
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
cp "$ROOT/tools/pulse-fifo-shim/libpulse.c" "$TMP/"
docker run --rm -v "$TMP":/w -w /w debian:trixie sh -c '
  apt-get update -qq >/dev/null &&
  apt-get install -y -qq gcc-arm-linux-gnueabihf libpulse-dev >/dev/null 2>&1 &&
  arm-linux-gnueabihf-gcc -O2 -Wall -Wextra -Werror -shared -fPIC \
    -Wl,-soname,libpulse.so.0 -o libpulse.so.0 libpulse.c -lm -lpthread'
mkdir -p "$(dirname "$OUT")"
cp "$TMP/libpulse.so.0" "$OUT"
shasum -a 256 "$OUT"
