//! Marcadores de raíz y disponibilidad de extremos.
//!
//! Cada raíz en la que HomeSync escribe lleva `.homesync/root.json` con el
//! identificador de su tarea. Sin ese marcador no se ejecuta nada: así un
//! disco desmontado (que deja una carpeta vacía) nunca parece un borrado.

use hs_core::Side;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MARKER: &str = "root.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    pub format: u32,
    pub task_id: String,
    pub side: String,
    pub created_at: String,
}

#[derive(Debug, thiserror::Error)]
pub enum VolumeError {
    #[error("E/S: {0}")]
    Io(#[from] io::Error),
    #[error("marcador ilegible: {0}")]
    BadMarker(String),
    #[error("la carpeta ya pertenece a otra tarea ({0})")]
    OtherTask(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    Available,
    Unavailable(String),
}

pub fn marker_path(root: &Path) -> PathBuf {
    hs_fs::internal_dir(root).join(MARKER)
}

pub fn read_marker(root: &Path) -> Result<Option<Marker>, VolumeError> {
    match fs::read(marker_path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| VolumeError::BadMarker(e.to_string())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Escribe el marcador de forma atómica. Falla si la raíz ya es de otra tarea.
pub fn write_marker(root: &Path, task_id: &str, side: Side) -> Result<(), VolumeError> {
    if let Some(m) = read_marker(root)? {
        if m.task_id == task_id {
            return Ok(());
        }
        return Err(VolumeError::OtherTask(m.task_id));
    }
    let dir = hs_fs::internal_dir(root);
    fs::create_dir_all(&dir)?;
    let m = Marker {
        format: 1,
        task_id: task_id.to_string(),
        side: side.as_str().to_string(),
        created_at: chrono::Utc::now().to_rfc3339(),
    };
    let tmp = dir.join(format!("{MARKER}.tmp"));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(serde_json::to_string_pretty(&m).expect("serializable").as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, marker_path(root))?;
    hs_fs::sync_parent(&marker_path(root));
    Ok(())
}

/// ¿Se puede trabajar con esta raíz ahora mismo?
pub fn check_root(root: &Path, task_id: &str, require_marker: bool) -> Availability {
    match fs::metadata(root) {
        Ok(md) if md.is_dir() => {}
        Ok(_) => return Availability::Unavailable(format!("{} no es una carpeta", root.display())),
        Err(_) => return Availability::Unavailable(format!("{} no existe o el volumen no está montado", root.display())),
    }
    if !require_marker {
        return Availability::Available;
    }
    match read_marker(root) {
        Ok(Some(m)) if m.task_id == task_id => Availability::Available,
        Ok(Some(m)) => Availability::Unavailable(format!("{} pertenece a otra tarea ({})", root.display(), m.task_id)),
        Ok(None) => Availability::Unavailable(format!(
            "falta el marcador de HomeSync en {}: ¿volumen equivocado o sin montar?",
            root.display()
        )),
        Err(e) => Availability::Unavailable(format!("no se pudo leer el marcador de {}: {e}", root.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marcador_y_disponibilidad() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        assert!(matches!(check_root(r, "t1", true), Availability::Unavailable(_)));
        assert_eq!(check_root(r, "t1", false), Availability::Available);
        write_marker(r, "t1", Side::B).unwrap();
        assert_eq!(check_root(r, "t1", true), Availability::Available);
        assert!(matches!(write_marker(r, "t2", Side::B), Err(VolumeError::OtherTask(_))));
        assert!(matches!(check_root(r, "t2", true), Availability::Unavailable(_)));
        assert!(matches!(check_root(&r.join("no-existe"), "t1", false), Availability::Unavailable(_)));
    }
}
