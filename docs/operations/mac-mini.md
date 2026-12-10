# HomeSync en otro Mac sin app (p. ej. un Mac mini)

Un Mac que hace de servidor (por ejemplo un Mac mini con discos externos) puede
ejecutar solo el servicio `homesyncd`, sin app. Todo se configura desde la app
de otro Mac, que se conecta por SSH. El paquete funciona en Mac con Intel o
Apple Silicon y macOS 12 o posterior.

## Una sola vez, en el Mac servidor

1. **Sesión remota**: Preferencias del Sistema › Compartir › Sesión remota,
   activada y con acceso «solo estos usuarios» → tu usuario.
2. **Inicio de sesión**: el servicio vive en tu sesión, así que ese Mac debe
   iniciar sesión solo al arrancar (Usuarios y grupos › Opciones › Inicio de
   sesión automático).

## Compilar e instalar (desde el Mac con la app)

```bash
rustup target add x86_64-apple-darwin      # solo la primera vez (servidor con Intel)
./scripts/build-mini.sh                     # prueba, compila y firma → dist/HomeSync-mini.zip
scp dist/HomeSync-mini.zip USUARIO@SERVIDOR.local:
ssh USUARIO@SERVIDOR.local 'rm -rf HomeSync-mini && ditto -x -k HomeSync-mini.zip . && cd HomeSync-mini && ./install.sh'
```

Para proteger volúmenes en los que HomeSync nunca debe escribir (por ejemplo,
discos de Time Machine), indícalos la primera vez; se conservan después:

```bash
... && PROTEGER="/Volumes/TimeMachine:/Volumes/Copias" ./install.sh
```

`install.sh` copia el servicio a `~/Library/Application Support/HomeSync/bin`,
protege los volúmenes de `PROTEGER`, crea el agente
`es.luisnietofoto.homesync.mini` y lo arranca. No crea tareas ni toca ningún
disco.

Después, una vez: Preferencias del Sistema › Seguridad y privacidad ›
Privacidad › **Acceso total al disco** → añadir
`~/Library/Application Support/HomeSync/bin/homesyncd` (Cmd+Mayús+G para
escribir la ruta). Sin ese permiso macOS no deja leer algunos volúmenes.

Actualizar: repetir `build-mini.sh`, `scp` e `install.sh` (conserva tareas,
historial, volúmenes protegidos y permiso de disco).

Retirar: `./uninstall.sh` (no borra archivos, base de datos ni registro).

## Comprobar a mano (en el servidor)

```bash
H="$HOME/Library/Application Support/HomeSync"
"$H/bin/homesync" rpc system.status
"$H/bin/homesync" protect list
tail -f ~/Library/Logs/HomeSync/homesyncd.log
```

## Conexión desde la app

En la app: Ajustes › Equipos → nombre, equipo en la red (`servidor.local`) y
usuario. La app genera su propia clave SSH y muestra la orden para
autorizarla (`./install.sh --autorizar 'ssh-ed25519 …'`). Esa clave solo
puede reenviar la conexión con el servicio: no abre una terminal ni ejecuta
órdenes (`scripts/prueba-tunel.sh` lo comprueba).

## Estado para un panel de la red (opcional)

Para verlo desde HomeDock u otro panel, `homesyncd` puede ofrecer un puente de
solo lectura (ver `docs/protocol.md`). Se activa al instalar, con la IP del
Mac mini (nunca `0.0.0.0`):

```bash
ESTADO="192.168.1.114:8082" ./install.sh
```

`install.sh` crea el token (`~/Library/Application Support/HomeSync/status.token`,
permisos 600) y añade las opciones al agente; se conservan al actualizar.
Para ver el token y copiarlo al panel: `cat "$HOME/Library/Application Support/HomeSync/status.token"`.
Para quitarlo: `ESTADO=no ./install.sh`. Sin `ESTADO` el puente no existe.
