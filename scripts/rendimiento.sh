#!/bin/bash
# Mide la velocidad de HomeSync entre una carpeta del Mac y otra del NAS.
#
# Uso:  ./scripts/rendimiento.sh <carpeta en el Mac> <carpeta en el NAS>
#
# Crea dos carpetas NUEVAS «HomeSync-rendimiento-FECHA» dentro de las que
# indiques y solo trabaja en ellas, con una base de datos temporal: no usa ni
# toca el servicio de HomeSync que tengas en marcha. Al final dice cómo
# borrarlas (no las borra él).
set -u

if [ $# -lt 2 ]; then
    echo "Uso: $0 <carpeta en el Mac> <carpeta en el NAS>"
    echo "Ejemplo: $0 ~ /Volumes/SSD1TB"
    exit 2
fi

RAIZ="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${HOMESYNC_BIN:-}"
for c in "$RAIZ/engine/target/release/homesync" "/Applications/HomeSync.app/Contents/MacOS/homesync-cli"; do
    if [ -z "${BIN}" ] && [ -x "${c}" ]; then BIN="${c}"; fi
done
if [ -z "${BIN}" ]; then
    echo "No encuentro homesync: compila antes con ./scripts/build-app.sh"
    exit 2
fi
for p in "$1" "$2"; do
    [ -d "${p}" ] || { echo "No existe la carpeta: ${p}"; exit 2; }
done

SELLO="$(date +%Y%m%d-%H%M%S)"
A="$(cd "$1" && pwd)/HomeSync-rendimiento-${SELLO}"
B="$(cd "$2" && pwd)/HomeSync-rendimiento-${SELLO}"
TRABAJO="$(mktemp -d "${TMPDIR:-/tmp}/homesync-rendimiento.XXXXXX")"
export HOMESYNC_DB="${TRABAJO}/hs.db"
export HOMESYNC_SOCKET="${TRABAJO}/sin-servicio.sock"
mkdir "${A}" "${B}" || exit 2

RESUMEN=""
mide() {
    local nombre="$1"
    local t0 t1 salida
    t0=$(date +%s)
    salida="$("${BIN}" sync rendimiento 2>&1)"
    t1=$(date +%s)
    local tiempos
    tiempos="$(echo "${salida}" | grep '^Tiempos:' | tail -1)"
    printf '%-45s %5d s   %s\n' "${nombre}" "$((t1 - t0))" "${tiempos#Tiempos: }"
    RESUMEN="${RESUMEN}$(printf '%-45s %5d s   %s' "${nombre}" "$((t1 - t0))" "${tiempos#Tiempos: }")"$'\n'
    if echo "${salida}" | grep -q "ERROR"; then
        echo "${salida}" | grep "ERROR" | head -5
    fi
}

echo "Versión: $("${BIN}" --version)"
echo "Mac: ${A}"
echo "NAS: ${B}"
echo
"${BIN}" task add --name rendimiento --mode two-way --a "${A}" --b "${B}" --label-a Mac --label-b NAS >/dev/null
# Un archivo para que ninguna raíz quede vacía.
echo "inicio" >"${A}/inicio.txt"
"${BIN}" sync rendimiento >/dev/null 2>&1

mkdir -p "${A}/una-carpeta"
for i in $(seq 1 5000); do echo "archivo ${i}" >"${A}/una-carpeta/f${i}.txt"; done
mide "5.000 archivos pequeños en una carpeta"
mide "pasada sin cambios (5.000)"

for d in $(seq 1 50); do
    mkdir -p "${A}/carpetas/c${d}"
    for i in $(seq 1 100); do echo "archivo ${d}-${i}" >"${A}/carpetas/c${d}/f${i}.txt"; done
done
mide "5.000 archivos en 50 carpetas"
mide "pasada sin cambios (10.000)"

mkdir -p "${A}/fotos"
for i in $(seq 1 100); do dd if=/dev/urandom of="${A}/fotos/foto${i}.raw" bs=1048576 count=10 2>/dev/null; done
mide "100 archivos de 10 MB (1 GB)"

echo "cambio" >>"${A}/una-carpeta/f1.txt"
mide "1 cambio entre 10.100 archivos"

echo
echo "Comprobando que los dos lados son idénticos…"
if "${BIN}" verify rendimiento >/dev/null 2>&1; then echo "  idénticos"; else echo "  DIFERENCIAS: revisa con  ${BIN} verify rendimiento"; fi

{
    echo "HomeSync — rendimiento ($(date '+%Y-%m-%d %H:%M'))"
    "${BIN}" --version
    echo
    printf '%s' "${RESUMEN}"
} >"${TRABAJO}/rendimiento.txt"
echo
echo "Resumen guardado en ${TRABAJO}/rendimiento.txt"
echo "Para borrar las carpetas de prueba cuando quieras:"
echo "  rm -rf \"${A}\" \"${B}\""
