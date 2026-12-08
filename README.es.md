# HomeSync

[English](README.md) · **Español**

**Tu nube privada, en casa.** HomeSync sincroniza carpetas entre tus Mac, tus
discos y tu NAS sin pasar por ninguna nube. Antes de tocar nada te enseña lo
que va a hacer, y está pensado para que nada se pierda.

**Web:** [luisnian.github.io/HomeSync](https://luisnian.github.io/HomeSync)

![HomeSync en un MacBook, gestionando las copias de un Mac mini](site/img/inicio.jpg)

## Qué hace

- **Sincroniza en ambos sentidos** (dos carpetas espejo) **o copia en un
  sentido** (el origen nunca se modifica).
- **Simulación antes de activar.** Cada tarea nueva empieza en pausa y muestra
  qué se copiará, qué ya es igual y qué se eliminará.
- **Versiones.** Lo eliminado o sustituido se guarda durante los días que
  elijas y se restaura con un clic.
- **Conflictos sin pérdidas.** Si un archivo cambia en los dos lados, se
  conservan las dos versiones y eliges después.
- **Guarda de borrados masivos.** Si de golpe desaparecen muchos archivos (un
  disco que se desmonta, una carpeta vaciada por error), el borrado se retiene
  y te avisa.
- **Volúmenes protegidos.** Discos como los de Time Machine solo pueden ser
  origen de una copia: HomeSync nunca escribe en ellos.
- **Copia coherente** para copias de seguridad: solo copia cuando el origen
  lleva un rato sin cambios, y repite si cambia mientras copia.
- **Varios Mac.** Un Mac que hace de servidor (p. ej. un Mac mini) ejecuta solo
  el servicio y se configura desde la app de otro Mac, por SSH.
- **En segundo plano.** El servicio sincroniza con la app cerrada y al iniciar
  sesión; la app vive en la barra de menús y solo avisa cuando hace falta.
- **Resistente a cortes.** Un diario de operaciones completa o deshace al
  arrancar lo que quedó a medias.
- **Discos externos y NAS (SMB).** Si un volumen no está, espera y reintenta.
- **Sin nube.** Sin cuentas ni servidores externos: tus datos no salen de tu red.

| | |
|---|---|
| ![Detalle de una sincronización](site/img/tarea.jpg) | ![Asistente para crear una sincronización](site/img/asistente.jpg) |

## Requisitos

- **App:** macOS 14 o posterior (el aspecto Liquid Glass, en macOS 26).
- **Servicio sin app** (Mac servidor): macOS 12 o posterior, Intel o Apple Silicon.
- **Para compilar:** Xcode o las Command Line Tools (Swift 5.9 o posterior) y
  [Rust](https://rustup.rs) 1.89 o posterior.

## Instalación

**Descarga:** baja `HomeSync-<versión>-universal.dmg` de la
[última versión](https://github.com/luisnian/HomeSync/releases/latest), ábrelo
y arrastra HomeSync a Aplicaciones. La app no está notarizada por Apple, así
que la primera vez macOS la bloquea: ve a Ajustes del Sistema › Privacidad y
seguridad y pulsa **Abrir igualmente**.

**Desde el código:** en el Mac,

```bash
git clone https://github.com/luisnian/HomeSync.git
cd HomeSync
./scripts/build-app.sh --install
```

El script compila el motor y la app, la prueba contra un servicio real en
carpetas temporales, la firma (con tu certificado «Apple Development» si lo
tienes; si no, ad hoc) y la instala en `/Applications`. Detalles en
[docs/operations/app.md](docs/operations/app.md).

Al abrirla, activa **Ajustes › Segundo plano** para que sincronice con la app
cerrada (macOS pedirá aprobarlo en Ítems de inicio).

Para generar el DMG tú mismo: `./scripts/build-dmg.sh`.

### Un Mac servidor sin app

Para un Mac mini u otro Mac que solo hace de servidor:
[docs/operations/mac-mini.md](docs/operations/mac-mini.md). En resumen:
`./scripts/build-mini.sh`, copiar el paquete al servidor, ejecutar
`install.sh` allí y añadir el equipo en **Ajustes › Equipos** de la app.

## Cómo se usa

1. **Nueva sincronización:** nombre, carpeta de origen, carpeta de destino,
   dirección y protección (qué hacer con lo eliminado, exclusiones, copia
   coherente).
2. **Revisa la simulación.** La tarea está en pausa: no se ha copiado nada.
3. **Actívala.** Desde ese momento vigila los cambios (FSEvents) y repasa todo
   cada pocos minutos (para lo que cambia directamente en un NAS).

Los conflictos, las versiones y el historial de cada tarea están en su
detalle; los avisos llegan como notificaciones de macOS.

### Desde la terminal

La app incluye la CLI (`HomeSync.app/Contents/MacOS/homesync-cli`), que habla
con el mismo servicio:

```bash
homesync task add --name Fotos --a ~/Fotos --b /Volumes/NAS/Fotos --label-a MacBook --label-b NAS
homesync plan Fotos            # simulación: no escribe nada
homesync resume Fotos          # activar
homesync history Fotos
homesync versions Fotos
homesync conflicts Fotos
homesync protect add /Volumes/TimeMachine
homesync rpc system.status     # cualquier método de la API local
```

Opciones de `task add`: `--mode one-way|two-way`,
`--delete-policy versions|keep|permanent`, `--retention-days N`,
`--exclude PATRÓN` (repetible), `--quiet-secs N` (copia coherente),
`--guard-percent N` y `--guard-max N` (guarda de borrados).

## Principios de seguridad

- Nada se copia sin una simulación previa: las tareas nuevas nacen en pausa.
- Las copias en un sentido nunca escriben en el origen (ni siquiera su
  carpeta interna).
- Lo que nunca se sincronizó no se toca: en la primera pasada, lo que solo
  existe en el destino se queda como está.
- Cada copia se escribe aparte y se coloca de forma atómica; si el archivo
  cambió mientras tanto, no se pisa.
- Una raíz que aparece vacía (un disco sin montar) no se interpreta como
  «borrarlo todo».
- Los volúmenes protegidos se comprueban al crear la tarea y antes de cada
  ciclo.

## Arquitectura

Un motor en Rust y una app SwiftUI que habla con él por una API local
JSON-RPC sobre un socket Unix ([protocolo](docs/protocol.md)). La
reconciliación es a tres vías (estado anterior, lado A, lado B) y es una
función pura, probada de forma exhaustiva y con pruebas de propiedades.

```
engine/
  crates/hs-core       Tipos de dominio (rutas NFC, metadatos, tareas, rutas protegidas)
  crates/hs-reconcile  Reconciliación a tres vías (función pura)
  crates/hs-scan       Escaneo en paralelo, exclusiones, colisiones de nombres
  crates/hs-fs         Copia atómica, versiones, hash BLAKE3, sin salir de la raíz
  crates/hs-volumes    Marcadores de raíz y disponibilidad de volúmenes
  crates/hs-store      SQLite (WAL): tareas, base, diario de operaciones, historial, avisos
  crates/hs-exec       Alta de tareas, ciclo de sincronización, copia coherente
  crates/hs-watch      Vigilancia de cambios (FSEvents en macOS)
  crates/hs-service    Servicio: todas las tareas, supervisión y reintentos
  crates/hs-ipc        API local JSON-RPC sobre socket Unix
  bin/homesyncd        Servicio residente (agente de macOS)
  bin/homesync         CLI
app/
  Sources/HomeSync     App SwiftUI (barra de menús, asistente, equipos remotos)
  Sources/HomeSyncKit  Cliente de la API, modelos, túnel SSH
  Sources/HomeSyncKitCheck  Pruebas de la app contra un servicio real
scripts/               Compilar la app y el paquete del servidor, pruebas reales
site/                  Web (GitHub Pages)
docs/                  Protocolo, decisiones de arquitectura y operación
```

## Pruebas

```bash
cd engine
cargo test                                   # todo el motor
HOMESYNC_PROPTEST_CASES=3000 cargo test -p hs-exec --test props --release
cd ../app && swift run -c release HomeSyncKitCheck   # app contra un servicio real
./scripts/prueba-tunel.sh                    # conexión entre equipos (sshd propio en 127.0.0.1)
```

Todas trabajan en carpetas temporales y con su propia base de datos: no tocan
tus carpetas ni tu configuración.

## Estado

Proyecto personal, en uso diario en un MacBook y un Mac mini con discos
externos y recursos de red. Las fases 1 a 4 (motor, app, servicio y avisos)
están cerradas; la 5 (varios Mac) está en prueba real.

## Licencia

[MIT](LICENSE) © 2026 Luis Nieto.

---

HomeSync no está afiliado ni respaldado por Apple. Mac, macOS y Time Machine
son marcas de Apple Inc.
