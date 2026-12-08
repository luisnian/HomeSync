# Prueba real de HomeSync: MacBook ↔ NAS

Prueba el motor con tus equipos reales sin tocar tus datos. Tarda unos
10-15 minutos y necesita unos 4 GB libres en el MacBook y en el NAS.

## Qué toca y qué no

- Crea **dos carpetas nuevas** llamadas `HomeSync-prueba-FECHA`, una dentro de
  la carpeta del MacBook que elijas y otra dentro de la del NAS. Solo trabaja
  dentro de ellas.
- Usa su propia base de datos temporal. No instala nada, no arranca ningún
  servicio y no toca Time Machine, BACKUP ni el Mac mini.
- Al terminar deja las dos carpetas para que las mires; bórralas cuando quieras.

## 1. Descargar los programas

En GitHub: repositorio **HomeSync** → pestaña **Actions** → **paquete-macos**
→ la ejecución más reciente en verde → al final, **Artifacts** →
`homesync-macos-arm64`. Se descarga un zip.

En la Terminal (ajusta la ruta si lo descargaste en otro sitio):

```
cd ~/Downloads
unzip homesync-macos-arm64.zip
tar -xzf homesync-macos-arm64.tar.gz
cd homesync-macos-arm64
xattr -dr com.apple.quarantine .
./homesync --version
```

`xattr` quita la marca de «descargado de internet»; sin ella macOS no deja
abrir programas que no están firmados por un desarrollador de Apple.

**Si no hay paquete** (GitHub a veces no tiene Macs libres para generarlo),
compílalo tú en el MacBook. Instala Rust con la orden oficial de
https://rustup.rs y después:

```
git clone https://github.com/luisnian/HomeSync.git
cd HomeSync/engine && cargo build --release
mkdir -p ~/homesync-prueba && cp target/release/homesync target/release/homesyncd ../scripts/prueba-real.sh ~/homesync-prueba/
cd ~/homesync-prueba
```

## 2. Montar el NAS

En el Finder: **Ir → Conectarse al servidor** → `smb://IP-DEL-NAS` y
monta el volumen donde quieras hacer la prueba. Aparecerá en `/Volumes/`.

## 3. Lanzar la prueba

```
./prueba-real.sh ~/Documents /Volumes/NOMBRE-DEL-VOLUMEN
```

Cambia `NOMBRE-DEL-VOLUMEN` por el que veas en el Finder. La prueba hace sola
los pasos 1 a 11 y al final te pide dos cosas a mano:

- **Paso 12:** expulsar el volumen del NAS y volver a montarlo.
- **Paso 13:** apagar la Wi-Fi a mitad de una copia y volver a encenderla.

Puedes saltar cualquiera de los dos escribiendo `s`.

## 4. Resultado

Al final verás algo como `Resultado: 39 correctas, 0 fallidas` (32 si saltas los pasos manuales) y la ruta de
un informe completo. Si algo falla, el informe dice qué y por qué: pásamelo.

Las pruebas de tiempo real (paso 11) pueden tardar hasta 5 minutos en ver
lo escrito directamente en el NAS, porque eso se detecta con una comprobación
periódica.
