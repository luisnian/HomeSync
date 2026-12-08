# ADR 0001 — Motor de un ciclo (Fase 2, incremento 1)

Fecha: 7 de diciembre de 2026 · Estado: aceptado

## Contexto

La propuesta de arquitectura de la Fase 1 fija un motor propio en Rust que
sigue la reconciliación a tres vías de Unison, con SQLite como estado y con
nueve invariantes de integridad. Este incremento construye el núcleo que
decide y ejecuta un ciclo completo, sin vigilancia en tiempo real ni servicio.

## Decisiones

1. **El reconciliador es una función pura** (`hs-reconcile`) y se prueba de
   forma exhaustiva: 540 combinaciones de base, A y B en ambos modos.
2. **La base guarda la fecha de cada lado por separado.** Cada lado solo se
   compara consigo mismo, así que el redondeo de fechas de exFAT o SMB y la
   diferencia de relojes entre equipos no provocan falsos cambios.
3. **El origen de una tarea unidireccional no recibe marcador.** Escribirlo
   violaría el invariante 2. El origen se protege así: debe existir, y si
   aparece vacío cuando la base tiene datos, el ciclo se detiene.
4. **Raíz vacía con base no vacía detiene el ciclo** en cualquier lado. Es la
   defensa contra un disco desmontado que deja su punto de montaje vacío.
   Vaciar una carpeta a propósito exige confirmación (`--allow-mass-delete`).
5. **Toda sustitución pasa por un diario de fases** (`staging`, `staged`,
   `versioning`, `old_versioned`). Al arrancar, las operaciones a medias se
   completan o se deshacen; nunca queda una ruta vacía por una caída.
6. **Conflictos:** la versión con fecha más reciente conserva el nombre y la
   otra se guarda como «nombre (conflicto Equipo AAAA-MM-DD HH.MM.SS).ext» en
   ambos lados. Se registra en la tabla `conflicts`.
7. **Cambio de tipo (archivo ↔ carpeta) y colisiones de mayúsculas** bloquean
   la ruta y todo lo que cuelga de ella hasta que el usuario decida.
8. **Una carpeta solo se elimina si está vacía** (`rmdir`); nunca se borra un
   árbol de forma recursiva.
9. **Un cerrojo por raíz escribible** (`.homesync/lock`) impide dos ciclos a la
   vez sobre la misma tarea.

10. **Renombrados (incremento 2):** una ruta sincronizada que desaparece en
    un lado y otra nueva con el mismo tamaño y fecha en ese mismo lado, con el
    otro lado intacto, es un renombrado si lo confirma el inodo o, si no, el
    hash del archivo nuevo frente al de la base. Se renombra en el otro lado:
    no se copia ni se borra nada y no cuenta para la guarda de borrado. Ante
    cualquier ambigüedad se vuelve a eliminar a versiones + copiar.

11. **Vigilancia (incremento 3):** FSEvents con cola de dispatch, eventos por
    archivo e `IgnoreSelf` (las escrituras del propio motor no generan
    eventos). Los eventos solo disparan un ciclo completo tras 2 s sin cambios;
    el ciclo vuelve a escanear y reconciliar, así que perder un evento solo
    retrasa la sincronización. Al arrancar siempre hay un ciclo completo, que
    cubre lo cambiado con la app cerrada; reanudar FSEvents por identificador
    queda disponible para cuando el escaneo completo sea caro.

12. **Límites de tiempo:** una llamada a un SMB caído no se puede interrumpir.
    Cada ciclo corre en su propio hilo y anota cada paso (por entrada escaneada
    y por bloque de 1 MiB copiado o leído). Si no avanza en 60 s, se da por
    bloqueado: se marca «en espera» y se pide cancelar; el hilo se detiene en
    su siguiente paso cuando la llamada vuelva, y hasta entonces conserva el
    cerrojo de la tarea, así que nada puede pisarlo.
13. **Protecciones extra:** espacio libre comprobado antes de cada copia
    (siempre quedan 256 MiB); archivos de iCloud sin descargar bloqueados en
    vez de descargarse o tomarse por borrados; archivos con bloqueo o diario al
    lado (`.lock`, `-wal`…), como un catálogo de Lightroom abierto, esperan a
    cerrarse.
14. **Servicio:** `homesyncd` mantiene todas las tareas con un único vigilante
    de FSEvents, un ciclo supervisado por tarea y una conexión SQLite por tarea.
    Una tarea nueva empieza en pausa hasta revisar su simulación. La API local
    es JSON-RPC 2.0 sobre socket Unix 0600 (`docs/protocol.md`).

## Pendiente para los siguientes incrementos

- Renombrar carpetas enteras de una vez (hoy: archivo a archivo, sin copias).
- Registro del servicio con SMAppService dentro de la app (Fase 4); suscripción a eventos en la API (hoy la app consulta el estado).
- Montaje automático de SMB con NetFS; renamex_np en lugar de apartar + renombrar en APFS.
- Detección de cambios con misma fecha y tamaño (usar también ctime/inode).
- Agrupar las transacciones del diario para acelerar la primera sincronización.
