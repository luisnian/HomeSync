//! Ejecución supervisada de ciclos.
//!
//! Una llamada a un recurso SMB cuyo servidor ha caído puede quedarse
//! bloqueada mucho tiempo y no se puede interrumpir desde fuera. Por eso el
//! ciclo corre en un hilo propio y anota cada paso; si deja de avanzar durante
//! el plazo indicado, el supervisor lo marca como bloqueado y pide que se
//! cancele. El hilo se detiene en su siguiente paso cuando la llamada vuelva.
//! Mientras tanto conserva el cerrojo de la tarea, así que ningún otro ciclo
//! puede pisarlo, y todo lo que dejara a medias se recupera en el siguiente.

use crate::{run_cycle, CycleOptions, CycleReport, ExecError};
use hs_core::{Progress, TaskConfig};
use hs_store::Store;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Opciones de un ciclo supervisado (sin referencias: el ciclo va en otro hilo).
#[derive(Clone, Copy, Debug, Default)]
pub struct OwnedOptions {
    pub dry_run: bool,
    pub allow_mass_delete: bool,
    pub confirm_deletes: Option<u64>,
    pub restore_deletes: bool,
}

pub type Finished = (Store, Result<CycleReport, ExecError>);

pub enum Poll {
    /// Sigue trabajando con normalidad.
    Running,
    /// Acaba de superar el plazo sin avanzar: se ha pedido cancelar.
    Stalled,
    /// Sigue bloqueado tras haberse pedido cancelar.
    StillStalled,
    /// Terminó; devuelve la base de datos y el resultado.
    Finished(Box<Finished>),
}

pub struct CycleWorker {
    handle: Option<JoinHandle<Finished>>,
    progress: Arc<Progress>,
    last_ticks: u64,
    last_change: Instant,
    stalled: bool,
}

impl CycleWorker {
    pub fn spawn(store: Store, task: TaskConfig, opts: OwnedOptions) -> CycleWorker {
        Self::spawn_with(store, task, opts, None)
    }

    /// Variante con un gancho para las pruebas (simula un bloqueo).
    pub fn spawn_with(
        mut store: Store,
        task: TaskConfig,
        opts: OwnedOptions,
        before_execute: Option<Box<dyn Fn() + Send>>,
    ) -> CycleWorker {
        let progress = Arc::new(Progress::new());
        let p = progress.clone();
        let handle = std::thread::Builder::new()
            .name(format!("homesync-{}", task.name))
            .spawn(move || {
                struct Hook(Box<dyn Fn() + Send>);
                impl crate::Hooks for Hook {
                    fn before_execute(&self) {
                        (self.0)()
                    }
                }
                let hook = before_execute.map(Hook);
                let o = CycleOptions {
                    dry_run: opts.dry_run,
                    allow_mass_delete: opts.allow_mass_delete,
                    confirm_deletes: opts.confirm_deletes,
                    restore_deletes: opts.restore_deletes,
                    hooks: hook.as_ref().map(|h| h as &dyn crate::Hooks),
                    progress: Some(&p),
                };
                let r = run_cycle(&mut store, &task, &o);
                (store, r)
            })
            .expect("no se pudo crear el hilo del ciclo");
        CycleWorker { handle: Some(handle), progress, last_ticks: 0, last_change: Instant::now(), stalled: false }
    }

    pub fn is_stalled(&self) -> bool {
        self.stalled
    }

    /// Avance del ciclo en curso: (acciones hechas, previstas).
    pub fn steps(&self) -> (u64, u64) {
        self.progress.steps()
    }

    /// Espera como mucho `max_wait`. Si el ciclo no avanza durante `stall`,
    /// pide cancelarlo y devuelve `Stalled` (una sola vez).
    pub fn poll(&mut self, max_wait: Duration, stall: Duration) -> Poll {
        let end = Instant::now() + max_wait;
        loop {
            if self.handle.as_ref().is_some_and(|h| h.is_finished()) {
                let h = self.handle.take().expect("hilo presente");
                return match h.join() {
                    Ok(f) => Poll::Finished(Box::new(f)),
                    Err(_) => panic!("el hilo del ciclo terminó con un pánico"),
                };
            }
            let t = self.progress.ticks();
            if t != self.last_ticks {
                self.last_ticks = t;
                self.last_change = Instant::now();
            }
            if !self.stalled && self.last_change.elapsed() >= stall {
                self.stalled = true;
                self.progress.cancel();
                return Poll::Stalled;
            }
            let now = Instant::now();
            if now >= end {
                return if self.stalled { Poll::StillStalled } else { Poll::Running };
            }
            std::thread::sleep((end - now).min(Duration::from_millis(50)));
        }
    }
}

/// Resultado de un ciclo con plazo.
pub enum Supervised {
    Done(Box<Finished>),
    /// El ciclo no respondió en el plazo; sigue vivo en segundo plano.
    Stalled(CycleWorker),
}

/// Ejecuta un ciclo y espera a que termine, salvo que se bloquee más de `stall`.
pub fn run_supervised(store: Store, task: TaskConfig, opts: OwnedOptions, stall: Duration) -> Supervised {
    let mut w = CycleWorker::spawn(store, task, opts);
    loop {
        match w.poll(Duration::from_secs(3600), stall) {
            Poll::Finished(f) => return Supervised::Done(f),
            Poll::Stalled => return Supervised::Stalled(w),
            Poll::Running | Poll::StillStalled => {}
        }
    }
}
