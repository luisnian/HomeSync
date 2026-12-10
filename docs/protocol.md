# API local de `homesyncd` (protocolo 1)

JSON-RPC 2.0, un mensaje por línea, sobre un socket Unix con permisos 0600:
`~/Library/Application Support/HomeSync/homesyncd.sock`. La app solo muestra lo
que devuelve el servicio; no guarda estado propio.

Prueba rápida desde la terminal: `homesync rpc system.status`.

| Método | Parámetros | Devuelve |
| --- | --- | --- |
| `system.status` | — | `protocol`, `version`, `exe` y `exe_mtime_ms` (ejecutable en marcha: la app lo compara con el suyo para actualizar), `pid` y `tasks`: estado de cada tarea |
| `system.reload` | — | Vuelve a leer tareas y pausas |
| `system.config` | — | `hostname` (nombre del equipo), `home` y `protected`: rutas protegidas de este equipo |
| `fs.volumes` | — | Discos montados (`/` y `/Volumes/*`): `name`, `path`, `protected`, `total` y `free` en bytes |
| `fs.list` | `path` (absoluta), `hidden` | Subcarpetas de `path`: `path`, `parent`, `protected`, `truncated` (más de 2000) y `entries` (`name`, `path`, `protected`) |
| `fs.mkdir` | `path` (absoluta; su carpeta superior debe existir) | Crea una carpeta nueva; nunca dentro de una ruta protegida |
| `system.shutdown` | — | Sale ordenadamente (da hasta 15 s a los ciclos en curso). Con el agente de macOS, launchd lo vuelve a lanzar: así se actualiza |
| `events.since` | `seq` (último aviso visto; 0 = todos), `limit` | `last_seq` y `events`: `seq`, `ts`, `task_id`, `task_name`, `kind` = `conflict`/`guard`/`error`/`unavailable`/`recovered`, `message`, `count` |
| `guard.confirm` | `task` | Aplica el borrado masivo retenido, siempre que no haya más eliminaciones que las que se vieron |
| `guard.discard` | `task` | No borra: en ambos sentidos recupera lo borrado en el lado donde se borró; en un sentido lo conserva en el destino y deja de seguirlo |
| `task.list` | — | Configuración de cada tarea |
| `task.create` | `name`, `a`, `b`, `mode` (`one-way`/`two-way`), `label_a`, `label_b`, `delete_policy` (`versions`/`keep`/`permanent`), `retention_days`, `exclusions`, `quiet_secs` (copia coherente), `guard_percent`, `guard_max` | La tarea creada, **en pausa**. Se rechaza si escribiría en una ruta protegida |
| `task.plan` | `task` (nombre o id) | Simulación: `actions` (`path`, `action`, `kind` = copy/mkdir/delete/rmdir/rename/conflict, `to` = lado A/B, `size` en bytes), `already_equal`, `blocked`, `outcome` |
| `task.resume` / `task.pause` | `task` | Activa o pausa la tarea |
| `task.runNow` | `task` | Sincroniza ya |
| `task.update` | `task` y cualquiera de `name`, `label_a`, `label_b`, `delete_policy`, `retention_days`, `exclusions`, `quiet_secs`, `guard_percent`, `guard_max` | La tarea actualizada (carpetas y modo no se cambian) |
| `task.remove` | `task` | Retira la tarea; no borra ningún archivo ni versión |
| `history.list` | `task`, `limit` | Registro reciente |
| `conflict.list` | `task` | Conflictos abiertos: `id`, `path`, `conflict_path`, `winner`, rutas completas en A |
| `conflict.resolve` | `task`, `id`, `keep` = `original` (la más reciente), `copy` (la otra) o `both` | Lo descartado pasa a versiones |
| `version.list` | `task` | Versiones recuperables: `id`, `original`, `reason`, `stored`, fechas |
| `version.restore` | `task`, `id` | Devuelve la versión a su sitio; lo que hubiera allí pasa a versiones |

Cada tarea en `system.status` trae además `files` (archivos sincronizados),
mientras sincroniza `progress_done` y `progress_total` (acciones del ciclo) y,
con un borrado masivo retenido, `guard_deletes` y `guard_total`.

Avisos (`events.since`): se guardan en la base de datos y se numeran sin
huecos. `conflict` tras un ciclo con conflictos (`count` = cuántos); `guard`
al retenerse un borrado masivo (una vez por recuento); `error` al pasar a error
o a «requiere acción» (p. ej. permiso de macOS denegado); `unavailable` cuando
una carpeta lleva más de 30 minutos sin acceso (`--unavailable-alert-secs`);
`recovered` cuando una tarea que avisó vuelve a estar al día.

Estados de una tarea (`state`): `al-dia`, `sincronizando`, `en-espera` (volumen
ausente o sin respuesta), `esperando` (copia coherente: el origen ha cambiado
hace poco o durante la copia; se reintenta solo cuando lleve `quiet_secs` sin
cambios), `bloqueado` (rutas que necesitan atención),
`requiere-accion` (guarda de borrado masivo o permiso de macOS denegado), `pausada`, `error`. `message`
explica el motivo en español.

Errores: códigos JSON-RPC estándar; `-32000` para fallos del servicio, con el
motivo en `message`.

## Rutas protegidas y copia coherente

Las rutas protegidas (`homesync protect add|remove|list`) son discos o carpetas
en los que HomeSync nunca escribe: solo pueden ser el **origen** de una tarea
en un sentido. Se comprueba al crear la tarea y antes de cada ciclo; en el
origen de una copia en un sentido no se escribe ni la marca de raíz.

Copia coherente (`quiet_secs` > 0): pensada para copiar discos de Time Machine
u otras copias de seguridad. El ciclo solo copia si el origen lleva ese tiempo
sin cambios (fecha más reciente de su árbol); si cambia mientras se copia, se
vuelve a pasar cuando se calme. La simulación no espera.

## Primera pasada con un destino ya lleno

En una copia **en un sentido**, la primera vez que una ruta está en los dos
lados (p. ej. un destino que llenó FreeFileSync), mismo tamaño y misma fecha
(± 2 s) bastan para darlos por iguales sin leerlos. Es el criterio de
FreeFileSync y rsync; el riesgo aceptado es que un destino distinto con el
mismo tamaño y fecha no se corrija hasta que cambie el origen, que nunca se
toca. En **ambos sentidos** se compara siempre el contenido. Cuando hay que
leer archivos para compararlos, se leen 8 a la vez.

## Equipos remotos

La app se conecta a un `homesyncd` de otro Mac (p. ej. el Mac mini) a través
de un túnel SSH que reenvía un socket local al socket remoto. El protocolo es
el mismo; las rutas que devuelven `fs.*` y `task.*` son las del equipo remoto.

## Puente de estado de solo lectura (opcional)

Para que un panel de la red local (p. ej. HomeDock) vea el estado sin acceso
al socket. Apagado por defecto; se activa con dos opciones de `homesyncd`:

```
homesyncd --status-listen 192.168.1.114:8082 --status-token-file ~/Library/Application\ Support/HomeSync/status.token
```

(o `HOMESYNC_STATUS_LISTEN` y `HOMESYNC_STATUS_TOKEN_FILE`).

- Solo IPv4 privada con puerto; `0.0.0.0` se rechaza al arrancar.
- El token vive en un fichero con permisos 0600 y al menos 32 caracteres
  visibles. Se envía como `Authorization: Bearer <token>`.
- Solo `GET /status` y `GET /events?since=N&limit=N` (máx. 200). Cualquier otra
  ruta, 404; otro método, 405. `Host` debe ser exactamente `IP:puerto`.
- Solo consulta `system.status`, `system.config` y `events.since`: no reenvía
  el RPC, así que no puede crear, pausar, sincronizar ni confirmar nada.
- Sin rutas: no salen `root_a`, `root_b`, `home`, `exe` ni las rutas protegidas,
  y en los textos cada ruta absoluta se reduce a `…/último-componente`. De
  `blocked` y `errors` solo sale el recuento.
- Es HTTP sin cifrar: pensado para la LAN doméstica, con datos solo de lectura.

`/status` → `bridge`, `hostname`, `protocol`, `version` y `tasks` (`id`, `name`,
`mode`, `paused`, `state`, `message`, `last_cycle_at`, `last_cycle_age_secs`, `last_counts`, `files`,
`progress_done`, `progress_total`, `guard_deletes`, `guard_total`, `blocked`,
`errors`). `/events` → `last_seq` y `events` (`seq`, `ts`, `task_name`, `kind`,
`message`, `count`).
