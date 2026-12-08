#!/bin/bash
# Genera dist/HomeSync-mini/: el servicio homesyncd y la CLI para un Mac con
# Intel y macOS 12 (el Mac mini), sin app. Se compila en el MacBook.
#
#   ./scripts/build-mini.sh
#
# Necesita el destino de Rust para Intel. Si falta, el script lo dice y no
# instala nada: se añade con «rustup target add x86_64-apple-darwin».
# Firma con el mismo certificado «Apple Development» que la app, si existe:
# así macOS conserva el permiso de acceso total al disco entre actualizaciones.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
TARGET="x86_64-apple-darwin"
OUT="$ROOT/dist/HomeSync-mini"

if ! rustup target list --installed 2>/dev/null | grep -qx "$TARGET"; then
    echo "Falta el destino de Rust para Intel. Añádelo (solo una vez) con:" >&2
    echo "    rustup target add ${TARGET}" >&2
    exit 1
fi

echo "1/4 Probando el motor…"
if [ "${SKIP_CHECKS:-0}" != "1" ]; then
    (cd engine && cargo test -q)
fi

echo "2/4 Compilando para Intel, macOS 12…"
(cd engine && MACOSX_DEPLOYMENT_TARGET=12.0 cargo build --release --target "$TARGET" -p homesyncd -p homesync)
BIN="$ROOT/engine/target/${TARGET}/release"

echo "3/4 Montando el paquete…"
rm -rf "$OUT"
mkdir -p "$OUT"
cp "$BIN/homesyncd" "$BIN/homesync" "$OUT/"
cp scripts/mini/install.sh scripts/mini/uninstall.sh "$OUT/"
cp docs/operations/mac-mini.md "$OUT/LEEME.md"
chmod 755 "$OUT/homesyncd" "$OUT/homesync" "$OUT/install.sh" "$OUT/uninstall.sh"

# Comprobación: Intel y mínimo macOS 12.
lipo -archs "$OUT/homesyncd" | grep -qx x86_64
MINOS="$(otool -l "$OUT/homesyncd" | awk '/LC_BUILD_VERSION/ {f=1} f && /minos/ {print $2; exit}')"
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
echo "Listo: dist/HomeSync-mini.zip (macOS ${MINOS}, Intel)"
echo "Para llevarlo al Mac mini: scp dist/HomeSync-mini.zip USUARIO@MAC-MINI.local:"
