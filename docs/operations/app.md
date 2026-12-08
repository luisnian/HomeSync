# La app HomeSync

## Compilar e instalar

En el Mac, desde la raíz del repositorio:

```bash
./scripts/build-app.sh             # compila, prueba y deja dist/HomeSync.app (no instala nada)
./scripts/build-app.sh --install   # además la instala en /Applications y la abre
```

Requisitos: Xcode con Swift 5.9 o posterior y Rust 1.89 o posterior.

Antes de montar la app, el guion ejecuta sus pruebas (`app/Sources/HomeSyncKitCheck`):
decodifican respuestas reales del servicio, comprueban la lógica de avisos y de
actualización y, después, arrancan un `homesyncd` propio con base de datos y carpetas
temporales en `/tmp` para recorrer toda la API que usa la app. No tocan la base de
datos ni las carpetas reales. Si alguna falla, no se genera la app.
`SKIP_CHECKS=1` las omite en una compilación rápida.

`--install` solo sustituye `/Applications/HomeSync.app` si es HomeSync (mismo
identificador); cierra la app instalada, copia la nueva y la abre.

## Firma

macOS reconoce a la app por su firma. Con un certificado **Apple Development**
la firma es estable entre compilaciones y macOS conserva los permisos y la
aprobación del servicio. Se crea gratis con tu Apple ID:

Xcode › Ajustes › Cuentas › + (Apple ID) › tu cuenta › Gestionar certificados… › + › Apple Development.

`build-app.sh` lo usa automáticamente. Sin él firma ad hoc y avisa: funciona,
pero macOS volverá a pedir permisos tras cada recompilación.
`SIGN_IDENTITY="…"` elige otro certificado.

## Cómo funciona (Fase 4)

- `homesyncd` es un agente de la sesión de macOS registrado por la app con
  `SMAppService` (`Contents/Library/LaunchAgents/es.luisnietofoto.homesync.agent.plist`).
  macOS lo arranca al iniciar sesión y lo relanza si sale. Sincroniza con la
  app cerrada.
- La app vive en la barra de menús. Solo tiene icono en el Dock con una ventana
  abierta. Al iniciar sesión (si se activa) arranca sin ventana.
- La app no sincroniza: consulta el servicio por la API local, muestra el estado
  y convierte sus avisos (`events.since`) en notificaciones.
- Si el servicio en segundo plano no está activado o aprobado, la app lanza su
  propio `homesyncd` mientras está abierta, como en la Fase 3, y lo avisa.
- Actualizar: al abrir una versión nueva, la app ve que el servicio en marcha es
  de otra compilación y le pide salir; macOS lanza el nuevo.
- Una copia fuera de `/Applications` (por ejemplo `dist/`) no registra el
  servicio ni sustituye al instalado.

Registro del servicio: `~/Library/Logs/HomeSync/homesyncd.log` (rota a 5 × 5 MB).
Datos: `~/Library/Application Support/HomeSync/`.

## Equipos (Fase 5)

Ajustes › Equipos añade otro Mac con el servicio (p. ej. el Mac mini, ver
`mac-mini.md`): nombre, nombre en la red (`mac-mini.local`) y usuario. La
app crea su propia clave SSH en `~/Library/Application Support/HomeSync/ssh`
y muestra la orden para autorizarla allí (`./install.sh --autorizar '…'`).
Esa clave queda limitada a reenviar la conexión con el servicio.

La app mantiene un túnel `ssh -N -L` por equipo (se relanza solo si se cae) y
el selector de la barra lateral cambia el equipo que se ve. Mientras se ve
otro equipo, todo funciona igual (asistente, simulación, conflictos,
versiones), salvo las acciones del Finder. Las carpetas se eligen con un
explorador propio, donde los volúmenes protegidos llevan candado y no pueden
ser destino. Los avisos de cada equipo llegan con su nombre delante.

En el asistente, las copias en un sentido pueden ser **copias coherentes**
(para Time Machine y otras copias de seguridad): se copia solo cuando el
origen lleva 15 minutos sin cambios, la guarda admite más eliminaciones (50 %,
hasta 20 000 por ciclo) y las eliminaciones son definitivas.

Prueba del túnel sin otro equipo: `./scripts/prueba-tunel.sh` (levanta un
sshd propio en 127.0.0.1:2222 y lo borra todo al acabar).

## Retirar HomeSync

1. App › Ajustes › «Desactivar el servicio…». Deja de sincronizar y desaparece de
   Ítems de inicio.
2. Salir de la app y llevar `/Applications/HomeSync.app` a la Papelera.
3. Opcional: borrar `~/Library/Application Support/HomeSync` (tareas, historial,
   avisos) y `~/Library/Logs/HomeSync`. Ningún archivo sincronizado ni las
   versiones guardadas en `.homesync/` de cada carpeta se tocan.
