//! Acciones que pide el usuario desde la app: resolver conflictos, restaurar
//! versiones y retirar tareas. Cada una toma el cerrojo de la tarea (como un
//! ciclo), deja las cosas listas en un lado y la siguiente sincronización lo
//! propaga al otro. Nada se borra: lo descartado va a la zona de versiones.

use crate::cycle::lock_roots;
use hs_core::{Mode, RelPath, Side, TaskConfig};
use hs_store::{Effects, HistoryRecord, Level, Store, StoreError, VersionRecord};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum ManageError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("E/S: {0}")]
    Io(#[from] io::Error),
    #[error("la tarea está sincronizando; inténtalo en unos segundos")]
    Busy,
    #[error("no existe: {0}")]
    NotFound(String),
    #[error("no disponible: {0}")]
    Unavailable(String),
}

/// Qué versión se queda tras un conflicto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// La que conserva el nombre original (la más reciente).
    Original,
    /// La copia de conflicto, que pasa a ocupar el nombre original.
    ConflictCopy,
    /// Las dos, tal como están.
    Both,
}

impl Keep {
    pub fn parse(s: &str) -> Option<Keep> {
        match s {
            "original" => Some(Keep::Original),
            "copy" => Some(Keep::ConflictCopy),
            "both" => Some(Keep::Both),
            _ => None,
        }
    }
}

fn version_rel(tag: &str, rel: &Path) -> PathBuf {
    let now = chrono::Local::now();
    PathBuf::from(hs_core::RESERVED_DIR)
        .join("versions")
        .join(now.format("%Y-%m-%d").to_string())
        .join(format!("{}-{tag}", now.format("%H%M%S%3f")))
        .join(rel)
}

fn writable_side(task: &TaskConfig) -> Side {
    match task.mode {
        Mode::TwoWay => Side::A,
        Mode::OneWay => Side::B,
    }
}

fn check_available(task: &TaskConfig, side: Side) -> Result<(), ManageError> {
    match hs_volumes::check_root(task.root(side), &task.id, true) {
        hs_volumes::Availability::Available => Ok(()),
        hs_volumes::Availability::Unavailable(why) => Err(ManageError::Unavailable(why)),
    }
}

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// Resuelve un conflicto abierto.
pub fn resolve_conflict(store: &mut Store, task: &TaskConfig, id: i64, keep: Keep) -> Result<(), ManageError> {
    let c = store.open_conflict(&task.id, id)?.ok_or_else(|| ManageError::NotFound(format!("conflicto {id}")))?;
    let side = writable_side(task);
    check_available(task, side)?;
    let _locks = lock_roots(task)?.ok_or(ManageError::Busy)?;
    let root = task.root(side).to_path_buf();
    let original = RelPath::new(&c.path).map_err(|e| ManageError::NotFound(e.to_string()))?;
    let copy = RelPath::new(&c.conflict_path).map_err(|e| ManageError::NotFound(e.to_string()))?;
    let (orig_abs, copy_abs) = (root.join(original.as_str()), root.join(copy.as_str()));
    let mut fx = Effects::default();
    let resolution = match keep {
        Keep::Both => "ambas",
        Keep::Original => {
            if exists(&copy_abs) {
                let v = version_rel("conflicto", Path::new(copy.as_str()));
                hs_fs::move_aside(&copy_abs, &root.join(&v), true)?;
                fx.versions.push(VersionRecord { side, original: copy.clone(), stored: v, reason: "conflicto descartado", size: None, hash: None });
            }
            "original"
        }
        Keep::ConflictCopy => {
            if !exists(&copy_abs) {
                return Err(ManageError::NotFound(c.conflict_path.clone()));
            }
            if exists(&orig_abs) {
                let v = version_rel("conflicto", Path::new(original.as_str()));
                hs_fs::move_aside(&orig_abs, &root.join(&v), true)?;
                fx.versions.push(VersionRecord { side, original: original.clone(), stored: v, reason: "conflicto descartado", size: None, hash: None });
            }
            fs::rename(&copy_abs, &orig_abs)?;
            hs_fs::sync_parent(&orig_abs);
            "copia"
        }
    };
    fx.history.push(HistoryRecord {
        level: Level::Info,
        kind: "conflict-resolved",
        path: Some(original),
        message: match keep {
            Keep::Both => "conflicto resuelto: se conservan las dos versiones".into(),
            Keep::Original => "conflicto resuelto: se conserva la versión más reciente; la otra pasa a versiones".into(),
            Keep::ConflictCopy => "conflicto resuelto: se recupera la otra versión; la más reciente pasa a versiones".into(),
        },
    });
    store.commit(task, None, fx)?;
    store.resolve_conflict(id, resolution)?;
    Ok(())
}

/// Devuelve una versión guardada a su ruta original. Si allí hay otro
/// archivo, ese pasa antes a versiones.
pub fn restore_version(store: &mut Store, task: &TaskConfig, id: i64) -> Result<RelPath, ManageError> {
    let v = store.version(&task.id, id)?.ok_or_else(|| ManageError::NotFound(format!("versión {id}")))?;
    if !task.writable(v.side) {
        return Err(ManageError::Unavailable("esa versión está en un lado de solo lectura".into()));
    }
    check_available(task, v.side)?;
    let _locks = lock_roots(task)?.ok_or(ManageError::Busy)?;
    let root = task.root(v.side).to_path_buf();
    if !v.stored.starts_with(Path::new(hs_core::RESERVED_DIR).join("versions")) {
        return Err(ManageError::NotFound("ruta de versión no válida".into()));
    }
    let src = root.join(&v.stored);
    if !exists(&src) {
        return Err(ManageError::NotFound("el archivo de la versión ya no está".into()));
    }
    let original = RelPath::new(&v.original).map_err(|e| ManageError::NotFound(e.to_string()))?;
    let dst_rel = PathBuf::from(original.as_str());
    let dst = root.join(&dst_rel);
    let mut fx = Effects::default();
    if exists(&dst) {
        let vr = version_rel("restaurar", &dst_rel);
        hs_fs::move_aside(&dst, &root.join(&vr), true)?;
        fx.versions.push(VersionRecord { side: v.side, original: original.clone(), stored: vr, reason: "sustituido al restaurar", size: None, hash: None });
    }
    if let Some(parent) = dst_rel.parent().filter(|p| !p.as_os_str().is_empty()) {
        hs_fs::ensure_dirs(&root, parent).map_err(|e| ManageError::Io(io::Error::other(e.to_string())))?;
    }
    fs::rename(&src, &dst)?;
    hs_fs::sync_parent(&dst);
    fx.history.push(HistoryRecord {
        level: Level::Info,
        kind: "restore",
        path: Some(original.clone()),
        message: format!("versión restaurada en {}", task.label(v.side)),
    });
    store.commit(task, None, fx)?;
    store.delete_version(v.id)?;
    Ok(original)
}

/// Retira una tarea: borra su configuración y su registro y quita los
/// marcadores. No toca ningún archivo del usuario ni las versiones guardadas.
pub fn remove_task(store: &mut Store, task: &TaskConfig) -> Result<(), ManageError> {
    let _locks = lock_roots(task).ok().flatten();
    store.remove_task(&task.id)?;
    for side in [Side::A, Side::B] {
        if task.writable(side)
            && let Ok(Some(m)) = hs_volumes::read_marker(task.root(side))
            && m.task_id == task.id
        {
            let _ = fs::remove_file(hs_volumes::marker_path(task.root(side)));
        }
    }
    Ok(())
}
