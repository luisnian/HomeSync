//! Vigilancia de cambios en carpetas.
//!
//! En macOS usa FSEvents directamente (sin dependencias): eventos por archivo,
//! sin los de nuestro propio proceso y con la posibilidad de reanudar desde
//! un identificador de evento. En otros sistemas, `watch` devuelve
//! `Unsupported` y quien llama debe sondear periódicamente.
//!
//! Los eventos son pistas, no la verdad: el motor siempre vuelve a escanear y
//! reconciliar. Perder un evento solo retrasa una sincronización.

use hs_core::{RelPath, RESERVED_DIR};
use std::path::{Component, Path, PathBuf};

#[cfg(target_os = "macos")]
mod fsevents;

/// Banderas de un evento (valores de FSEvents).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags(pub u32);

impl Flags {
    pub const MUST_SCAN_SUBDIRS: u32 = 0x1;
    pub const USER_DROPPED: u32 = 0x2;
    pub const KERNEL_DROPPED: u32 = 0x4;
    pub const IDS_WRAPPED: u32 = 0x8;
    pub const HISTORY_DONE: u32 = 0x10;
    pub const ROOT_CHANGED: u32 = 0x20;
    pub const MOUNT: u32 = 0x40;
    pub const UNMOUNT: u32 = 0x80;
    pub const CREATED: u32 = 0x100;
    pub const REMOVED: u32 = 0x200;
    pub const RENAMED: u32 = 0x800;
    pub const MODIFIED: u32 = 0x1000;
    pub const IS_FILE: u32 = 0x10000;
    pub const IS_DIR: u32 = 0x20000;

    pub fn has(self, bit: u32) -> bool {
        self.0 & bit != 0
    }

    /// El sistema perdió eventos o cambió algo estructural: hay que escanear todo.
    pub fn needs_full_scan(self) -> bool {
        self.has(Self::MUST_SCAN_SUBDIRS)
            || self.has(Self::USER_DROPPED)
            || self.has(Self::KERNEL_DROPPED)
            || self.has(Self::IDS_WRAPPED)
            || self.has(Self::ROOT_CHANGED)
            || self.has(Self::MOUNT)
            || self.has(Self::UNMOUNT)
    }
}

#[derive(Clone, Debug)]
pub struct Event {
    /// Ruta absoluta (real, sin enlaces) afectada.
    pub path: PathBuf,
    pub flags: Flags,
    /// Identificador de evento, para reanudar.
    pub id: u64,
}

/// Lote de eventos entregado de una vez.
#[derive(Clone, Debug, Default)]
pub struct Batch {
    pub events: Vec<Event>,
}

/// Vigilante activo; se detiene al soltarlo.
pub struct Watcher {
    #[cfg(target_os = "macos")]
    inner: fsevents::Stream,
}

impl Watcher {
    /// Espera a que se entreguen los eventos pendientes (útil en pruebas).
    pub fn flush(&self) {
        #[cfg(target_os = "macos")]
        self.inner.flush();
    }
}

/// Empieza a vigilar `paths`. `since` reanuda desde un identificador de
/// evento (`None` = desde ahora). Los lotes llegan por `tx`.
pub fn watch(
    paths: &[PathBuf],
    since: Option<u64>,
    latency: std::time::Duration,
    tx: std::sync::mpsc::Sender<Batch>,
) -> std::io::Result<Watcher> {
    #[cfg(target_os = "macos")]
    {
        Ok(Watcher { inner: fsevents::Stream::start(paths, since, latency, tx)? })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (paths, since, latency, tx);
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "vigilancia en tiempo real no disponible en este sistema"))
    }
}

/// Identificador del último evento del sistema (para reanudar después).
pub fn current_event_id() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        Some(fsevents::current_event_id())
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Qué parte de una raíz afecta un evento.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Affects {
    /// Fuera de la raíz o en la carpeta interna de HomeSync: se ignora.
    Nothing,
    /// La propia raíz.
    Root,
    /// Una ruta dentro de la raíz.
    Path(RelPath),
}

pub fn affects(root: &Path, event_path: &Path) -> Affects {
    let Ok(rel) = event_path.strip_prefix(root) else {
        return Affects::Nothing;
    };
    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(n) => match n.to_str() {
                Some(s) => parts.push(s),
                None => return Affects::Root, // nombre raro: que decida un escaneo completo
            },
            _ => return Affects::Nothing,
        }
    }
    if parts.is_empty() {
        return Affects::Root;
    }
    if parts[0] == RESERVED_DIR {
        return Affects::Nothing;
    }
    match RelPath::new(&parts.join("/")) {
        Ok(p) => Affects::Path(p),
        Err(_) => Affects::Root,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clasifica_rutas() {
        let root = Path::new("/Users/ana/Fotos");
        assert_eq!(affects(root, Path::new("/Users/ana/Fotos")), Affects::Root);
        assert_eq!(affects(root, Path::new("/Users/ana/Fotos/.homesync/tmp/1.tmp")), Affects::Nothing);
        assert_eq!(affects(root, Path::new("/Users/ana/Otra/x")), Affects::Nothing);
        assert_eq!(affects(root, Path::new("/Users/ana/Fotos2/x")), Affects::Nothing);
        assert_eq!(
            affects(root, Path::new("/Users/ana/Fotos/Viaje/cafe\u{301}.jpg")),
            Affects::Path(RelPath::new("Viaje/café.jpg").unwrap())
        );
    }

    #[test]
    fn banderas() {
        assert!(Flags(Flags::MUST_SCAN_SUBDIRS).needs_full_scan());
        assert!(Flags(Flags::UNMOUNT).needs_full_scan());
        assert!(!Flags(Flags::CREATED | Flags::IS_FILE).needs_full_scan());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn sin_fsevents_avisa() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let e = watch(&[PathBuf::from("/tmp")], None, std::time::Duration::from_millis(100), tx).err().unwrap();
        assert_eq!(e.kind(), std::io::ErrorKind::Unsupported);
    }
}
