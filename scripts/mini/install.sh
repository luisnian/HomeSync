#!/bin/bash
# Instala (o actualiza) el servicio HomeSync en este Mac, sin app.
# Se ejecuta en el Mac mini, como tu usuario (no hace falta sudo), desde la
# carpeta del paquete:
#
#   ./install.sh                         instala o actualiza el servicio
#   ./install.sh --autorizar 'CLAVE'     además autoriza la clave de la app del otro Mac
#   PROTEGER="/Volumes/TM:/Volumes/Copias" ./install.sh
#                                        además protege esos volúmenes (se suman a los ya protegidos)
#   ESTADO="192.168.1.114:8082" ./install.sh
#                                        además activa el puente de estado de solo lectura para un
#                                        panel de la red (p. ej. HomeDock); crea el token si no existe.
#                                        Se conserva entre instalaciones. ESTADO=no lo desactiva.
#
# Qué hace (y nada más):
#   - copia homesyncd y homesync a ~/Library/Application Support/HomeSync/bin
#   - protege los volúmenes de PROTEGER (HomeSync nunca escribirá en ellos)
#   - crea el agente ~/Library/LaunchAgents/es.luisnietofoto.homesync.mini.plist
#     y lo arranca (se inicia con tu sesión y se relanza si sale)
#   - con --autorizar, añade a ~/.ssh/authorized_keys una clave limitada a reenviar
#     la conexión con el servicio: no puede abrir una terminal ni ejecutar órdenes
# No crea ninguna tarea: se configuran desde la app del MacBook.
set -euo pipefail

LABEL="es.luisnietofoto.homesync.mini"
SUPPORT="$HOME/Library/Application Support/HomeSync"
BIN="$SUPPORT/bin"
PLIST="$HOME/Library/LaunchAgents/${LABEL}.plist"
SOCK="$SUPPORT/homesyncd.sock"
LOG="$HOME/Library/Logs/HomeSync/homesyncd.log"
# Volúmenes que solo pueden ser origen de una copia, separados por «:». Los ya
# protegidos se conservan entre instalaciones.
PROTEGER="${PROTEGER:-}"
# Puente de estado de solo lectura (opcional): IP:puerto de la red local, o «no» para quitarlo.
ESTADO="${ESTADO:-}"
STATUS_LISTEN_FILE="$SUPPORT/status.listen"
STATUS_TOKEN_FILE="$SUPPORT/status.token"

KEY=""
while [ $# -gt 0 ]; do
    case "$1" in
        --autorizar) KEY="${2:-}"; shift 2 ;;
        *) echo "Opción desconocida: $1" >&2; exit 2 ;;
    esac
done

HERE="$(cd "$(dirname "$0")" && pwd)"
for f in homesyncd homesync; do
    [ -x "$HERE/$f" ] || { echo "Falta ${f} junto a install.sh" >&2; exit 1; }
done

echo "1/5 Comprobando este Mac…"
echo "    macOS $(sw_vers -productVersion), $(uname -m), usuario ${USER}"

echo "2/5 Deteniendo la versión anterior (si la hay)…"
DOMAIN="gui/$(id -u)"
launchctl bootout "${DOMAIN}/${LABEL}" 2>/dev/null || launchctl unload "$PLIST" 2>/dev/null || true
# bootout es asíncrono: hasta que launchd no da de baja el servicio, un
# bootstrap nuevo falla («Input/output error») y el servicio no vuelve.
for _ in $(seq 1 30); do
    launchctl print "${DOMAIN}/${LABEL}" >/dev/null 2>&1 || break
    sleep 1
done
# Un ciclo o una simulación largos pueden tardar en soltar el servicio: se
# espera hasta 30 s y, si sigue, se le obliga a salir (no hay nada a medias que
# perder: el diario de operaciones completa o deshace lo pendiente al arrancar).
for _ in $(seq 1 30); do
    pgrep -qf "$BIN/homesyncd" || break
    sleep 1
done
if pgrep -qf "$BIN/homesyncd"; then
    echo "    la versión anterior no sale sola; se detiene"
    pkill -KILL -f "$BIN/homesyncd" || true
    sleep 1
fi

echo "3/5 Copiando el servicio…"
mkdir -p "$BIN" "$HOME/Library/LaunchAgents"
# Se borra antes de copiar: sobrescribir un ejecutable firmado en el mismo
# archivo hace que macOS lo mate al arrancar («Killed: 9», OS_REASON_EXEC),
# porque conserva en caché la firma anterior de ese archivo.
rm -f "$BIN/homesyncd" "$BIN/homesync"
cp "$HERE/homesyncd" "$HERE/homesync" "$BIN/"
chmod 755 "$BIN/homesyncd" "$BIN/homesync"
xattr -d com.apple.quarantine "$BIN/homesyncd" "$BIN/homesync" 2>/dev/null || true

echo "4/5 Volúmenes protegidos…"
OLDIFS="$IFS"; IFS=":"
for v in $PROTEGER; do
    IFS="$OLDIFS"
    [ -n "$v" ] || continue
    "$BIN/homesync" protect add "$v" >/dev/null
    [ -d "$v" ] || echo "    ${v} no está montado ahora; queda protegido igual"
    IFS=":"
done
IFS="$OLDIFS"
"$BIN/homesync" protect list | sed 's/^/    /'

STATUS_ARGS=""
if [ "$ESTADO" = "no" ]; then
    rm -f "$STATUS_LISTEN_FILE"
    echo "    puente de estado desactivado"
elif [ -n "$ESTADO" ]; then
    case "$ESTADO" in
        0.0.0.0:*|*[!0-9.:]*|"") echo "ESTADO debe ser IP:puerto de la red local (nunca 0.0.0.0)" >&2; exit 1 ;;
    esac
    echo "$ESTADO" > "$STATUS_LISTEN_FILE"
fi
if [ -f "$STATUS_LISTEN_FILE" ]; then
    if [ ! -s "$STATUS_TOKEN_FILE" ]; then
        (umask 077; openssl rand -hex 32 > "$STATUS_TOKEN_FILE")
        echo "    token del puente creado en $STATUS_TOKEN_FILE"
    fi
    chmod 600 "$STATUS_TOKEN_FILE"
    STATUS_ARGS="        <string>--status-listen</string>
        <string>$(cat "$STATUS_LISTEN_FILE")</string>
        <string>--status-token-file</string>
        <string>${STATUS_TOKEN_FILE}</string>"
    echo "    puente de estado (solo lectura) en $(cat "$STATUS_LISTEN_FILE")"
fi

cat > "$PLIST" <<PLISTEOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>${LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>${BIN}/homesyncd</string>
${STATUS_ARGS}
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ThrottleInterval</key>
    <integer>10</integer>
    <key>ProcessType</key>
    <string>Standard</string>
</dict>
</plist>
PLISTEOF
plutil -lint "$PLIST" >/dev/null

echo "5/5 Arrancando…"
STARTED=0
for _ in 1 2 3 4 5; do
    if launchctl bootstrap "$DOMAIN" "$PLIST" 2>"$SUPPORT/launchctl.err"; then STARTED=1; break; fi
    # Ya cargado: basta con relanzarlo.
    if launchctl kickstart -k "${DOMAIN}/${LABEL}" 2>/dev/null; then STARTED=1; break; fi
    sleep 2
done
if [ "$STARTED" != "1" ]; then
    echo "macOS no ha aceptado el servicio:" >&2
    cat "$SUPPORT/launchctl.err" >&2
    exit 1
fi
rm -f "$SUPPORT/launchctl.err"
OK=0
for _ in $(seq 1 60); do
    if "$BIN/homesync" rpc system.status >/dev/null 2>&1; then OK=1; break; fi
    sleep 0.5
done
if [ "$OK" != "1" ]; then
    echo "El servicio no responde. Últimas líneas del registro (${LOG}):" >&2
    tail -n 15 "$LOG" >&2 2>/dev/null || true
    exit 1
fi
echo "    servicio en marcha ($("$BIN/homesync" rpc system.config | tr -d '\n' | sed 's/.*"hostname": *"\([^"]*\)".*/\1/'))"

if [ -n "$KEY" ]; then
    case "$KEY" in
        ssh-ed25519\ *) ;;
        *) echo "La clave no parece una clave ssh-ed25519; no se ha autorizado." >&2; exit 1 ;;
    esac
    mkdir -p "$HOME/.ssh"
    chmod 700 "$HOME/.ssh"
    LINE="restrict,port-forwarding,command=\"/usr/bin/false\" ${KEY}"
    if grep -qF "$KEY" "$HOME/.ssh/authorized_keys" 2>/dev/null; then
        echo "La clave de la app ya estaba autorizada."
    else
        echo "$LINE" >> "$HOME/.ssh/authorized_keys"
        chmod 600 "$HOME/.ssh/authorized_keys"
        echo "Clave de la app autorizada (solo para conectar con el servicio)."
    fi
fi

echo
echo "Listo. Falta, una sola vez, en Ajustes del Sistema › Seguridad y privacidad ›"
echo "Privacidad › Acceso total al disco: añadir ${BIN}/homesyncd"
echo "(Cmd+Mayús+G para escribir la ruta) y reiniciar el servicio con ./install.sh."
