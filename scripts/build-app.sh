#!/bin/bash
# Genera dist/HomeSync.app: la app SwiftUI con el servicio homesyncd, su agente
# de macOS y la CLI (homesync-cli) dentro.
#
#   ./scripts/build-app.sh             compila, prueba y deja la app en dist/ (no instala nada)
#   ./scripts/build-app.sh --install   además la copia a /Applications y la abre
#
# Firma: con un certificado «Apple Development» si existe en el llavero (estable
# entre compilaciones: macOS conserva permisos y la aprobación del servicio);
# si no, ad hoc, con un aviso. SIGN_IDENTITY=… elige otro; SKIP_CHECKS=1 omite las pruebas.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
BUNDLE_ID="es.luisnietofoto.homesync"
AGENT_PLIST="es.luisnietofoto.homesync.agent.plist"

INSTALL=0
for arg in "$@"; do
    case "$arg" in
        --install) INSTALL=1 ;;
        *) echo "Opción desconocida: $arg" >&2; exit 2 ;;
    esac
done

echo "1/6 Compilando el motor (Rust)…"
(cd engine && cargo build --release -p homesyncd -p homesync)

echo "2/6 Compilando la app (SwiftUI)…"
(cd app && swift build -c release)
APP_BIN="$(cd app && swift build -c release --show-bin-path)/HomeSync"

if [ "${SKIP_CHECKS:-0}" != "1" ]; then
    echo "3/6 Probando la app contra el servicio real (carpetas temporales en /tmp)…"
    (cd app && swift run -c release HomeSyncKitCheck "$ROOT/engine/target/release/homesyncd")
else
    echo "3/6 Pruebas omitidas (SKIP_CHECKS=1)"
fi

echo "4/6 Montando HomeSync.app…"
OUT="$ROOT/dist/HomeSync.app"
rm -rf "$OUT"
mkdir -p "$OUT/Contents/MacOS" "$OUT/Contents/Resources" "$OUT/Contents/Library/LaunchAgents"
cp app/Info.plist "$OUT/Contents/Info.plist"
cp app/Resources/AppIcon.icns "$OUT/Contents/Resources/AppIcon.icns"
cp "app/Resources/$AGENT_PLIST" "$OUT/Contents/Library/LaunchAgents/$AGENT_PLIST"
cp "$APP_BIN" "$OUT/Contents/MacOS/HomeSync"
cp engine/target/release/homesyncd "$OUT/Contents/MacOS/homesyncd"
# El disco del Mac no distingue mayúsculas: «homesync» pisaría a «HomeSync».
cp engine/target/release/homesync "$OUT/Contents/MacOS/homesync-cli"
plutil -lint "$OUT/Contents/Info.plist" "$OUT/Contents/Library/LaunchAgents/$AGENT_PLIST" >/dev/null

echo "5/6 Firmando…"
IDENTITY="${SIGN_IDENTITY:-}"
if [ -z "$IDENTITY" ]; then
    IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null | awk -F'"' '/Apple Development/ {print $2; exit}')"
fi
if [ -n "$IDENTITY" ]; then
    echo "    con «${IDENTITY}»"
else
    IDENTITY="-"
    echo "    AVISO: no hay certificado «Apple Development»; se firma ad hoc."
    echo "    macOS volverá a pedir permisos y la aprobación del servicio tras cada recompilación."
    echo "    Para evitarlo: Xcode › Ajustes › Cuentas › tu Apple ID › Gestionar certificados › + › Apple Development."
fi
codesign --force --timestamp=none --sign "$IDENTITY" --identifier "$BUNDLE_ID.daemon" "$OUT/Contents/MacOS/homesyncd"
codesign --force --timestamp=none --sign "$IDENTITY" --identifier "$BUNDLE_ID.cli" "$OUT/Contents/MacOS/homesync-cli"
codesign --force --timestamp=none --sign "$IDENTITY" "$OUT"
codesign --verify --strict "$OUT"

echo "6/6 Listo: $OUT"
if [ "$INSTALL" != "1" ]; then
    echo "Ábrela con:  open \"$OUT\""
    echo "Para el servicio en segundo plano, instálala:  ./scripts/build-app.sh --install"
    exit 0
fi

DEST="/Applications/HomeSync.app"
if [ -e "$DEST" ]; then
    CURRENT_ID="$(/usr/libexec/PlistBuddy -c 'Print CFBundleIdentifier' "$DEST/Contents/Info.plist" 2>/dev/null || true)"
    if [ "$CURRENT_ID" != "$BUNDLE_ID" ]; then
        echo "En $DEST hay otra app (identificador «${CURRENT_ID}»); no se toca." >&2
        exit 1
    fi
    echo "Cerrando la app instalada…"
    osascript -e "tell application id \"$BUNDLE_ID\" to quit" >/dev/null 2>&1 || true
    sleep 2
    echo "Sustituyendo ${DEST}…"
    rm -rf "$DEST"
fi
ditto "$OUT" "$DEST"
echo "Instalada en $DEST. Abriéndola…"
open "$DEST"
