#!/bin/sh
# Собрать программы для Echo в Docker из чистого `git archive HEAD` в bin/.
# Незакоммиченные правки в сборку не попадают; коммит виден в `dotvoice --version`.
#   tools/build-release.sh          dotvoice
#   tools/build-release.sh all      dotvoice, dropbear, shairport-sync
# Нужен только Docker. Кэш cargo и Opus — в томах dotvoice-*, повтор ~2 мин.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
IMG=${IMG:-dotvoice-builder}
WHAT=${1:-dotvoice}
case "$WHAT" in dotvoice|all) ;; *) echo "использование: $0 [all]" >&2; exit 2 ;; esac
docker build -q -t "$IMG" "$ROOT/tools/builder" >/dev/null
SRC=$(mktemp -d "${TMPDIR:-/tmp}/dotvoice-src.XXXXXX")
# На Linux файлы в $SRC создаёт root из контейнера: удаляем их тем же контейнером.
trap 'docker run --rm -v "$SRC":/s "$IMG" find /s -mindepth 1 -delete 2>/dev/null; rm -rf "$SRC"' EXIT
git -C "$ROOT" archive HEAD | tar -x -C "$SRC"
GIT=$(git -C "$ROOT" rev-parse --short=7 HEAD)
run() {
  docker run --rm -e DOTVOICE_GIT="$GIT" -v "$SRC":/work \
    -v dotvoice-target:/work/dotvoice/target -v dotvoice-cargo:/usr/local/cargo/registry \
    -v dotvoice-opus:/tmp/opus-arm "$IMG" sh -c "$1"
}
mkdir -p "$ROOT/bin"
put() { # put ИМЯ — из $SRC/bin в bin/ с контрольной суммой
  cp "$SRC/bin/$1" "$ROOT/bin/$1" && chmod 755 "$ROOT/bin/$1"
  (cd "$ROOT/bin" && { sha256sum "$1" 2>/dev/null || shasum -a 256 "$1"; } > "$1.sha256")
  echo "bin/$1: $(cut -c1-16 "$ROOT/bin/$1.sha256")…"
}
run 'set -e; sh tools/build-arm.sh >/dev/null; mkdir -p bin;
     cp dotvoice/target/armv7-unknown-linux-musleabihf/release/dotvoice bin/dotvoice-armv7'
put dotvoice-armv7
if [ "$WHAT" = all ]; then
  run 'set -e; sh tools/build-dropbear-arm.sh >/dev/null'
  put dropbear-armv7
  run 'set -e; sh tools/build-airplay-arm.sh >/dev/null; mkdir -p bin;
       cp /tmp/sps-arm/out/shairport-sync bin/shairport-sync-armv7'
  put shairport-sync-armv7
fi
echo "собрано из $GIT"
