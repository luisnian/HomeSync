//! Progreso y cancelación compartidos entre el motor y quien lo supervisa.
//!
//! Cada paso de E/S llama a `tick`. Si el supervisor ve que el contador deja
//! de avanzar (un recurso SMB que no responde), cancela, y el motor se detiene
//! en el siguiente paso en cuanto la llamada bloqueada vuelva.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Debug, Default)]
pub struct Progress {
    ticks: AtomicU64,
    cancelled: AtomicBool,
    /// Acciones del plan en ejecución y cuántas van hechas (para mostrar avance).
    planned: AtomicU64,
    done: AtomicU64,
}

impl Progress {
    pub fn new() -> Self {
        Self::default()
    }

    /// Anota un paso. Devuelve `false` si hay que detenerse.
    pub fn tick(&self) -> bool {
        self.ticks.fetch_add(1, Ordering::Relaxed);
        !self.cancelled.load(Ordering::Relaxed)
    }

    pub fn ticks(&self) -> u64 {
        self.ticks.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn set_planned(&self, n: u64) {
        self.planned.store(n, Ordering::Relaxed);
        self.done.store(0, Ordering::Relaxed);
    }

    pub fn step_done(&self) {
        self.done.fetch_add(1, Ordering::Relaxed);
    }

    /// (hechas, previstas).
    pub fn steps(&self) -> (u64, u64) {
        (self.done.load(Ordering::Relaxed), self.planned.load(Ordering::Relaxed))
    }
}

/// Anota un paso en un progreso opcional; `false` si hay que detenerse.
pub fn tick(p: Option<&Progress>) -> bool {
    p.is_none_or(|p| p.tick())
}
