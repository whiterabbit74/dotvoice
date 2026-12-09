#!/bin/sh
# Статический shairport-sync (AirPlay 1, «classic») под Echo: armv7 musl, zig cc.
# Вывод в pipe: сырой PCM s16le 44.1 кГц стерео -> dotvoice читает его ([airplay]).
# Без ALSA/Avahi/D-Bus: mDNS встроенный (tinysvcmdns), TLS — mbedtls.
# Нужно: python3 -m pip install ziglang; autoconf automake libtool make pkg-config git curl.
# Результат: $W/out/bin/shairport-sync (~1.5 МБ после strip).
set -eu
W=${SPS_ARM_DIR:-/tmp/sps-arm}
SPS_TAG=${SPS_TAG:-4.3.7}
mkdir -p "$W/out" "$W/src"
cat > "$W/zcc" <<'EOF'
#!/bin/sh
exec python3 -m ziglang cc -target arm-linux-musleabihf -mcpu=cortex_a7 -Os "$@"
EOF
cat > "$W/zcxx" <<'EOF2'
#!/bin/sh
exec python3 -m ziglang c++ -target arm-linux-musleabihf -mcpu=cortex_a7 -Os "$@"
EOF2
printf '#!/bin/sh\nexec python3 -m ziglang ar "$@"\n' > "$W/zar"
printf '#!/bin/sh\nexec python3 -m ziglang ranlib "$@"\n' > "$W/zranlib"
chmod +x "$W/zcc" "$W/zcxx" "$W/zar" "$W/zranlib"
export CC="$W/zcc" CXX="$W/zcxx" AR="$W/zar" RANLIB="$W/zranlib"
export PKG_CONFIG_PATH="$W/out/lib/pkgconfig" PKG_CONFIG_LIBDIR="$W/out/lib/pkgconfig"
export CFLAGS="-I$W/out/include" LDFLAGS="-L$W/out/lib -static"
cd "$W/src"

# Теги закреплены по коммитам (08.12.2026): подменённый тег не соберётся молча.
# Другой SPS_TAG — задать SPS_COMMIT.
pinned() { # каталог тег url коммит
  [ -d "$1" ] || git clone -q --depth 1 --branch "$2" "$3" "$1"
  got=$(git -C "$1" rev-parse HEAD)
  [ "$got" = "$4" ] || { echo "$1: коммит $got, ожидался $4 (тег $2)" >&2; exit 1; }
}
pinned popt popt-1.19-release https://github.com/rpm-software-management/popt.git 916e61045d268f7e37ade5ec047eb77e8299e6ad
pinned libconfig v1.7.3 https://github.com/hyperrealm/libconfig.git 525922a6b49ca19235cdf307376e7c9c539d1b93
pinned mbedtls mbedtls-3.6.8 https://github.com/Mbed-TLS/mbedtls.git 82e69999f91126589a28b70dd75b69fbcabe2711
# 3.6.x генерирует часть исходников скриптами из подмодуля framework (его коммит
# закреплён коммитом mbedtls).
[ -f mbedtls/framework/scripts/generate_ssl_debug_helpers.py ] || git -C mbedtls submodule update -q --init --depth 1 framework
pinned sps "$SPS_TAG" https://github.com/mikebrady/shairport-sync.git "${SPS_COMMIT:-0b1c4391ffd398e7b145eb4b98416261380adeea}"

if [ ! -f "$W/out/lib/libpopt.a" ]; then
  cd popt && { [ -x configure ] || autoreconf -fi; } \
    && ./configure --host=arm-linux-musleabihf --disable-shared --enable-static --disable-nls --prefix="$W/out" \
    && make -j"$(nproc)" -C src && make -C src install && cd ..
  # pkg-config для popt
  [ -f "$W/out/lib/pkgconfig/popt.pc" ] || { mkdir -p "$W/out/lib/pkgconfig"; printf 'prefix=%s\nlibdir=${prefix}/lib\nincludedir=${prefix}/include\nName: popt\nDescription: popt\nVersion: 1.19\nLibs: -L${libdir} -lpopt\nCflags: -I${includedir}\n' "$W/out" > "$W/out/lib/pkgconfig/popt.pc"; }
fi
if [ ! -f "$W/out/lib/libconfig.a" ]; then
  cd libconfig && { [ -x configure ] || autoreconf -fi; } \
    && ./configure --host=arm-linux-musleabihf --disable-shared --enable-static --disable-cxx --disable-examples --disable-tests --prefix="$W/out" \
    && make -j"$(nproc)" -C lib && make -C lib install && cd ..
fi
if [ ! -f "$W/out/lib/libmbedtls.a" ]; then
  make -C mbedtls/library -j"$(nproc)" CC="$CC" AR="$AR" static
  cp mbedtls/library/*.a "$W/out/lib/" && cp -r mbedtls/include/mbedtls mbedtls/include/psa "$W/out/include/"
fi
cd sps
[ -x configure ] || autoreconf -fi
[ -f Makefile ] && make distclean >/dev/null 2>&1 || true
./configure --host=arm-linux-musleabihf --prefix="$W/out" --sysconfdir=/data/local/etc/dotvoice \
  --with-pipe --with-stdout --with-tinysvcmdns --with-ssl=mbedtls \
  --without-alsa --without-avahi --without-dbus-interface --without-mpris-interface \
  --without-soxr --without-apple-alac --without-libdaemon --without-configfiles \
  LIBS="-lmbedtls -lmbedx509 -lmbedcrypto"
make -j"$(nproc)"
{ llvm-strip -o "$W/out/shairport-sync" shairport-sync 2>/dev/null ||
  arm-linux-gnueabihf-strip -o "$W/out/shairport-sync" shairport-sync 2>/dev/null ||
  python3 -m ziglang objcopy --strip-all shairport-sync "$W/out/shairport-sync"; }
ls -la "$W/out/shairport-sync"
