#!/bin/bash
# Genera dist/HomeSync-mini/: el servicio homesyncd y la CLI para un Mac
# servidor sin app (Apple Silicon o Intel, macOS 12 o posterior).
#
#   ./scripts/build-mini.sh
#
# Necesita los destinos de Rust de las dos arquitecturas. Si falta alguno, el
# script lo dice y no instala nada: «rustup target add x86_64-apple-darwin».
# Firma con el mismo certificado «Apple Development» que la app, si existe:
# así macOS conserva el permiso de acceso total al disco entre actualizaciones.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
TARGETS="aarch64-apple-darwin x86_64-apple-darwin"
OUT="$ROOT/dist/HomeSync-mini"

for t in $TARGETS; do
    if ! rustup target list --installed 2>/dev/null | grep -qx "$t"; then
        echo "Falta el destino de Rust ${t}. Añádelo (solo una vez) con:" >&2
        echo "    rustup target add ${t}" >&2
        exit 1
    fi
done

echo "1/4 Probando el motor…"
if [ "${SKIP_CHECKS:-0}" != "1" ]; then
    (cd engine && cargo test -q)
fi

echo "2/4 Compilando para Apple Silicon e Intel, macOS 12…"
for t in $TARGETS; do
    (cd engine && MACOSX_DEPLOYMENT_TARGET=12.0 cargo build --release --target "$t" -p homesyncd -p homesync)
done
BIN="$ROOT/engine/target/mini-universal"
mkdir -p "$BIN"
for b in homesyncd homesync; do
    lipo -create -output "$BIN/$b" \
        "$ROOT/engine/target/aarch64-apple-darwin/release/$b" "$ROOT/engine/target/x86_64-apple-darwin/release/$b"
done

echo "3/4 Montando el paquete…"
rm -rf "$OUT"
mkdir -p "$OUT"
cp "$BIN/homesyncd" "$BIN/homesync" "$OUT/"
cp scripts/mini/install.sh scripts/mini/uninstall.sh "$OUT/"
cp docs/operations/mac-mini.md "$OUT/LEEME.md"
chmod 755 "$OUT/homesyncd" "$OUT/homesync" "$OUT/install.sh" "$OUT/uninstall.sh"

# Comprobación: las dos arquitecturas y mínimo macOS 12.
lipo -archs "$OUT/homesyncd" | grep -q x86_64
lipo -archs "$OUT/homesyncd" | grep -q arm64
MINOS="$(otool -arch x86_64 -l "$OUT/homesyncd" | awk '/LC_BUILD_VERSION/ {f=1} f && /minos/ {print $2; exit}')"
case "$MINOS" in
    12.*|11.*) ;;
    *) echo "macOS mínimo inesperado: ${MINOS}" >&2; exit 1 ;;
esac

echo "4/4 Firmando…"
IDENTITY="${SIGN_IDENTITY:-}"
if [ -z "$IDENTITY" ]; then
    IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null | awk -F'"' '/Apple Development/ {print $2; exit}')"
fi
if [ -n "$IDENTITY" ]; then
    echo "    con «${IDENTITY}»"
    codesign --force --options runtime --timestamp=none --sign "$IDENTITY" \
        --identifier es.luisnietofoto.homesync.daemon "$OUT/homesyncd"
    codesign --force --options runtime --timestamp=none --sign "$IDENTITY" \
        --identifier es.luisnietofoto.homesync.cli "$OUT/homesync"
else
    echo "    sin certificado: firma ad hoc (el permiso de disco se pedirá de nuevo al actualizar)"
    codesign --force --sign - "$OUT/homesyncd" "$OUT/homesync"
fi
codesign --verify "$OUT/homesyncd" "$OUT/homesync"

(cd "$ROOT/dist" && rm -f HomeSync-mini.zip && ditto -c -k --keepParent HomeSync-mini HomeSync-mini.zip)
echo
echo "Listo: dist/HomeSync-mini.zip (macOS ${MINOS}, Apple Silicon e Intel)"
echo "Para llevarlo al Mac mini: scp dist/HomeSync-mini.zip USUARIO@MAC-MINI.local:"
