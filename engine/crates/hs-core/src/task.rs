//! Configuración de una tarea de sincronización.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// A → B. Nunca se escribe en A.
    OneWay,
    /// A ↔ B.
    TwoWay,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::OneWay => "one-way",
            Mode::TwoWay => "two-way",
        }
    }
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "one-way" => Some(Mode::OneWay),
            "two-way" => Some(Mode::TwoWay),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeletePolicy {
    /// La eliminación se propaga moviendo el archivo a la zona de versiones.
    MoveToVersions,
    /// La eliminación no se propaga (solo unidireccional).
    Keep,
    /// La eliminación se propaga borrando de forma definitiva.
    Permanent,
}

impl DeletePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            DeletePolicy::MoveToVersions => "versions",
            DeletePolicy::Keep => "keep",
            DeletePolicy::Permanent => "permanent",
        }
    }
    pub fn parse(s: &str) -> Option<DeletePolicy> {
        match s {
            "versions" => Some(DeletePolicy::MoveToVersions),
            "keep" => Some(DeletePolicy::Keep),
            "permanent" => Some(DeletePolicy::Permanent),
            _ => None,
        }
    }
}

/// Guarda de borrado masivo: si un ciclo planifica más eliminaciones que
/// el umbral, el ciclo entero se detiene y pide confirmación.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MassDeleteGuard {
    /// Porcentaje de los archivos de la tarea (0-100).
    pub max_percent: u32,
    /// El porcentaje solo cuenta a partir de este número de eliminaciones.
    pub min_count: u64,
    /// Máximo absoluto de eliminaciones por ciclo.
    pub max_count: u64,
}

impl Default for MassDeleteGuard {
    fn default() -> Self {
        MassDeleteGuard { max_percent: 20, min_count: 10, max_count: 500 }
    }
}

impl MassDeleteGuard {
    /// `true` si `deletes` eliminaciones sobre `total` archivos superan la guarda.
    pub fn tripped(&self, deletes: u64, total: u64) -> bool {
        if deletes > self.max_count {
            return true;
        }
        if deletes < self.min_count {
            return false;
        }
        let total = total.max(1);
        deletes.saturating_mul(100) > total.saturating_mul(self.max_percent as u64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TaskError {
    #[error("el nombre de la tarea no puede estar vacío")]
    EmptyName,
    #[error("la política «no propagar eliminaciones» solo vale en modo unidireccional")]
    KeepNeedsOneWay,
    #[error("origen y destino no pueden ser la misma carpeta ni estar una dentro de otra")]
    NestedRoots,
    #[error("la retención debe estar entre 1 y 3650 días")]
    BadRetention,
    #[error("{0} está protegido: solo puede ser el origen de una copia en un sentido; HomeSync nunca escribe en él")]
    Protected(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskConfig {
    pub id: String,
    pub name: String,
    pub mode: Mode,
    pub root_a: PathBuf,
    pub root_b: PathBuf,
    /// Nombre legible de cada lado (p. ej. «MacBook», «NAS»); se usa en las copias de conflicto.
    pub label_a: String,
    pub label_b: String,
    pub delete_policy: DeletePolicy,
    pub retention_days: u32,
    pub guard: MassDeleteGuard,
    /// Patrones de exclusión sobre nombres de archivo (`*` y `?`).
    pub exclusions: Vec<String>,
    /// Releer y comprobar el hash del temporal antes de sustituir.
    pub verify_after_copy: bool,
    /// Copia coherente: segundos que el origen debe llevar sin cambios antes de
    /// copiar; si cambia durante la copia, se repite. 0 = desactivada.
    /// Pensada para copias de Time Machine y otros paquetes que cambian por partes.
    #[serde(default)]
    pub quiet_secs: u64,
}

/// Exclusiones por defecto: temporales y metadatos de sistemas de archivos.
pub const DEFAULT_EXCLUSIONS: &[&str] = &[
    ".DS_Store",
    "._*",
    "~$*",
    "*.tmp",
    "*.part",
    "*.crdownload",
    "*.download",
    ".Spotlight-V100",
    ".Trashes",
    ".TemporaryItems",
    ".fseventsd",
    "Thumbs.db",
    "*.lrcat.lock",
    "*.lrcat-wal",
    "*.lrcat-shm",
    "*.lrcat-journal",
];

impl TaskConfig {
    pub fn label(&self, side: crate::Side) -> &str {
        match side {
            crate::Side::A => &self.label_a,
            crate::Side::B => &self.label_b,
        }
    }

    pub fn root(&self, side: crate::Side) -> &PathBuf {
        match side {
            crate::Side::A => &self.root_a,
            crate::Side::B => &self.root_b,
        }
    }

    /// ¿Puede el motor escribir en este lado?
    pub fn writable(&self, side: crate::Side) -> bool {
        match self.mode {
            Mode::TwoWay => true,
            Mode::OneWay => side == crate::Side::B,
        }
    }

    /// Ninguna carpeta en la que se escribe puede estar dentro de una ruta
    /// protegida (ni contenerla).
    pub fn check_protected(&self, protected: &[PathBuf]) -> Result<(), TaskError> {
        for side in [crate::Side::A, crate::Side::B] {
            if !self.writable(side) {
                continue;
            }
            let root = self.root(side);
            let root_c = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            // La raíz se compara tal cual y resuelta (en macOS /var es /private/var,
            // y un volumen puede llegar por un enlace). Las rutas protegidas ya
            // se guardan en las dos formas: no se tocan aquí (pueden ser de red).
            let hit = protected
                .iter()
                .find(|p| [root, root_c.as_path()].iter().any(|r| r.starts_with(p) || p.starts_with(r)));
            if let Some(p) = hit {
                return Err(TaskError::Protected(p.clone()));
            }
        }
        Ok(())
    }

    /// Comprobaciones que no necesitan disco. Las rutas deben llegar ya canonicalizadas.
    pub fn validate(&self) -> Result<(), TaskError> {
        if self.name.trim().is_empty() {
            return Err(TaskError::EmptyName);
        }
        if self.delete_policy == DeletePolicy::Keep && self.mode == Mode::TwoWay {
            return Err(TaskError::KeepNeedsOneWay);
        }
        if self.root_a.starts_with(&self.root_b) || self.root_b.starts_with(&self.root_a) {
            return Err(TaskError::NestedRoots);
        }
        if self.retention_days == 0 || self.retention_days > 3650 {
            return Err(TaskError::BadRetention);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarda_de_borrado() {
        let g = MassDeleteGuard::default();
        assert!(!g.tripped(5, 10), "por debajo del mínimo no salta");
        assert!(!g.tripped(10, 100), "10 % no salta");
        assert!(g.tripped(30, 100), "30 % salta");
        assert!(g.tripped(501, 1_000_000), "máximo absoluto");
        assert!(!g.tripped(0, 0));
    }

    #[test]
    fn rutas_protegidas() {
        let mut t = TaskConfig {
            id: "t".into(),
            name: "t".into(),
            mode: Mode::OneWay,
            root_a: "/Volumes/TM".into(),
            root_b: "/Volumes/Backup/TM".into(),
            label_a: "A".into(),
            label_b: "B".into(),
            delete_policy: DeletePolicy::Permanent,
            retention_days: 30,
            guard: MassDeleteGuard::default(),
            exclusions: vec![],
            verify_after_copy: true,
            quiet_secs: 0,
        };
        let protected = vec![PathBuf::from("/Volumes/TM")];
        assert!(t.check_protected(&protected).is_ok(), "origen de un sentido: permitido");
        t.mode = Mode::TwoWay;
        assert_eq!(t.check_protected(&protected), Err(TaskError::Protected("/Volumes/TM".into())));
        t.mode = Mode::OneWay;
        t.root_a = "/Volumes/Otro".into();
        t.root_b = "/Volumes/TM/sub".into();
        assert!(t.check_protected(&protected).is_err(), "destino dentro de una ruta protegida");
        t.root_b = "/Volumes".into();
        assert!(t.check_protected(&protected).is_err(), "destino que contiene una ruta protegida");
    }
}
