//! Ejecutor de HomeSync: crea tareas y ejecuta ciclos de sincronización.
//!
//! Un ciclo: comprobar raíces → recuperar operaciones interrumpidas →
//! escanear ambos lados → reconciliar → aplicar guardas → ejecutar el plan
//! operación a operación, guardando cada resultado de forma transaccional.

mod create;
mod manage;
mod cycle;
mod recover;
mod supervise;
mod verify;

pub use create::{create_task, CreateError, NewTask};
pub use manage::{remove_task, resolve_conflict, restore_version, Keep, ManageError};
pub use cycle::{describe, run_cycle, Counts, CycleOptions, CycleReport, ExecError, Hooks, Outcome, PlannedAction};
pub use verify::{verify, VerifyReport};
pub use supervise::{run_supervised, CycleWorker, Finished, OwnedOptions, Poll, Supervised};
