# Prueba real de la Fase 4

Solo con carpetas de prueba (`~/HomeSyncPrueba/Mac` ↔ `/Volumes/SSD1TB/HomeSyncPrueba`).
Anota en cada paso si sale como se espera.

## 0. Preparación (una vez)

- Certificado Apple Development en Xcode (ver `app.md`, «Firma»).
- `./scripts/build-app.sh --install`: las pruebas en verde, la app abierta desde
  `/Applications`.
- En la ventana de bienvenida: «Continuar» con las tres opciones. Aprobar
  HomeSync en Ajustes del Sistema › General › Ítems de inicio si lo pide.
- App › Ajustes: «Sincronizar en segundo plano» activo; «Ejecutable» en
  `/Applications/HomeSync.app/…`.

## 1. Con la app cerrada

1. Salir de la app desde la barra de menús.
2. Cambiar `~/HomeSyncPrueba/Mac/a.txt`.
3. En unos segundos debe estar en el NAS. Comprobar con
   `cat /Volumes/SSD1TB/HomeSyncPrueba/Mac/a.txt`.

## 2. Inicio de sesión

1. Cerrar sesión (o reiniciar) y volver a entrar.
2. El icono de HomeSync aparece en la barra de menús, sin ventana ni Dock.
3. Un cambio hecho antes de cerrar sesión (con el servicio parado) se sincroniza solo.

## 3. El servicio se cae

1. `pkill -x homesyncd`
2. En unos 10 s vuelve: App › Ajustes › «Proceso» muestra otro número.

## 4. Avisos

1. Conflicto: pausar, cambiar `b.txt` en los dos lados, reanudar → notificación
   «Conflicto en …»; pulsarla abre Conflictos.
2. Borrado masivo: pausar, borrar 25 archivos de prueba en el NAS
   (crear antes 30 con `for i in $(seq 1 30); do echo $i > ~/HomeSyncPrueba/Mac/n$i.txt; done`),
   reanudar → notificación «Borrado retenido»; en el detalle, «Ver qué se
   eliminaría» y después «Descartar y recuperar»: vuelven los 25.
3. Volumen ausente: expulsar el NAS 30 minutos → notificación; al montarlo,
   «vuelve a estar al día».

## 5. Actualizar sin volver a pedir permisos

1. `./scripts/build-app.sh --install` otra vez.
2. La app nueva reinicia el servicio (Ajustes › «Proceso» cambia).
3. macOS no vuelve a pedir permisos ni aprobación.

## 6. Retirar

1. Ajustes › «Desactivar el servicio…».
2. Ya no aparece en Ítems de inicio; `pgrep -x homesyncd` no devuelve nada tras salir de la app.
3. Volver a activarlo para seguir usando HomeSync.
