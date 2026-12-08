#!/bin/bash
# Genera la imagen de disco para publicar una versión:
#   dist/HomeSync-<versión>-<arquitecturas>.dmg   (la app, para arrastrar a Aplicaciones)
#   dist/HomeSync-<versión>-<arquitecturas>.dmg.sha256
#
#   ./scripts/build-dmg.sh
#
# Compila con build-app.sh (pruebas incluidas) para Apple Silicon e Intel si
# puede (UNIVERSAL=0 para solo este Mac). No instala nada.
#
# La app no está notarizada por Apple (hace falta el programa de desarrolladores
# de pago): en otro Mac, la primera vez hay que abrirla desde Ajustes del
# Sistema › Privacidad y seguridad › «Abrir igualmente». El DMG lleva un
# «Léeme» con los pasos.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"

UNIVERSAL="${UNIVERSAL:-1}" ./scripts/build-app.sh

APP="$ROOT/dist/HomeSync.app"
VERSION="$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$APP/Contents/Info.plist")"
ARCHS="$(lipo -archs "$APP/Contents/MacOS/HomeSync")"
case "$ARCHS" in
    *arm64*x86_64*|*x86_64*arm64*) LABEL="universal" ;;
    *) LABEL="$(echo "$ARCHS" | tr ' ' '-')" ;;
esac
DMG="$ROOT/dist/HomeSync-${VERSION}-${LABEL}.dmg"

echo "Montando la imagen de disco…"
STAGE="$(mktemp -d /tmp/hs-dmg.XXXXXX)"
trap 'rm -rf "$STAGE"' EXIT
ditto "$APP" "$STAGE/HomeSync.app"
ln -s /Applications "$STAGE/Applications"
cat > "$STAGE/Léeme - Read me.txt" <<TXT
HomeSync ${VERSION}

ES
1. Arrastra HomeSync a la carpeta Applications (Aplicaciones).
2. Ábrela. Como no está notarizada por Apple, macOS no la abrirá la primera vez:
   ve a Ajustes del Sistema › Privacidad y seguridad, baja hasta «HomeSync se
   ha bloqueado…» y pulsa «Abrir igualmente».
3. En HomeSync › Ajustes, activa «Sincronizar en segundo plano» y apruébalo en
   Ítems de inicio si macOS lo pide.
Más información: https://luisnian.github.io/HomeSync

EN
1. Drag HomeSync to the Applications folder.
2. Open it. Since it is not notarized by Apple, macOS will block it the first
   time: go to System Settings › Privacy & Security, scroll to "HomeSync was
   blocked…" and click "Open Anyway".
3. In HomeSync › Ajustes (Settings), turn on «Sincronizar en segundo plano»
   (sync in the background) and approve it in Login Items if asked.
More information: https://luisnian.github.io/HomeSync/en/
TXT

rm -f "$DMG"
hdiutil create -quiet -volname "HomeSync ${VERSION}" -srcfolder "$STAGE" -fs HFS+ -format UDZO -ov "$DMG"

IDENTITY="${SIGN_IDENTITY:-}"
if [ -z "$IDENTITY" ]; then
    IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null | awk -F'"' '/Apple Development/ {print $2; exit}')"
fi
if [ -n "$IDENTITY" ]; then
    codesign --force --timestamp=none --sign "$IDENTITY" "$DMG"
fi
hdiutil verify -quiet "$DMG"
(cd "$ROOT/dist" && shasum -a 256 "$(basename "$DMG")" > "$(basename "$DMG").sha256")

echo
echo "Listo: dist/$(basename "$DMG") (${ARCHS}, $(du -h "$DMG" | cut -f1 | tr -d ' '))"
echo "Súbelo a una versión nueva en GitHub junto con su .sha256 (y, si quieres,"
echo "dist/HomeSync-mini.zip de build-mini.sh para un Mac servidor sin app)."
