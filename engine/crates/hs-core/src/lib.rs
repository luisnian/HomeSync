//! Tipos de dominio de HomeSync. Este crate no hace E/S: solo define
//! rutas relativas validadas, metadatos, estado base y configuración de tareas.

pub mod meta;
pub mod path;
pub mod progress;
pub mod task;

pub use meta::{BaseEntry, Hash, Kind, Meta, Side};
pub use path::{PathError, RelPath, RESERVED_DIR};
pub use progress::Progress;
pub use task::{DeletePolicy, MassDeleteGuard, Mode, TaskConfig, TaskError};
