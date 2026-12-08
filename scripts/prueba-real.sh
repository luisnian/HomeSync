#!/bin/bash
# Prueba real de HomeSync entre una carpeta del MacBook y otra del NAS.
#
# Uso:  ./prueba-real.sh <carpeta en el MacBook> <carpeta en el NAS> [--auto]
#
# Solo trabaja dentro de dos carpetas NUEVAS que crea él mismo
# («HomeSync-prueba-FECHA») dentro de las que indiques. No toca nada más,
# ni usa la base de datos ni el servicio de HomeSync que tengas en marcha.
# Con --auto se saltan los pasos que piden desconectar el NAS a mano.

set -u

if [ $# -lt 2 ]; then
    echo "Uso: $0 <carpeta en el MacBook> <carpeta en el NAS> [--auto]"
    echo "Ejemplo: $0 ~/Documents /Volumes/SSD1TB"
    exit 2
fi

PADRE_A="$1"
PADRE_B="$2"
AUTO=0
[ "${3:-}" = "--auto" ] && AUTO=1
GRANDE_MB="${GRANDE_MB:-1024}"
MUCHOS="${MUCHOS:-5000}"
STALL="${STALL:-20}"
RESCAN="${RESCAN:-300}"

DIR_SCRIPT="$(cd "$(dirname "$0")" && pwd)"
if [ -n "${HOMESYNC_BIN:-}" ]; then
    BIN="$HOMESYNC_BIN"
elif [ -x "$DIR_SCRIPT/homesync" ]; then
    BIN="$DIR_SCRIPT/homesync"
else
    BIN="$(command -v homesync || true)"
fi
if [ -z "$BIN" ] || [ ! -x "$BIN" ]; then
    echo "No encuentro el programa homesync junto a este guion."
    exit 2
fi

for p in "$PADRE_A" "$PADRE_B"; do
    if [ ! -d "$p" ]; then
        echo "No existe la carpeta: $p (¿está montado el volumen del NAS?)"
        exit 2
    fi
done

SELLO="$(date +%Y%m%d-%H%M%S)"
A="$(cd "$PADRE_A" && pwd)/HomeSync-prueba-$SELLO"
B="$(cd "$PADRE_B" && pwd)/HomeSync-prueba-$SELLO"
TRABAJO="$(mktemp -d "${TMPDIR:-/tmp}/homesync-prueba.XXXXXX")"
INFORME="$TRABAJO/informe.txt"
export HOMESYNC_DB="$TRABAJO/hs.db"
export HOMESYNC_SOCKET="$TRABAJO/sin-servicio.sock"
mkdir "$A" "$B" || exit 2

OK=0
FALLOS=0
SALIDA=""
CODIGO=0

registro() { echo "$@" | tee -a "$INFORME"; }

hs() {
    SALIDA="$("$BIN" --stall-secs "$STALL" "$@" 2>&1)"
    CODIGO=$?
    { echo "\$ homesync $*"; echo "$SALIDA"; echo "(código $CODIGO)"; } >>"$INFORME"
    return 0
}

comprueba() {
    local nombre="$1"
    shift
    if "$@"; then
        registro "  ✔ $nombre"
        OK=$((OK + 1))
    else
        registro "  ✘ $nombre"
        FALLOS=$((FALLOS + 1))
    fi
}

# Compara por nombre lógico (los acentos pueden estar codificados distinto en
# el NAS, como hace macOS) y por contenido, con el propio verificador.
iguales() { "$BIN" verify prueba-real >>"$INFORME" 2>&1; }
contiene() { echo "$SALIDA" | grep -q "$1"; }
codigo_es() { [ "$CODIGO" -eq "$1" ]; }
cuenta() { echo "$SALIDA" | sed -n "s/.* \([0-9][0-9]*\) $1.*/\1/p" | head -1; }
en_versiones() { find "$1/.homesync/versions" -name "$2" 2>/dev/null | grep -q .; }
pausa() {
    if [ "$AUTO" -eq 1 ]; then return 1; fi
    echo
    echo ">>> $1"
    printf "    Pulsa Intro cuando esté hecho (o escribe s para saltar este paso): "
    read -r r
    [ "$r" != "s" ]
}
seccion() { registro; registro "== $1"; }
cronometro() { date +%s; }

registro "Prueba real de HomeSync — $(date)"
registro "MacBook: $A"
registro "NAS:     $B"
registro "Informe completo: $INFORME"

seccion "1. Alta, simulación y primera sincronización"
mkdir -p "$A/Viaje/Día 1" "$A/Café"
echo "primera nota" >"$A/nota.txt"
echo "menú del día" >"$A/Café/menú.txt"
for i in 1 2 3 4 5; do head -c 200000 /dev/urandom >"$A/Viaje/Día 1/foto$i.jpg"; done
echo "basura" >"$A/.DS_Store"
hs task add --name prueba-real --mode two-way --a "$A" --b "$B" --label-a MacBook --label-b NAS
comprueba "se crea la tarea" codigo_es 0
hs plan prueba-real
comprueba "la simulación lista las copias" contiene "copiar MacBook → NAS"
comprueba "la simulación no escribe nada" test -z "$(ls -A "$B" | grep -v '^.homesync$')"
hs sync prueba-real
comprueba "primera sincronización sin errores" codigo_es 0
comprueba "ambos lados iguales" iguales
comprueba ".DS_Store no se copia" test ! -e "$B/.DS_Store"

seccion "2. Cambio hecho en el NAS llega al MacBook"
echo "editado en el NAS" >>"$B/nota.txt"
hs sync prueba-real
comprueba "la edición llega al MacBook" grep -q "editado en el NAS" "$A/nota.txt"

seccion "3. Renombrar una carpeta no copia nada"
mv "$A/Viaje" "$A/Viaje Islandia 2026"
hs sync prueba-real
comprueba "se renombra en el NAS" test -d "$B/Viaje Islandia 2026/Día 1"
comprueba "la carpeta antigua desaparece" test ! -e "$B/Viaje"
comprueba "0 archivos copiados" test "$(cuenta copiados)" = "0"
comprueba "ambos lados iguales" iguales

seccion "4. Eliminar guarda una versión"
rm "$A/Café/menú.txt"
hs sync prueba-real
comprueba "se elimina en el NAS" test ! -e "$B/Café/menú.txt"
comprueba "queda en la zona de versiones del NAS" en_versiones "$B" "men*.txt"

seccion "5. Conflicto: los dos lados cambian el mismo archivo"
echo "versión MacBook" >"$A/nota.txt"
sleep 1
echo "versión NAS, más reciente" >"$B/nota.txt"
hs sync prueba-real
comprueba "se detecta un conflicto" test "$(cuenta conflictos)" = "1"
comprueba "la copia de conflicto está en los dos lados" sh -c "ls '$A' | grep -q conflicto && ls '$B' | grep -q conflicto"
comprueba "ambos lados iguales" iguales

seccion "6. Archivo grande (${GRANDE_MB} MB)"
dd if=/dev/urandom of="$A/grande.bin" bs=1048576 count="$GRANDE_MB" 2>/dev/null
t0=$(cronometro)
hs sync prueba-real
t1=$(cronometro)
registro "  tiempo: $((t1 - t0)) s"
comprueba "copia sin errores" codigo_es 0
comprueba "contenido idéntico byte a byte" cmp -s "$A/grande.bin" "$B/grande.bin"

seccion "7. Miles de archivos ($MUCHOS)"
mkdir -p "$A/muchos"
i=0
while [ $i -lt "$MUCHOS" ]; do
    echo "archivo $i" >"$A/muchos/f$i.txt"
    i=$((i + 1))
done
t0=$(cronometro)
hs sync prueba-real
t1=$(cronometro)
registro "  tiempo: $((t1 - t0)) s"
comprueba "sin errores" codigo_es 0
comprueba "ambos lados iguales" iguales
t0=$(cronometro)
hs sync prueba-real
t1=$(cronometro)
registro "  pasada sin cambios: $((t1 - t0)) s"

seccion "8. Catálogo de Lightroom abierto"
echo "catálogo v1" >"$A/Catalogo.lrcat"
hs sync prueba-real
echo "catálogo v2 a medio guardar" >"$A/Catalogo.lrcat"
: >"$A/Catalogo.lrcat.lock"
hs sync prueba-real
comprueba "abierto: no se copia" grep -q "v1" "$B/Catalogo.lrcat"
comprueba "el bloqueo no viaja al NAS" test ! -e "$B/Catalogo.lrcat.lock"
rm "$A/Catalogo.lrcat.lock"
hs sync prueba-real
comprueba "cerrado: se copia" grep -q "v2" "$B/Catalogo.lrcat"

seccion "9. Guarda de borrado masivo"
rm -r "$A/muchos"
hs sync prueba-real
comprueba "se detiene y pide confirmación" contiene "Detenido por seguridad"
comprueba "no se borró nada en el NAS" test -e "$B/muchos/f0.txt"
hs sync prueba-real --allow-mass-delete
comprueba "con confirmación se elimina" test ! -e "$B/muchos"
comprueba "lo eliminado queda en versiones" en_versiones "$B" "f0.txt"

seccion "10. Corte brusco a mitad de una copia"
dd if=/dev/urandom of="$A/grande2.bin" bs=1048576 count="$GRANDE_MB" 2>/dev/null
"$BIN" --stall-secs "$STALL" sync prueba-real >>"$INFORME" 2>&1 &
pid=$!
sleep 2
kill -9 $pid 2>/dev/null
wait $pid 2>/dev/null
comprueba "nunca queda un archivo a medias en su sitio" sh -c "[ ! -e '$B/grande2.bin' ] || cmp -s '$A/grande2.bin' '$B/grande2.bin'"
hs sync prueba-real
comprueba "la siguiente sincronización lo completa" cmp -s "$A/grande2.bin" "$B/grande2.bin"
comprueba "ambos lados iguales" iguales

seccion "11. Tiempo real (watch)"
"$BIN" --stall-secs "$STALL" watch prueba-real --debounce-ms 500 --rescan-secs "$RESCAN" >>"$INFORME" 2>&1 &
wpid=$!
sleep 3
echo "nuevo en tiempo real" >"$A/tiempo-real.txt"
n=0
while [ ! -e "$B/tiempo-real.txt" ] && [ $n -lt 30 ]; do sleep 1; n=$((n + 1)); done
comprueba "un archivo nuevo llega solo en menos de 30 s ($n s)" test -e "$B/tiempo-real.txt"
echo "respuesta desde el NAS" >"$B/desde-nas.txt"
n=0
while [ ! -e "$A/desde-nas.txt" ] && [ $n -lt $((RESCAN + 30)) ]; do sleep 1; n=$((n + 1)); done
registro "  (lo escrito directamente en el NAS se detecta por comprobación periódica: $n s)"
comprueba "lo escrito en el NAS también llega" test -e "$A/desde-nas.txt"
kill $wpid 2>/dev/null
wait $wpid 2>/dev/null

seccion "12. Pasos manuales: NAS desconectado"
if pausa "Expulsa en el Finder el volumen del NAS (o desconecta el cable de red del Mac mini)."; then
    echo "nuevo sin NAS" >"$A/sin-nas.txt"
    hs sync prueba-real
    comprueba "detecta que el NAS no está y no hace nada" contiene "No disponible"
    comprueba "el MacBook queda intacto" test -e "$A/nota.txt"
    if pausa "Vuelve a montar el volumen del NAS (o reconecta el cable)."; then
        hs sync prueba-real
        comprueba "al volver, sincroniza lo pendiente" test -e "$B/sin-nas.txt"
        comprueba "ambos lados iguales" iguales
    fi
else
    registro "  (paso saltado)"
fi

seccion "13. Pasos manuales: la red cae a mitad de una copia"
if pausa "Prepárate para apagar la Wi-Fi del MacBook cuando se te pida (si el MacBook va por cable, desconéctalo)."; then
    dd if=/dev/urandom of="$A/grande3.bin" bs=1048576 count="$GRANDE_MB" 2>/dev/null
    "$BIN" --stall-secs "$STALL" sync prueba-real >"$TRABAJO/corte.txt" 2>&1 &
    pid=$!
    sleep 2
    echo ">>> APAGA LA RED AHORA. Esperando a que HomeSync lo detecte (hasta $((STALL + 60)) s)…"
    n=0
    while kill -0 $pid 2>/dev/null && [ $n -lt $((STALL + 60)) ]; do sleep 1; n=$((n + 1)); done
    cat "$TRABAJO/corte.txt" >>"$INFORME"
    comprueba "HomeSync no se queda colgado ($n s)" sh -c "! kill -0 $pid 2>/dev/null"
    kill -9 $pid 2>/dev/null
    if pausa "Vuelve a activar la red y comprueba que el volumen del NAS está montado."; then
        hs sync prueba-real
        comprueba "al volver, el archivo llega completo" cmp -s "$A/grande3.bin" "$B/grande3.bin"
        comprueba "ambos lados iguales" iguales
    fi
else
    registro "  (paso saltado)"
fi

registro
registro "== Resultado: $OK correctas, $FALLOS fallidas"
registro "Informe completo: $INFORME"
registro "Carpetas de prueba (puedes borrarlas cuando quieras):"
registro "  $A"
registro "  $B"
[ "$FALLOS" -eq 0 ]
