#!/bin/bash
# Retira el servicio HomeSync de este Mac. No borra ningún archivo sincronizado,
# ni la base de datos ni el registro (están en ~/Library/Application Support/HomeSync).
set -euo pipefail

LABEL="es.luisnietofoto.homesync.mini"
PLIST="$HOME/Library/LaunchAgents/${LABEL}.plist"
BIN="$HOME/Library/Application Support/HomeSync/bin"

launchctl bootout "gui/$(id -u)/${LABEL}" 2>/dev/null || launchctl unload "$PLIST" 2>/dev/null || true
rm -f "$PLIST"
rm -f "$BIN/homesyncd" "$BIN/homesync"
rmdir "$BIN" 2>/dev/null || true
echo "Servicio retirado. Si autorizaste la clave de la app, quita su línea (contiene «HomeSync@») de ~/.ssh/authorized_keys."
