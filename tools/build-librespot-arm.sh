#!/bin/sh
# Статическая сборка librespot под Echo Dot 2 (ARMv7 musl, rustls + pipe + libmdns).
# Без OpenSSL, без ALSA/Rodio/PulseAudio/Avahi: только вывод PCM в fifo (--backend pipe)
# и встроенный mDNS для Spotify Connect (with-libmdns).
#
# Нужно: rustup target add armv7-unknown-linux-musleabihf; cargo-zigbuild; ziglang (или zig); curl; tar.
# Результат: bin/librespot-armv7 и bin/librespot-armv7.sha256.
set -eu
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TAG="${LIBRESPOT_TAG:-v0.8.0}"
# SHA-256 архива тега v0.8.0 (08.12.2026). Другой тег — задать LIBRESPOT_SHA256.
SHA="${LIBRESPOT_SHA256:-0e4922997e1c67d27b3f50dcc388ecb8a3c08eba23b764879071f6e9e8c07ec7}"
W="${LIBRESPOT_BUILD_DIR:-/tmp/librespot-arm}"
SRC="$W/librespot-${TAG#v}"

mkdir -p "$W"
if [ ! -f "$SRC/Cargo.toml" ]; then
  echo "Скачиваю librespot ${TAG}..."
  curl -fsSL -o "$W/src.tgz" "https://github.com/librespot-org/librespot/archive/refs/tags/${TAG}.tar.gz"
  got=$( (sha256sum "$W/src.tgz" 2>/dev/null || shasum -a 256 "$W/src.tgz") | cut -d' ' -f1)
  [ "$got" = "$SHA" ] || { echo "SHA-256 архива librespot не совпал: $got" >&2; rm -f "$W/src.tgz"; exit 1; }
  tar -xzf "$W/src.tgz" -C "$W" && rm -f "$W/src.tgz"
fi

cd "$SRC"
CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_RUSTFLAGS="${RUSTFLAGS_ARM:-}" \
CARGO_PROFILE_RELEASE_LTO=true \
CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 \
CARGO_PROFILE_RELEASE_STRIP=true \
CARGO_PROFILE_RELEASE_PANIC=abort \
  cargo zigbuild --release \
    --target armv7-unknown-linux-musleabihf \
    --no-default-features \
    --features "rustls-tls-webpki-roots,with-libmdns" \
    "$@"

OUT="$SRC/target/armv7-unknown-linux-musleabihf/release/librespot"
mkdir -p "$ROOT/bin"
cp "$OUT" "$ROOT/bin/librespot-armv7"
chmod 755 "$ROOT/bin/librespot-armv7"
(
  cd "$ROOT/bin"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum librespot-armv7 > librespot-armv7.sha256
  else
    shasum -a 256 librespot-armv7 > librespot-armv7.sha256
  fi
)
ls -la "$ROOT/bin/librespot-armv7"
