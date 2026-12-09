# Сборщик программ для Echo Dot 2: armv7 musl, zig как компилятор C и линкер.
# Им собираются dotvoice, dropbear и shairport-sync (tools/build-release.sh,
# .github/workflows/release.yml). Версии закреплены: та же сборка на любом
# компьютере с Docker (Mac arm64, Linux x86_64).
FROM rust:1-slim@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578

RUN apt-get update && apt-get install -y --no-install-recommends \
      python3 python3-pip autoconf automake autopoint gettext libtool make cmake pkg-config \
      binutils-arm-linux-gnueabihf curl ca-certificates bzip2 git file \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add armv7-unknown-linux-musleabihf \
    && pip3 install --break-system-packages --no-cache-dir ziglang==0.17.1 \
    && cargo install --locked cargo-zigbuild@0.24.1

WORKDIR /work
