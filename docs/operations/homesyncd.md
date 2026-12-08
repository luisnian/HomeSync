# Probar `homesyncd` a mano (sin instalar nada)

Mientras no exista la app (Fase 3) ni el registro automático del servicio
(Fase 4), el servicio se arranca desde la terminal y se para con Ctrl+C.
Usa siempre carpetas de prueba y una base de datos aparte.

```
cd engine && cargo build --release
export HOMESYNC_DB=/tmp/hs-prueba/hs.db
export HOMESYNC_SOCKET=/tmp/hs-prueba/hs.sock
mkdir -p /tmp/hs-prueba/MacBook

# Terminal 1
target/release/homesyncd

# Terminal 2
target/release/homesync task add --name prueba --mode two-way \
  --a /tmp/hs-prueba/MacBook --b "/Volumes/SSD1TB/HomeSync-prueba" \
  --label-a MacBook --label-b NAS
target/release/homesync plan prueba
target/release/homesync resume prueba
target/release/homesync status
```

Las tareas nuevas empiezan en pausa: se activan tras revisar la simulación.
Pararlo en cualquier momento es seguro: lo que quede a medias se recupera en el
siguiente arranque.
