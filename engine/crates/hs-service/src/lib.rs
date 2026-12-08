//! Servicio residente: mantiene sincronizadas todas las tareas.
//!
//! Por cada tarea: un ciclo al empezar (recoge lo cambiado mientras no se
//! vigilaba), otro tras cada racha de cambios y otro completo periódico (que
//! detecta los cambios hechos directamente en un recurso SMB). Cada ciclo
//! corre supervisado; si un volumen deja de responder, la tarea queda «en
//! espera» y se reanuda sola. El estado de cada tarea se publica en un mapa
//! compartido que lee la API local.

use hs_core::{Mode, TaskConfig};
use hs_exec::{CycleReport, CycleWorker, ExecError, Outcome, OwnedOptions, Poll};
use hs_store::{Store, StoreError};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct ServiceConfig {
    pub db: PathBuf,
    pub debounce: Duration,
    pub rescan: Duration,
    pub stall: Duration,
    /// Limitar el servicio a una tarea (lo usa `homesync watch`).
    pub only_task: Option<String>,
    /// Sincronizar aunque la tarea esté en pausa (vigilancia manual desde la CLI).
    pub ignore_pause: bool,
    /// Tiempo sin poder acceder a una carpeta antes de avisar.
    pub unavailable_alert: Duration,
    /// Guardar avisos para la app (`events.since`).
    pub events: bool,
}

/// Órdenes que recibe el servicio.
#[derive(Clone, Debug)]
pub enum Command {
    /// Sincronizar ya una tarea (por id).
    RunNow(String),
    /// Volver a leer la lista de tareas y sus pausas.
    Reload,
    /// Sincronizar ya una tarea con opciones de una sola vez (confirmar o
    /// descartar un borrado masivo retenido).
    RunWith(String, OwnedOptions),
    /// Salir: espera un poco a que terminen los ciclos en curso.
    Shutdown,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct LastCounts {
    pub copied: u64,
    pub renamed: u64,
    pub deleted: u64,
    pub conflicts: u64,
    pub adopted: u64,
}

/// Estado visible de una tarea.
#[derive(Clone, Debug, Serialize)]
pub struct TaskStatus {
    pub id: String,
    pub name: String,
    pub mode: &'static str,
    pub root_a: String,
    pub root_b: String,
    pub label_a: String,
    pub label_b: String,
    pub paused: bool,
    /// «al-dia», «sincronizando», «en-espera», «bloqueado», «requiere-accion», «pausada», «error».
    pub state: String,
    pub message: Option<String>,
    pub last_cycle_at: Option<String>,
    pub last_counts: Option<LastCounts>,
    pub blocked: Vec<(String, String)>,
    pub errors: Vec<(String, String)>,
    /// Archivos sincronizados (en el estado base).
    pub files: u64,
    /// Avance del ciclo en curso: acciones hechas y previstas.
    pub progress_done: Option<u64>,
    pub progress_total: Option<u64>,
    /// Borrado masivo retenido a la espera de que el usuario decida.
    pub guard_deletes: Option<u64>,
    pub guard_total: Option<u64>,
}

pub type StatusMap = Arc<Mutex<BTreeMap<String, TaskStatus>>>;

#[derive(Debug)]
pub enum ServiceError {
    Store(StoreError),
    Exec(ExecError),
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServiceError::Store(e) => write!(f, "{e}"),
            ServiceError::Exec(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ServiceError {}

impl From<StoreError> for ServiceError {
    fn from(e: StoreError) -> Self {
        ServiceError::Store(e)
    }
}

enum Msg {
    Fs(hs_watch::Batch),
    Cmd(Command),
}

enum State {
    Idle(Store),
    Busy(CycleWorker),
}

struct Slot {
    task: TaskConfig,
    paused: bool,
    state: Option<State>,
    dirty: bool,
    last_event: Instant,
    next_full: Instant,
    /// Opciones para el próximo ciclo (solo una vez).
    next_opts: Option<OwnedOptions>,
    /// Desde cuándo no se puede acceder a alguna carpeta.
    unavailable_since: Option<Instant>,
    unavailable_notified: bool,
    /// Se avisó de un problema y aún no se ha avisado de la recuperación.
    alerted: bool,
    /// Copia coherente: no se sincroniza antes de este momento, aunque haya cambios.
    wait_until: Option<Instant>,
}

/// Lo que se notifica a quien arranca el servicio en cada ciclo.
pub enum Notice<'a> {
    Report(&'a TaskConfig, &'a CycleReport),
    Stalled(&'a TaskConfig, Duration),
    Resumed(&'a TaskConfig),
    Watching(bool, String),
}

pub struct Service {
    cfg: ServiceConfig,
    status: StatusMap,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

/// Mando para enviar órdenes al servicio desde otros hilos.
#[derive(Clone)]
pub struct Handle {
    tx: Sender<Msg>,
}

impl Handle {
    pub fn send(&self, c: Command) {
        let _ = self.tx.send(Msg::Cmd(c));
    }
}

impl Service {
    pub fn new(cfg: ServiceConfig) -> Service {
        let (tx, rx) = mpsc::channel();
        Service { cfg, status: Arc::new(Mutex::new(BTreeMap::new())), tx, rx }
    }

    pub fn status(&self) -> StatusMap {
        self.status.clone()
    }

    pub fn handle(&self) -> Handle {
        Handle { tx: self.tx.clone() }
    }

    fn load_slots(&self, old: &mut BTreeMap<String, Slot>) -> Result<(), ServiceError> {
        let store = Store::open(&self.cfg.db)?;
        let mut tasks = store.tasks()?;
        if let Some(only) = &self.cfg.only_task {
            tasks.retain(|t| &t.name == only || &t.id == only);
        }
        let mut next = BTreeMap::new();
        for t in tasks {
            let paused = !self.cfg.ignore_pause && store.is_paused(&t.id)?;
            let slot = match old.remove(&t.id) {
                Some(mut s) => {
                    s.paused = paused;
                    s.task = t.clone();
                    s
                }
                None => Slot {
                    task: t.clone(),
                    paused,
                    state: Some(State::Idle(Store::open(&self.cfg.db)?)),
                    dirty: false,
                    last_event: Instant::now(),
                    next_full: Instant::now(),
                    next_opts: None,
                    unavailable_since: None,
                    unavailable_notified: false,
                    alerted: false,
                    wait_until: None,
                },
            };
            next.insert(t.id.clone(), slot);
        }
        // Las tareas retiradas que estén trabajando se dejan terminar en su hilo.
        *old = next;
        let mut st = self.status.lock().expect("estado");
        st.retain(|id, _| old.contains_key(id));
        for s in old.values() {
            let e = st.entry(s.task.id.clone()).or_insert_with(|| initial_status(&s.task, &store));
            e.paused = s.paused;
            e.name = s.task.name.clone();
            if s.paused {
                e.state = "pausada".into();
            } else if e.state == "pausada" {
                e.state = "al-dia".into();
            }
        }
        Ok(())
    }

    fn start_watcher(&self, slots: &BTreeMap<String, Slot>, notify: &mut dyn FnMut(Notice)) -> Option<hs_watch::Watcher> {
        let roots: Vec<PathBuf> =
            slots.values().filter(|s| !s.paused).flat_map(|s| [s.task.root_a.clone(), s.task.root_b.clone()]).collect();
        if roots.is_empty() {
            return None;
        }
        let (btx, brx) = mpsc::channel::<hs_watch::Batch>();
        let fwd = self.tx.clone();
        std::thread::spawn(move || {
            for b in brx {
                if fwd.send(Msg::Fs(b)).is_err() {
                    break;
                }
            }
        });
        match hs_watch::watch(&roots, None, Duration::from_millis(300), btx) {
            Ok(w) => {
                notify(Notice::Watching(true, String::new()));
                Some(w)
            }
            Err(e) => {
                notify(Notice::Watching(false, e.to_string()));
                None
            }
        }
    }

    /// Bucle principal. Vuelve con `Shutdown` o ante un error de la base de datos.
    pub fn run(self, notify: &mut dyn FnMut(Notice)) -> Result<(), ServiceError> {
        let mut slots: BTreeMap<String, Slot> = BTreeMap::new();
        self.load_slots(&mut slots)?;
        let mut _watcher = self.start_watcher(&slots, notify);
        let retry = Duration::from_secs(30).min(self.cfg.rescan);
        let events = if self.cfg.events { Some(Store::open(&self.cfg.db)?) } else { None };
        let emit = |t: &TaskConfig, kind: &str, msg: &str, count: u64| {
            if let Some(e) = &events {
                let _ = e.add_event(&t.id, &t.name, kind, msg, count);
            }
        };

        loop {
            // 1. Ciclos en marcha.
            let mut any_busy = false;
            for slot in slots.values_mut() {
                let mut w = match slot.state.take() {
                    Some(State::Busy(w)) => w,
                    other => {
                        slot.state = other;
                        continue;
                    }
                };
                match w.poll(Duration::ZERO, self.cfg.stall) {
                    Poll::Finished(f) => {
                        let (store, r) = *f;
                        let mut quick = false;
                        let again_soon = match r {
                            Ok(rep) => {
                                let before = self.snapshot(&slot.task.id);
                                self.publish(&slot.task, &rep, &store);
                                let after = self.snapshot(&slot.task.id);
                                self.events_after_cycle(slot, &rep, &before, &after, &emit);
                                notify(Notice::Report(&slot.task, &rep));
                                // Algo cambiaba mientras se leía (p. ej. la caché de atributos de
                                // SMB aún no estaba al día): se repite en unos segundos.
                                quick = rep.counts.skipped_changed > 0;
                                slot.wait_until = match rep.outcome {
                                    Outcome::Waiting { retry_after_secs, .. } => {
                                        Some(Instant::now() + Duration::from_secs(retry_after_secs))
                                    }
                                    _ => None,
                                };
                                matches!(rep.outcome, Outcome::Unavailable(_) | Outcome::Busy) || !rep.errors.is_empty()
                            }
                            Err(ExecError::Cancelled) => {
                                slot.unavailable_since.get_or_insert_with(Instant::now);
                                self.set_state(&slot.task.id, "en-espera", Some("el volumen vuelve a responder".into()));
                                notify(Notice::Resumed(&slot.task));
                                true
                            }
                            Err(e @ ExecError::Store(_)) => return Err(ServiceError::Exec(e)),
                            Err(e) => {
                                if self.snapshot(&slot.task.id).0 != "error" {
                                    emit(&slot.task, "error", &e.to_string(), 1);
                                    slot.alerted = true;
                                }
                                self.set_state(&slot.task.id, "error", Some(e.to_string()));
                                true
                            }
                        };
                        slot.next_full = match slot.wait_until {
                            Some(t) => t,
                            None => {
                                Instant::now()
                                    + if quick {
                                        self.cfg.debounce.max(Duration::from_secs(3))
                                    } else if again_soon {
                                        retry
                                    } else {
                                        self.cfg.rescan
                                    }
                            }
                        };
                        slot.state = Some(State::Idle(store));
                    }
                    Poll::Stalled => {
                        slot.unavailable_since.get_or_insert_with(Instant::now);
                        self.set_state(&slot.task.id, "en-espera", Some("un volumen no responde".into()));
                        notify(Notice::Stalled(&slot.task, self.cfg.stall));
                        any_busy = true;
                        slot.state = Some(State::Busy(w));
                    }
                    Poll::Running | Poll::StillStalled => {
                        any_busy = true;
                        let (done, total) = w.steps();
                        if let Some(s) = self.status.lock().expect("estado").get_mut(&slot.task.id) {
                            s.progress_done = Some(done);
                            s.progress_total = (total > 0).then_some(total);
                        }
                        slot.state = Some(State::Busy(w));
                    }
                }
            }

            // 2. Avisos de carpetas que llevan mucho tiempo sin responder.
            for slot in slots.values_mut() {
                if slot.paused || slot.unavailable_notified {
                    continue;
                }
                if let Some(since) = slot.unavailable_since
                    && since.elapsed() >= self.cfg.unavailable_alert
                {
                    let why = self.snapshot(&slot.task.id).1.unwrap_or_else(|| "una carpeta no está disponible".into());
                    let mins = since.elapsed().as_secs() / 60;
                    emit(&slot.task, "unavailable", &format!("sin acceso desde hace {mins} min: {why}"), 1);
                    slot.unavailable_notified = true;
                    slot.alerted = true;
                }
            }

            // 3. Ciclos que tocan.
            let now = Instant::now();
            for slot in slots.values_mut() {
                if slot.paused {
                    continue;
                }
                let due = (slot.dirty && now.duration_since(slot.last_event) >= self.cfg.debounce) || now >= slot.next_full;
                // Copia coherente esperando calma: los cambios no adelantan el ciclo.
                if !due || slot.wait_until.is_some_and(|t| now < t) {
                    continue;
                }
                match slot.state.take() {
                    Some(State::Idle(store)) => {
                        slot.dirty = false;
                        self.set_state(&slot.task.id, "sincronizando", None);
                        let opts = slot.next_opts.take().unwrap_or_default();
                        slot.state = Some(State::Busy(CycleWorker::spawn(store, slot.task.clone(), opts)));
                        any_busy = true;
                    }
                    // Sigue ocupada: se atiende cuando termine.
                    other => slot.state = other,
                }
            }

            // 4. Esperar al próximo plazo, a un cambio o a una orden.
            let mut wait = Duration::from_secs(3600);
            for slot in slots.values() {
                if let Some(since) = slot.unavailable_since
                    && !slot.paused
                    && !slot.unavailable_notified
                {
                    wait = wait.min(self.cfg.unavailable_alert.saturating_sub(since.elapsed()));
                }
                if slot.paused || matches!(slot.state, Some(State::Busy(_))) {
                    continue;
                }
                wait = wait.min(slot.next_full.saturating_duration_since(now));
                if slot.dirty && slot.wait_until.is_none_or(|t| now >= t) {
                    wait = wait.min(self.cfg.debounce.saturating_sub(now.duration_since(slot.last_event)));
                }
            }
            if any_busy {
                wait = wait.min(Duration::from_millis(100));
            }
            match self.rx.recv_timeout(wait.max(Duration::from_millis(5))) {
                Ok(Msg::Fs(b)) => {
                    for slot in slots.values_mut() {
                        let hit = b.events.iter().any(|e| {
                            e.flags.needs_full_scan()
                                || [&slot.task.root_a, &slot.task.root_b]
                                    .iter()
                                    .any(|r| !matches!(hs_watch::affects(r, &e.path), hs_watch::Affects::Nothing))
                        });
                        if hit {
                            slot.dirty = true;
                            slot.last_event = Instant::now();
                        }
                    }
                }
                Ok(Msg::Cmd(Command::RunNow(id))) => {
                    if let Some(s) = slots.values_mut().find(|s| s.task.id == id || s.task.name == id) {
                        s.next_full = Instant::now();
                    }
                }
                Ok(Msg::Cmd(Command::Reload)) => {
                    self.load_slots(&mut slots)?;
                    _watcher = None;
                    _watcher = self.start_watcher(&slots, notify);
                }
                Ok(Msg::Cmd(Command::RunWith(id, opts))) => {
                    if let Some(s) = slots.values_mut().find(|s| s.task.id == id || s.task.name == id) {
                        s.next_opts = Some(opts);
                        s.next_full = Instant::now();
                    }
                }
                Ok(Msg::Cmd(Command::Shutdown)) => {
                    // Se da un margen a los ciclos en curso; lo que quede a medias lo
                    // completa el diario de operaciones al volver a arrancar.
                    let deadline = Instant::now() + Duration::from_secs(15);
                    for slot in slots.values_mut() {
                        if let Some(State::Busy(w)) = slot.state.as_mut() {
                            while Instant::now() < deadline {
                                if let Poll::Finished(_) = w.poll(Duration::from_millis(200), self.cfg.stall) {
                                    break;
                                }
                            }
                        }
                    }
                    return Ok(());
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    /// Estado y mensaje actuales de una tarea.
    fn snapshot(&self, id: &str) -> (String, Option<String>, Option<u64>) {
        match self.status.lock().expect("estado").get(id) {
            Some(s) => (s.state.clone(), s.message.clone(), s.guard_deletes),
            None => (String::new(), None, None),
        }
    }

    /// Avisos que deja un ciclo terminado, comparando el estado antes y después.
    fn events_after_cycle(
        &self,
        slot: &mut Slot,
        rep: &CycleReport,
        before: &(String, Option<String>, Option<u64>),
        after: &(String, Option<String>, Option<u64>),
        emit: &dyn Fn(&TaskConfig, &str, &str, u64),
    ) {
        let t = &slot.task;
        if rep.counts.conflicts > 0 {
            let n = rep.counts.conflicts;
            let msg = if n == 1 { "un archivo cambió en los dos lados".to_string() } else { format!("{n} archivos cambiaron en los dos lados") };
            emit(t, "conflict", &msg, n);
        }
        match &rep.outcome {
            Outcome::GuardTripped { deletes, total } => {
                if before.2 != Some(*deletes) {
                    emit(t, "guard", &format!("se eliminarían {deletes} de {total} archivos; HomeSync espera tu confirmación"), *deletes);
                    slot.alerted = true;
                }
            }
            Outcome::Unavailable(_) if after.0 == "en-espera" => {
                slot.unavailable_since.get_or_insert_with(Instant::now);
            }
            _ => {}
        }
        if (after.0 == "error" || (after.0 == "requiere-accion" && after.2.is_none())) && before.0 != after.0 {
            emit(t, "error", after.1.as_deref().unwrap_or("error"), 1);
            slot.alerted = true;
        }
        if after.0 != "en-espera" {
            slot.unavailable_since = None;
            slot.unavailable_notified = false;
        }
        if after.0 == "al-dia" && slot.alerted {
            emit(t, "recovered", "vuelve a estar al día", 1);
            slot.alerted = false;
        }
    }

    fn set_state(&self, id: &str, state: &str, message: Option<String>) {
        if let Some(s) = self.status.lock().expect("estado").get_mut(id) {
            if !s.paused {
                s.state = state.to_string();
            }
            s.message = message;
        }
    }

    fn publish(&self, task: &TaskConfig, rep: &CycleReport, store: &Store) {
        let mut st = self.status.lock().expect("estado");
        let Some(s) = st.get_mut(&task.id) else { return };
        let (state, message) = match &rep.outcome {
            Outcome::Unavailable(why) if is_permission_error(why) => (
                "requiere-accion",
                Some(format!("macOS no da permiso a HomeSync para leer la carpeta ({why}); revisa Ajustes › Privacidad y seguridad")),
            ),
            Outcome::Unavailable(why) => ("en-espera", Some(why.clone())),
            Outcome::Waiting { reason, .. } => ("esperando", Some(reason.clone())),
            Outcome::Busy => ("sincronizando", Some("otro proceso está sincronizando esta tarea".into())),
            Outcome::GuardTripped { deletes, total } => (
                "requiere-accion",
                Some(format!("se eliminarían {deletes} de {total} archivos; revisa la simulación y confirma")),
            ),
            _ if !rep.errors.is_empty() => ("error", Some(format!("{} errores", rep.errors.len()))),
            _ if !rep.blocked.is_empty() => ("bloqueado", Some(format!("{} rutas necesitan atención", rep.blocked.len()))),
            _ => ("al-dia", None),
        };
        if !s.paused {
            s.state = state.into();
        }
        s.message = message;
        s.progress_done = None;
        s.progress_total = None;
        if let Ok(n) = store.count_base_files(&task.id) {
            s.files = n;
        }
        (s.guard_deletes, s.guard_total) = match rep.outcome {
            Outcome::GuardTripped { deletes, total } => (Some(deletes), Some(total)),
            _ => (None, None),
        };
        s.blocked = rep.blocked.iter().map(|(p, w)| (p.to_string(), w.clone())).collect();
        s.errors = rep.errors.iter().map(|(p, e)| (p.to_string(), e.clone())).collect();
        if matches!(rep.outcome, Outcome::Completed) {
            let c = &rep.counts;
            s.last_counts = Some(LastCounts {
                copied: c.copied,
                renamed: c.renamed,
                deleted: c.deleted,
                conflicts: c.conflicts,
                adopted: c.adopted,
            });
        }
        if let Ok(Some((at, _))) = store.last_cycle(&task.id) {
            s.last_cycle_at = Some(at);
        }
    }
}

fn initial_status(t: &TaskConfig, store: &Store) -> TaskStatus {
    TaskStatus {
        id: t.id.clone(),
        name: t.name.clone(),
        mode: match t.mode {
            Mode::OneWay => "one-way",
            Mode::TwoWay => "two-way",
        },
        root_a: t.root_a.display().to_string(),
        root_b: t.root_b.display().to_string(),
        label_a: t.label_a.clone(),
        label_b: t.label_b.clone(),
        paused: false,
        state: "al-dia".into(),
        message: None,
        last_cycle_at: store.last_cycle(&t.id).ok().flatten().map(|(at, _)| at),
        last_counts: None,
        blocked: Vec::new(),
        errors: Vec::new(),
        files: store.count_base_files(&t.id).unwrap_or(0),
        progress_done: None,
        progress_total: None,
        guard_deletes: None,
        guard_total: None,
    }
}

/// `true` si el motivo es que macOS no da permiso (EPERM o EACCES).
fn is_permission_error(why: &str) -> bool {
    why.contains("os error 1)") || why.contains("os error 13)")
}
