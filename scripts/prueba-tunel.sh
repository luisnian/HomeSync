#!/bin/bash
# Prueba de la conexión con otro equipo, sin otro equipo: levanta un sshd
# propio en 127.0.0.1:2222 (como tu usuario, con su propia configuración en
# una carpeta temporal), un homesyncd con base de datos temporal y el mismo
# túnel que usa la app, con una clave limitada igual que la que añade
# install.sh --autorizar. Comprueba que:
#   - la API del servicio responde a través del túnel;
#   - esa clave no puede ejecutar órdenes.
# No toca ~/.ssh ni la configuración del sistema. Lo crea todo en /tmp y lo borra.
set -euo pipefail

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
T="$(mktemp -d /tmp/hs-tunel.XXXXXX)"
APP="$T/home/Library/Application Support/HomeSync"
mkdir -p "$T/ssh dir" "$APP" "$T/etc"
PIDS=()
cleanup() {
    for p in "${PIDS[@]:-}"; do kill "$p" 2>/dev/null || true; done
    [ -f "$T/etc/sshd.pid" ] && kill "$(cat "$T/etc/sshd.pid")" 2>/dev/null || true
    sleep 0.5
    rm -rf "$T"
}
trap cleanup EXIT

(cd engine && cargo build -q -p homesyncd -p homesync)
BIN="$ROOT/engine/target/debug"

ssh-keygen -q -t ed25519 -N "" -C "HomeSync@prueba" -f "$T/ssh dir/id_ed25519"
ssh-keygen -q -t ed25519 -N "" -f "$T/etc/hostkey"
echo "restrict,port-forwarding,command=\"/usr/bin/false\" $(cat "$T/ssh dir/id_ed25519.pub")" > "$T/etc/authorized_keys"
chmod 600 "$T/etc/authorized_keys"
cat > "$T/etc/sshd_config" <<EOF
Port 2222
ListenAddress 127.0.0.1
HostKey $T/etc/hostkey
AuthorizedKeysFile $T/etc/authorized_keys
PasswordAuthentication no
KbdInteractiveAuthentication no
StrictModes no
UsePAM no
PidFile $T/etc/sshd.pid
EOF
/usr/sbin/sshd -f "$T/etc/sshd_config" -E "$T/etc/sshd.log"

"$BIN/homesyncd" --db "$APP/homesync.db" --socket "$APP/homesyncd.sock" >/dev/null 2>&1 &
PIDS+=($!)
sleep 1

SSH=(ssh -T -F /dev/null -p 2222 -i "$T/ssh dir/id_ed25519" -o BatchMode=yes -o IdentitiesOnly=yes
     -o "UserKnownHostsFile=\"$T/ssh dir/known_hosts\"" -o StrictHostKeyChecking=accept-new -o ControlMaster=no)
"${SSH[@]}" -N -o ExitOnForwardFailure=yes -o StreamLocalBindUnlink=yes \
    -L "$T/local r.sock:$APP/homesyncd.sock" "$(whoami)@127.0.0.1" 2>"$T/ssh.err" &
PIDS+=($!)

OK=0
for _ in $(seq 1 30); do
    if "$BIN/homesync" --socket "$T/local r.sock" rpc system.config >"$T/out" 2>/dev/null; then OK=1; break; fi
    sleep 0.3
done
if [ "$OK" = 1 ] && grep -q '"hostname"' "$T/out"; then
    echo "  ok     la API responde a través del túnel"
else
    echo "  FALLO  el túnel no funciona:"; cat "$T/ssh.err" "$T/etc/sshd.log" 2>/dev/null; exit 1
fi

if "${SSH[@]}" "$(whoami)@127.0.0.1" 'echo PELIGRO' 2>/dev/null | grep -q PELIGRO; then
    echo "  FALLO  la clave de la app puede ejecutar órdenes"; exit 1
else
    echo "  ok     la clave de la app no puede ejecutar órdenes"
fi
echo "Túnel: todo correcto."
