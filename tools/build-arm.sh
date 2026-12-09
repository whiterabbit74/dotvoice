#!/bin/sh
# Статическая сборка dotvoice под Echo Dot 2 (Linux, обычно внутри образа
# tools/builder/Dockerfile: проще всего tools/build-release.sh).
# Echo Dot 2 = MediaTek MT8163, 4×Cortex-A53 (ARMv8). Сборка 32-битная (armv7 musl,
# A53 исполняет его в режиме AArch32): работает на обоих ядрах Echo — 64-бит FireOS 5
# и 32-бит FireOS 6, как сервер EchoMuse (armv7a). aarch64 пошёл бы только на FireOS 5.
# По умолчанию код совместим и с Cortex-A7. RUSTFLAGS_ARM='-C target-cpu=cortex-a53'
# даёт код только под A53 (в qemu -cpu cortex-a7 падает Illegal instruction) — не по умолчанию.
# Нужно: rustup target add armv7-unknown-linux-musleabihf; cargo install cargo-zigbuild;
#        python3 -m pip install ziglang; autoconf automake libtool make (для Opus).
# Результат: dotvoice/target/armv7-unknown-linux-musleabihf/release/dotvoice (~11 МБ после LTO).
# Проверка без Echo: qemu-arm-static <бинарник> --version
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
W=${OPUS_ARM_DIR:-/tmp/opus-arm}
# Исходники Opus берём из audiopus_sys в реестре cargo: сначала скачать зависимости.
(cd "$ROOT/dotvoice" && cargo fetch --locked)
REG=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/src" -maxdepth 1 -mindepth 1 | head -1)
OPUS_SRC=$(ls -d "$REG"/audiopus_sys-*/opus | tail -1)
mkdir -p "$W"
if [ ! -f "$W/out/lib/libopus.a" ]; then
  # Opus из исходников audiopus_sys, компилятор zig под ARMv7 (сборка audiopus_sys
  # сама берёт компилятор хоста и даёт x86-объекты).
  rm -rf "$W/src" && cp -r "$OPUS_SRC" "$W/src"
  printf '#!/bin/sh\nexec python3 -m ziglang cc -target arm-linux-musleabihf -mcpu=cortex_a7 "$@"\n' > "$W/zcc"
  printf '#!/bin/sh\nexec python3 -m ziglang ar "$@"\n' > "$W/zar"
  printf '#!/bin/sh\nexec python3 -m ziglang ranlib "$@"\n' > "$W/zranlib"
  chmod +x "$W/zcc" "$W/zar" "$W/zranlib"
  cd "$W/src"
  [ -x configure ] || ./autogen.sh
  CC="$W/zcc" AR="$W/zar" RANLIB="$W/zranlib" ./configure --host=arm-linux-musleabihf \
    --disable-shared --enable-static --disable-doc --disable-extra-programs --prefix="$W/out"
  make -j"$(nproc)" && make install
fi
cd "$ROOT/dotvoice"
CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_RUSTFLAGS="${RUSTFLAGS_ARM:-}" \
  LIBOPUS_STATIC=1 LIBOPUS_NO_PKG=1 LIBOPUS_LIB_DIR="$W/out/lib" \
  cargo zigbuild --locked --release --target armv7-unknown-linux-musleabihf "$@"
ls -la target/armv7-unknown-linux-musleabihf/release/dotvoice
