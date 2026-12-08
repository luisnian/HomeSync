//! Un ciclo de sincronización completo.

use hs_core::{BaseEntry, DeletePolicy, Kind, Meta, Progress, RelPath, Side, TaskConfig};
use hs_fs::{FsError, Stat};
use hs_reconcile::{BlockReason, Decision, PathState, Rules};
use hs_scan::{Exclusions, Scan};
use hs_store::{BaseChange, ConflictRecord, Effects, HistoryRecord, Level, NewOp, Store, StoreError, VersionRecord};
use hs_volumes::Availability;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

/// Puntos de inyección de fallos para las pruebas de caídas.
pub trait Hooks {
    /// Devuelve `true` para simular que el proceso muere justo aquí.
    fn crash_after(&self, kind: &str, phase: &str) -> bool {
        let _ = (kind, phase);
        false
    }
    /// Se llama tras planificar y antes de ejecutar (para simular cambios concurrentes).
    fn before_execute(&self) {}
}

#[derive(Default)]
pub struct CycleOptions<'h> {
    /// Solo planificar: no se escribe nada en los datos.
    pub dry_run: bool,
    /// Confirmación expresa del usuario para superar la guarda de borrado masivo.
    pub allow_mass_delete: bool,
    /// El usuario revisó un borrado masivo retenido y lo confirma: se permite
    /// si no hay más eliminaciones que las que vio. No salta la guarda de raíz vacía.
    pub confirm_deletes: Option<u64>,
    /// El usuario descarta un borrado masivo retenido: en lugar de eliminar,
    /// se recupera lo borrado (en ambos sentidos) o se conserva en el destino
    /// sin seguirlo (en un sentido).
    pub restore_deletes: bool,
    pub hooks: Option<&'h dyn Hooks>,
    /// Progreso y cancelación (lo usa el supervisor para detectar bloqueos).
    pub progress: Option<&'h Progress>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Completed,
    DryRun,
    /// Una raíz no está disponible: no se hizo nada.
    Unavailable(String),
    /// La guarda de borrado masivo detuvo el ciclo: no se hizo nada.
    GuardTripped { deletes: u64, total: u64 },
    /// Otro proceso está sincronizando esta tarea.
    Busy,
    /// Copia coherente: el origen ha cambiado hace poco (o durante la copia);
    /// se vuelve a intentar pasado `retry_after_secs`.
    Waiting { reason: String, retry_after_secs: u64 },
}

#[derive(Clone, Debug)]
pub struct PlannedAction {
    pub path: RelPath,
    pub decision: Decision,
    /// Bytes a copiar, en las copias.
    pub size: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub copied: u64,
    pub dirs_created: u64,
    pub deleted: u64,
    pub dirs_removed: u64,
    pub dirs_kept: u64,
    pub adopted: u64,
    pub forgotten: u64,
    pub conflicts: u64,
    pub renamed: u64,
    pub skipped_changed: u64,
    pub failed: u64,
    pub recovered: u64,
    pub purged_versions: u64,
}

impl Counts {
    /// Suma los contadores de otro ciclo (para reintentos encadenados).
    pub fn add(&mut self, o: &Counts) {
        self.copied += o.copied;
        self.dirs_created += o.dirs_created;
        self.deleted += o.deleted;
        self.dirs_removed += o.dirs_removed;
        self.dirs_kept += o.dirs_kept;
        self.adopted += o.adopted;
        self.forgotten += o.forgotten;
        self.conflicts += o.conflicts;
        self.renamed += o.renamed;
        self.failed += o.failed;
        self.recovered += o.recovered;
        self.purged_versions += o.purged_versions;
    }
}

/// Tiempo de cada fase de un ciclo, en milisegundos (para medir el rendimiento).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Timings {
    /// Leer los dos árboles.
    pub scan_ms: u64,
    /// Estados, renombrados, hashes necesarios y plan.
    pub plan_ms: u64,
    /// Copiar a temporales (en paralelo).
    pub stage_ms: u64,
    /// Colocar copias nuevas en su sitio (en paralelo, por tandas).
    pub place_ms: u64,
    /// Todo el ciclo.
    pub total_ms: u64,
}

impl std::fmt::Display for Timings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = |ms: u64| format!("{:.1} s", ms as f64 / 1000.0);
        write!(
            f,
            "lectura {}, plan {}, copia {}, colocación {}, total {}",
            s(self.scan_ms),
            s(self.plan_ms),
            s(self.stage_ms),
            s(self.place_ms),
            s(self.total_ms)
        )
    }
}

#[derive(Clone, Debug)]
pub struct CycleReport {
    pub outcome: Outcome,
    pub planned: Vec<PlannedAction>,
    pub blocked: Vec<(RelPath, String)>,
    pub errors: Vec<(RelPath, String)>,
    pub notes: Vec<String>,
    pub counts: Counts,
    pub timings: Timings,
}

impl CycleReport {
    fn new() -> Self {
        CycleReport {
            outcome: Outcome::Completed,
            planned: Vec::new(),
            blocked: Vec::new(),
            errors: Vec::new(),
            notes: Vec::new(),
            counts: Counts::default(),
            timings: Timings::default(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("E/S: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Fs(#[from] FsError),
    #[error("caída simulada")]
    SimulatedCrash,
    #[error("cancelado: un volumen dejó de responder")]
    Cancelled,
    #[error("no queda espacio suficiente en {0}")]
    NoSpace(String),
    #[error("error interno: {0}")]
    Internal(String),
}

/// Texto legible de una decisión.
pub fn describe(task: &TaskConfig, d: &Decision) -> String {
    match *d {
        Decision::Copy { from } => format!("copiar {} → {}", task.label(from), task.label(from.other())),
        Decision::MakeDir { on } => format!("crear carpeta en {}", task.label(on)),
        Decision::Delete { on } => match task.delete_policy {
            DeletePolicy::Permanent => format!("borrar definitivamente en {}", task.label(on)),
            _ => format!("eliminar en {} (a versiones)", task.label(on)),
        },
        Decision::RemoveDir { on } => format!("eliminar carpeta vacía en {}", task.label(on)),
        Decision::MoveFrom { on, ref from } => format!("renombrar en {} (antes {from})", task.label(on)),
        Decision::AdoptBoth => "ya coinciden: registrar".to_string(),
        Decision::ForgetBase => "olvidar del estado base".to_string(),
        Decision::Conflict => "conflicto: conservar ambas versiones".to_string(),
        Decision::NeedHashes => "comparar contenido".to_string(),
        Decision::Nothing => "nada".to_string(),
        Decision::Blocked(ref r) => format!("bloqueado: {}", r.describe()),
    }
}

/// Ejecuta un ciclo completo de una tarea.
pub fn run_cycle(store: &mut Store, task: &TaskConfig, opts: &CycleOptions) -> Result<CycleReport, ExecError> {
    let mut rep = CycleReport::new();

    // 0. Nunca se escribe en una ruta protegida de este equipo.
    if let Err(e) = task.check_protected(&store.protected_roots()?) {
        return Err(ExecError::Internal(e.to_string()));
    }

    // 1. Raíces disponibles y verificadas.
    for side in [Side::A, Side::B] {
        if let Availability::Unavailable(why) = hs_volumes::check_root(task.root(side), &task.id, task.writable(side)) {
            if !opts.dry_run {
                store.log(task, Level::Warn, "unavailable", None, why.clone())?;
            }
            rep.outcome = Outcome::Unavailable(why);
            return Ok(rep);
        }
    }

    // 2. Un solo proceso por tarea.
    let Some(_locks) = lock_roots(task)? else {
        rep.outcome = Outcome::Busy;
        return Ok(rep);
    };

    let cycle_id = store.begin_cycle(&task.id, opts.dry_run)?;
    let mut ex = Exec {
        store,
        task,
        opts,
        cycle_id,
        rep,
        cur: [BTreeMap::new(), BTreeMap::new()],
        disk: [BTreeMap::new(), BTreeMap::new()],
        fid: [BTreeMap::new(), BTreeMap::new()],
        pending: Vec::new(),
        net: [hs_fs::is_network_volume(&task.root_a), hs_fs::is_network_volume(&task.root_b)],
        safe_dirs: [HashSet::new(), HashSet::new()],
        prestaged: HashMap::new(),
    };
    let started = std::time::Instant::now();
    let result = ex.run();
    ex.rep.timings.total_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(()) => {
            let summary = serde_json::json!({
                "outcome": format!("{:?}", ex.rep.outcome),
                "copied": ex.rep.counts.copied,
                "deleted": ex.rep.counts.deleted,
                "conflicts": ex.rep.counts.conflicts,
                "failed": ex.rep.counts.failed,
            });
            let outcome = match ex.rep.outcome {
                Outcome::Completed => "completed",
                Outcome::DryRun => "dry-run",
                Outcome::Unavailable(_) => "unavailable",
                Outcome::Waiting { .. } => "waiting",
                Outcome::GuardTripped { .. } => "guard",
                Outcome::Busy => "busy",
            };
            ex.store.finish_cycle(cycle_id, outcome, &summary.to_string())?;
            Ok(ex.rep)
        }
        Err(e) => Err(e),
    }
}

/// Copias simultáneas a temporales (las de red están limitadas por la latencia).
const COPY_WORKERS: usize = 8;
/// Acciones del plan que se preparan juntas.
const CHUNK: usize = 64;

/// Una copia preparada: todo lo necesario para hacerla desde otro hilo.
pub(crate) struct CopyJob {
    from: Side,
    key: RelPath,
    src_abs: PathBuf,
    dst_abs: PathBuf,
    src_rel: PathBuf,
    dst_rel: PathBuf,
    tmp: PathBuf,
    src_meta: Meta,
    dst_meta: Option<Meta>,
}

pub(crate) enum StageOutcome {
    Staged(hs_fs::Staged),
    /// El origen o el destino ya no están como se escanearon.
    Changed,
    Cancelled,
    NoSpace,
    Failed(FsError),
}

/// Comprueba precondiciones y copia al temporal. Sin efectos visibles.
fn stage_job(job: &CopyJob, verify: bool, progress: Option<&Progress>) -> StageOutcome {
    let matches = |p: &Path, e: Option<&Meta>| -> Result<bool, io::Error> {
        Ok(match (hs_fs::stat(p)?, e) {
            (Stat::Missing, None) => true,
            (Stat::Present(m), Some(e)) => hs_fs::same_meta(&m, e),
            _ => false,
        })
    };
    // Un archivo nuevo se coloca sin sustituir nada (`commit_new`): no hace
    // falta mirar el destino antes de copiar (en SMB, un viaje de red menos).
    let dst_ok = if job.dst_meta.is_none() { Ok(true) } else { matches(&job.dst_abs, job.dst_meta.as_ref()) };
    match (matches(&job.src_abs, Some(&job.src_meta)), dst_ok) {
        (Ok(true), Ok(true)) => {}
        (Err(e), _) | (_, Err(e)) => return StageOutcome::Failed(e.into()),
        _ => return StageOutcome::Changed,
    }
    match hs_fs::stage_copy(&job.src_abs, &job.src_meta, &job.tmp, verify, progress) {
        Ok(s) => StageOutcome::Staged(s),
        Err(FsError::SourceChanged) => StageOutcome::Changed,
        Err(FsError::Cancelled) => StageOutcome::Cancelled,
        Err(e) => StageOutcome::Failed(e),
    }
}

/// Aplica `f` a cada elemento con hasta `workers` hilos, conservando el orden.
fn parallel_map<T: Sync, R: Send>(items: &[T], workers: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let slots: Vec<std::sync::Mutex<Option<R>>> = items.iter().map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..workers.min(items.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= items.len() {
                    break;
                }
                let r = f(&items[i]);
                *slots[i].lock().expect("resultado") = Some(r);
            });
        }
    });
    slots.into_iter().map(|m| m.into_inner().expect("resultado").expect("procesado")).collect()
}

pub(crate) fn lock_roots(task: &TaskConfig) -> io::Result<Option<Vec<File>>> {
    let mut locks = Vec::new();
    for side in [Side::A, Side::B] {
        if !task.writable(side) {
            continue;
        }
        let dir = hs_fs::internal_dir(task.root(side));
        fs::create_dir_all(&dir)?;
        let f = OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("lock"))?;
        match f.try_lock() {
            Ok(()) => locks.push(f),
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
    Ok(Some(locks))
}

pub(crate) struct Exec<'s, 'h> {
    pub(crate) store: &'s mut Store,
    pub(crate) task: &'s TaskConfig,
    pub(crate) opts: &'s CycleOptions<'h>,
    pub(crate) cycle_id: i64,
    pub(crate) rep: CycleReport,
    /// Metadatos actuales por lado (se actualizan al ejecutar).
    cur: [BTreeMap<RelPath, Meta>; 2],
    /// Ruta real en disco por lado.
    disk: [BTreeMap<RelPath, PathBuf>; 2],
    /// Inodo actual por lado.
    fid: [BTreeMap<RelPath, u64>; 2],
    /// Cambios de base sin E/S pendientes de guardar (se agrupan).
    pending: Vec<BaseChange>,
    /// ¿Es cada lado un volumen de red?
    net: [bool; 2],
    /// Carpetas ya comprobadas (sin enlaces) en este ciclo, por lado.
    safe_dirs: [HashSet<PathBuf>; 2],
    /// Copias ya hechas a temporales, pendientes de colocar.
    prestaged: HashMap<RelPath, (CopyJob, StageOutcome)>,
}

impl Exec<'_, '_> {
    fn run(&mut self) -> Result<(), ExecError> {
        let task = self.task;
        self.tick()?;
        if self.opts.dry_run {
            let n = self.store.running_ops(&task.id)?.len();
            if n > 0 {
                self.rep.notes.push(format!("{n} operaciones interrumpidas se recuperarán al sincronizar"));
            }
        } else {
            self.recover()?;
            self.clean_tmp();
        }

        // 3. Escaneo.
        let t_scan = std::time::Instant::now();
        let excl = Exclusions::new(&task.exclusions);
        let mut scans: Vec<Scan> = Vec::with_capacity(2);
        // Los dos lados a la vez: suelen estar en discos distintos (uno en red).
        let progress = self.opts.progress;
        let results = std::thread::scope(|sc| {
            let a = sc.spawn(|| hs_scan::scan_with(task.root(Side::A), &excl, progress));
            let b = hs_scan::scan_with(task.root(Side::B), &excl, progress);
            [a.join().unwrap_or_else(|_| Err(io::Error::other("fallo interno al leer"))), b]
        });
        for (side, result) in [Side::A, Side::B].into_iter().zip(results) {
            match result {
                Ok(s) => scans.push(s),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(ExecError::Cancelled),
                Err(e) => {
                    let why = format!("no se pudo leer {}: {e}", task.root(side).display());
                    if !self.opts.dry_run {
                        self.store.log(task, Level::Warn, "unavailable", None, why.clone())?;
                    }
                    self.rep.outcome = Outcome::Unavailable(why);
                    return Ok(());
                }
            }
        }
        let sb = scans.pop().unwrap();
        let sa = scans.pop().unwrap();
        self.rep.timings.scan_ms = t_scan.elapsed().as_millis() as u64;
        let t_plan = std::time::Instant::now();
        let base = self.store.load_base(&task.id)?;

        // 4. Raíz vacía cuando la última sincronización tenía datos: se para.
        if !self.opts.allow_mass_delete && !base.is_empty() {
            for (side, s) in [(Side::A, &sa), (Side::B, &sb)] {
                if s.entries.is_empty() && s.unreadable.is_empty() {
                    let why = format!(
                        "{} está vacía pero la última sincronización tenía {} elementos; se detiene por seguridad",
                        task.label(side),
                        base.len()
                    );
                    if !self.opts.dry_run {
                        self.store.log(task, Level::Warn, "empty-root", None, why.clone())?;
                    }
                    self.rep.outcome = Outcome::Unavailable(why);
                    return Ok(());
                }
            }
        }

        // Copia coherente: solo con el origen en calma.
        let mut calm: Option<[Option<Snapshot>; 2]> = None;
        if task.quiet_secs > 0 && !self.opts.dry_run {
            let mut snaps: [Option<Snapshot>; 2] = [None, None];
            for (side, s) in [(Side::A, &sa), (Side::B, &sb)] {
                if task.writable(side) && task.mode == hs_core::Mode::OneWay {
                    continue; // el destino no cuenta
                }
                let age = seconds_since_last_change(s);
                if age < task.quiet_secs {
                    let wait = task.quiet_secs - age;
                    self.rep.outcome = Outcome::Waiting {
                        reason: format!(
                            "copia coherente: {} cambió hace {}; se copiará cuando lleve {} sin cambios",
                            task.label(side),
                            human_secs(age),
                            human_secs(task.quiet_secs)
                        ),
                        retry_after_secs: wait + 5,
                    };
                    return Ok(());
                }
                snaps[side.index()] = Some(snapshot(s));
            }
            calm = Some(snaps);
        }

        for (side, s) in [(Side::A, &sa), (Side::B, &sb)] {
            for (p, why) in &s.skipped {
                self.rep.notes.push(format!("{}: {} ignorado ({why})", task.label(side), p.display()));
            }
        }

        // 5. Estados y rutas bloqueadas de antemano.
        let mut pre: Vec<(RelPath, BlockReason)> = Vec::new();
        for s in [&sa, &sb] {
            pre.extend(s.unreadable.iter().map(|p| (p.clone(), BlockReason::Unreadable)));
            pre.extend(s.collisions.iter().map(|p| (p.clone(), BlockReason::NameCollision)));
            pre.extend(s.in_use.iter().map(|p| (p.clone(), BlockReason::InUse)));
            pre.extend(s.cloud_only.iter().map(|p| (p.clone(), BlockReason::CloudOnly)));
        }
        let keys: BTreeSet<RelPath> = sa.entries.keys().chain(sb.entries.keys()).chain(base.keys()).cloned().collect();
        pre.extend(hs_scan::cross_collisions(keys.iter()).into_iter().map(|p| (p, BlockReason::NameCollision)));

        let mut states: BTreeMap<RelPath, PathState> = BTreeMap::new();
        for k in &keys {
            states.insert(
                k.clone(),
                PathState {
                    base: base.get(k).cloned(),
                    a: sa.entries.get(k).map(|e| e.meta.clone()),
                    b: sb.entries.get(k).map(|e| e.meta.clone()),
                },
            );
        }
        for (i, s) in [sa, sb].into_iter().enumerate() {
            for (k, e) in s.entries {
                self.cur[i].insert(k.clone(), e.meta);
                if e.file_id != 0 {
                    self.fid[i].insert(k.clone(), e.file_id);
                }
                self.disk[i].insert(k, e.disk);
            }
        }

        // 6. Renombrados (confirmados por inodo o, si no, por hash).
        let mut renames = hs_reconcile::detect_renames(task.mode, &states, [&self.fid[0], &self.fid[1]]);
        renames.retain(|r| {
            if !r.verify_hash {
                return true;
            }
            let Some(expected) = states.get(&r.from).and_then(|s| s.base.as_ref()).and_then(|b| b.hash) else {
                return false;
            };
            let abs = task.root(r.side).join(self.disk_rel(r.side, &r.to));
            matches!(hs_fs::hash_file_with(&abs, self.opts.progress), Ok((h, _)) if h == expected)
        });

        // 7. Plan (con hashes donde hagan falta).
        let rules = Rules { mode: task.mode, delete_policy: task.delete_policy };
        let mut plan = hs_reconcile::plan(&rules, &task.guard, &states, &pre, &renames);
        if !plan.need_hashes.is_empty() {
            // Se leen en paralelo (en un volumen de red cada archivo espera a la red).
            let keys = std::mem::take(&mut plan.need_hashes);
            let paths: Vec<[PathBuf; 2]> = keys
                .iter()
                .map(|k| [Side::A, Side::B].map(|side| task.root(side).join(self.disk_rel(side, k))))
                .collect();
            let hashes = hash_parallel(&paths, self.opts.progress);
            for (k, got) in keys.into_iter().zip(hashes) {
                let mut ok = true;
                for (side, res) in [Side::A, Side::B].into_iter().zip(got) {
                    let expected = self.cur[side.index()].get(&k).map(|m| m.size);
                    match res {
                        Ok((h, n)) if Some(n) == expected => {
                            if let Some(m) = self.cur[side.index()].get_mut(&k) {
                                m.hash = Some(h);
                            }
                            let st = states.get_mut(&k).expect("ruta planificada");
                            let slot = if side == Side::A { &mut st.a } else { &mut st.b };
                            if let Some(m) = slot {
                                m.hash = Some(h);
                            }
                        }
                        _ => ok = false,
                    }
                }
                if !ok {
                    pre.push((k, BlockReason::Unreadable));
                }
            }
            plan = hs_reconcile::plan(&rules, &task.guard, &states, &pre, &renames);
        }

        if self.opts.restore_deletes {
            discard_deletes(&mut plan, task.mode);
        }

        self.rep.blocked = plan.blocked.iter().map(|(p, r)| (p.clone(), r.describe().to_string())).collect();
        self.rep.planned = plan
            .actions
            .iter()
            .map(|a| PlannedAction {
                path: a.path.clone(),
                decision: a.decision.clone(),
                size: match a.decision {
                    Decision::Copy { from } => self.cur[from.index()].get(&a.path).map(|m| m.size),
                    _ => None,
                },
            })
            .collect();

        self.rep.timings.plan_ms = t_plan.elapsed().as_millis() as u64;

        // 7. Guarda de borrado masivo.
        let confirmed = self.opts.confirm_deletes.is_some_and(|n| plan.file_deletes <= n);
        if plan.guard_tripped && !self.opts.allow_mass_delete && !confirmed {
            self.rep.outcome = Outcome::GuardTripped { deletes: plan.file_deletes, total: plan.base_files };
            if !self.opts.dry_run {
                self.store.log(
                    task,
                    Level::Warn,
                    "mass-delete-guard",
                    None,
                    format!(
                        "el ciclo eliminaría {} de {} archivos; detenido hasta que lo confirmes",
                        plan.file_deletes, plan.base_files
                    ),
                )?;
            }
            return Ok(());
        }
        if self.opts.dry_run {
            self.rep.outcome = Outcome::DryRun;
            return Ok(());
        }

        // 8. Ejecución.
        if let Some(h) = self.opts.hooks {
            h.before_execute();
        }
        let actions = plan.actions;
        if let Some(p) = self.opts.progress {
            p.set_planned(actions.len() as u64);
        }
        let mut start = 0;
        while start < actions.len() {
            let end = (start + CHUNK).min(actions.len());
            let chunk = &actions[start..end];
            start = end;
            self.tick()?;
            self.prestage(chunk)?;
            let r = self.execute_chunk(chunk);
            // Temporales de copias que no llegaron a colocarse.
            for (_, (job, _)) in self.prestaged.drain() {
                let _ = fs::remove_file(&job.tmp);
            }
            r?;
        }
        self.flush()?;
        for (p, why) in self.rep.blocked.clone() {
            self.store.log(task, Level::Warn, "blocked", Some(&p), why)?;
        }
        self.purge_versions()?;

        // Copia coherente: si el origen cambió mientras se copiaba, la copia
        // puede mezclar dos estados. Se repite cuando vuelva a estar en calma.
        if let Some(snaps) = calm {
            for side in [Side::A, Side::B] {
                let Some(before) = &snaps[side.index()] else { continue };
                let now = hs_scan::scan_with(task.root(side), &Exclusions::new(&task.exclusions), self.opts.progress)
                    .map(|s| snapshot(&s));
                let changed = match now {
                    Ok(after) => &after != before,
                    Err(_) => true,
                };
                if changed {
                    let why = format!(
                        "copia coherente: {} cambió durante la copia; se repetirá cuando lleve {} sin cambios",
                        task.label(side),
                        human_secs(task.quiet_secs)
                    );
                    self.store.log(task, Level::Info, "waiting", None, why.clone())?;
                    self.rep.outcome = Outcome::Waiting { reason: why, retry_after_secs: task.quiet_secs + 5 };
                    break;
                }
            }
        }
        Ok(())
    }

    fn execute_chunk(&mut self, chunk: &[hs_reconcile::Action]) -> Result<(), ExecError> {
        // Copias nuevas ya en temporales: se colocan juntas, en paralelo, en
        // cuanto llega una acción de otro tipo (el plan va ordenado por ruta,
        // así que una carpeta se crea antes que su contenido).
        let mut batch: Vec<(CopyJob, hs_fs::Staged)> = Vec::new();
        for action in chunk {
            self.tick()?;
            if let Some(p) = self.opts.progress {
                p.step_done();
            }
            let path = action.path.clone();
            if matches!(action.decision, Decision::Copy { .. })
                && matches!(self.prestaged.get(&path), Some((j, StageOutcome::Staged(_))) if j.dst_meta.is_none())
                && let Some((job, StageOutcome::Staged(st))) = self.prestaged.remove(&path)
            {
                batch.push((job, st));
                continue;
            }
            if !batch.is_empty() {
                self.place_new(std::mem::take(&mut batch))?;
            }
            let r = match action.decision.clone() {
                Decision::Copy { from } => self.copy(from, &path),
                Decision::MakeDir { on } => self.make_dir(on, &path),
                Decision::Delete { on } => self.delete(on, &path),
                Decision::RemoveDir { on } => self.remove_dir(on, &path),
                Decision::MoveFrom { on, ref from } => self.rename(on, from, &path),
                Decision::AdoptBoth => self.adopt(&path),
                Decision::ForgetBase => {
                    self.rep.counts.forgotten += 1;
                    self.push_base(BaseChange::Remove(path.clone()))
                }
                Decision::Conflict => self.conflict(&path),
                Decision::Nothing | Decision::NeedHashes | Decision::Blocked(_) => Ok(()),
            };
            if let Err(e) = r {
                self.record_failure(&path, e)?;
            }
        }
        if !batch.is_empty() {
            self.place_new(batch)?;
        }
        Ok(())
    }

    /// Anota el fallo de una acción y sigue; los errores que detienen el ciclo se propagan.
    fn record_failure(&mut self, path: &RelPath, e: ExecError) -> Result<(), ExecError> {
        match e {
            ExecError::SimulatedCrash | ExecError::Cancelled | ExecError::Store(_) => Err(e),
            e => {
                self.rep.counts.failed += 1;
                self.rep.errors.push((path.clone(), e.to_string()));
                self.store.log(self.task, Level::Error, "failed", Some(path), e.to_string())?;
                Ok(())
            }
        }
    }

    /// Coloca una tanda de copias nuevas (sin nada en el destino): una
    /// transacción del diario para todas, los renombrados en paralelo y otra
    /// transacción al final. Mismas garantías que `finish_copy`: si el proceso
    /// cae, el diario deja cada archivo colocado o descartado.
    fn place_new(&mut self, items: Vec<(CopyJob, hs_fs::Staged)>) -> Result<(), ExecError> {
        let t0 = std::time::Instant::now();
        let mut ready = Vec::with_capacity(items.len());
        for (job, st) in items {
            let to = job.from.other();
            if let Err(e) = self.ensure_parent(to, &job.dst_rel) {
                let _ = fs::remove_file(&st.tmp);
                self.record_failure(&job.key, e)?;
                continue;
            }
            ready.push((job, st));
        }
        if ready.is_empty() {
            return Ok(());
        }
        self.crash("copy", "staged")?;
        let new_ops: Vec<NewOp> = ready
            .iter()
            .map(|(job, st)| NewOp {
                task_id: &self.task.id,
                cycle_id: self.cycle_id,
                kind: "copy",
                path: &job.key,
                disk_path: &job.dst_rel,
                disk_path2: Some(&job.src_rel),
                side: job.from.other(),
                phase: "staged",
                tmp: Some(&st.tmp),
            })
            .collect();
        let ops = self.store.begin_ops(&new_ops)?;
        drop(new_ops);
        self.crash("copy", "staged-recorded")?;

        let net = self.net;
        let placed = parallel_map(&ready, COPY_WORKERS, |(job, st)| -> io::Result<Option<(Stat, Option<u64>)>> {
            let sync_dir = !net[job.from.other().index()];
            if !hs_fs::commit_new(&st.tmp, &job.dst_abs, sync_dir)? {
                let _ = fs::remove_file(&st.tmp);
                return Ok(None);
            }
            hs_fs::stat_with_id(&job.dst_abs).map(Some)
        });
        self.crash("copy", "committed")?;

        let mut fx = Effects::default();
        let mut closed: Vec<(i64, &'static str, Option<String>)> = Vec::with_capacity(ops.len());
        let mut failures = Vec::new();
        for (((job, st), op), r) in ready.into_iter().zip(ops).zip(placed) {
            let (from, to, key) = (job.from, job.from.other(), job.key.clone());
            match r {
                Ok(Some((Stat::Present(mut m), id))) => {
                    m.hash = Some(st.hash);
                    if let Some(id) = id {
                        self.fid[to.index()].insert(key.clone(), id);
                    }
                    let mut src_m = job.src_meta;
                    src_m.hash = Some(st.hash);
                    self.cur[from.index()].insert(key.clone(), src_m);
                    self.cur[to.index()].insert(key.clone(), m);
                    self.disk[to.index()].insert(key.clone(), job.dst_rel);
                    fx.base.push(BaseChange::Upsert(key.clone(), self.base_from_cur(&key)?));
                    let msg = format!("copiado {} → {}", self.task.label(from), self.task.label(to));
                    fx.history.push(self.info("copy", &key, msg));
                    closed.push((op, "done", None));
                    self.rep.counts.copied += 1;
                }
                Ok(Some(_)) => {
                    let e = ExecError::Internal(format!("{key}: el archivo copiado no aparece"));
                    closed.push((op, "failed", Some(e.to_string())));
                    failures.push((key, e));
                }
                Ok(None) => {
                    // Apareció un archivo con ese nombre mientras se copiaba: no se toca.
                    closed.push((op, "skipped", None));
                    self.skip_changed(&key)?;
                }
                Err(e) => {
                    let _ = fs::remove_file(&st.tmp);
                    closed.push((op, "failed", Some(e.to_string())));
                    failures.push((key, e.into()));
                }
            }
        }
        self.flush()?;
        let refs: Vec<(i64, &str, Option<&str>)> = closed.iter().map(|(id, s, e)| (*id, *s, e.as_deref())).collect();
        self.store.commit_ops(self.task, &refs, fx)?;
        for (key, e) in failures {
            self.record_failure(&key, e)?;
        }
        self.rep.timings.place_ms += t0.elapsed().as_millis() as u64;
        Ok(())
    }

    // ---- Utilidades ---------------------------------------------------

    pub(crate) fn root(&self, side: Side) -> &Path {
        self.task.root(side)
    }

    pub(crate) fn crash(&self, kind: &str, phase: &str) -> Result<(), ExecError> {
        match self.opts.hooks {
            Some(h) if h.crash_after(kind, phase) => Err(ExecError::SimulatedCrash),
            _ => Ok(()),
        }
    }

    pub(crate) fn tick(&self) -> Result<(), ExecError> {
        if hs_core::progress::tick(self.opts.progress) {
            Ok(())
        } else {
            Err(ExecError::Cancelled)
        }
    }

    fn ensure_writable(&self, side: Side) -> Result<(), ExecError> {
        if self.task.writable(side) {
            Ok(())
        } else {
            Err(ExecError::Internal(format!("intento de escribir en el origen {}", self.task.label(side))))
        }
    }

    /// Ruta real en disco de `key` en `side`; si no existe, se deriva de la
    /// del padre (que puede tener otra normalización Unicode).
    fn disk_rel(&self, side: Side, key: &RelPath) -> PathBuf {
        if let Some(p) = self.disk[side.index()].get(key) {
            return p.clone();
        }
        match key.parent() {
            Some(parent) => self.disk_rel(side, &parent).join(key.file_name()),
            None => PathBuf::from(key.file_name()),
        }
    }

    fn stat_matches(&self, side: Side, key: &RelPath, expected: Option<&Meta>) -> Result<bool, ExecError> {
        let abs = self.root(side).join(self.disk_rel(side, key));
        Ok(match (hs_fs::stat(&abs)?, expected) {
            (Stat::Missing, None) => true,
            (Stat::Present(m), Some(e)) => hs_fs::same_meta(&m, e),
            _ => false,
        })
    }

    fn skip_changed(&mut self, key: &RelPath) -> Result<(), ExecError> {
        self.rep.counts.skipped_changed += 1;
        self.rep.notes.push(format!("{key}: cambió durante la sincronización; se reintentará"));
        Ok(())
    }

    fn version_rel(&self, op_id: i64, rel: &Path) -> PathBuf {
        let now = chrono::Local::now();
        PathBuf::from(hs_core::RESERVED_DIR)
            .join("versions")
            .join(now.format("%Y-%m-%d").to_string())
            .join(format!("{}-{op_id}", now.format("%H%M%S")))
            .join(rel)
    }

    fn base_from_cur(&self, key: &RelPath) -> Result<BaseEntry, ExecError> {
        let (Some(a), Some(b)) = (self.cur[0].get(key), self.cur[1].get(key)) else {
            return Err(ExecError::Internal(format!("{key}: falta un lado al registrar la base")));
        };
        Ok(BaseEntry {
            kind: a.kind,
            size: if a.kind == Kind::File { a.size } else { 0 },
            hash: a.hash.or(b.hash),
            a_mtime_ns: if a.kind == Kind::File { a.mtime_ns } else { 0 },
            b_mtime_ns: if b.kind == Kind::File { b.mtime_ns } else { 0 },
            a_file_id: self.fid[0].get(key).copied(),
            b_file_id: self.fid[1].get(key).copied(),
        })
    }

    fn push_base(&mut self, c: BaseChange) -> Result<(), ExecError> {
        self.pending.push(c);
        if self.pending.len() >= 1000 {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), ExecError> {
        if !self.pending.is_empty() {
            let base = std::mem::take(&mut self.pending);
            self.store.commit(self.task, None, Effects { base, ..Default::default() })?;
        }
        Ok(())
    }

    fn info(&self, kind: &'static str, path: &RelPath, message: String) -> HistoryRecord {
        HistoryRecord { level: Level::Info, kind, path: Some(path.clone()), message }
    }

    // ---- Operaciones ----------------------------------------------------

    fn adopt(&mut self, key: &RelPath) -> Result<(), ExecError> {
        let e = self.base_from_cur(key)?;
        self.rep.counts.adopted += 1;
        self.push_base(BaseChange::Upsert(key.clone(), e))
    }

    fn make_dir(&mut self, on: Side, key: &RelPath) -> Result<(), ExecError> {
        self.ensure_writable(on)?;
        if !self.stat_matches(on, key, None)? {
            return self.skip_changed(key);
        }
        let rel = self.disk_rel(on, key);
        hs_fs::ensure_dirs(self.root(on), &rel)?;
        self.cur[on.index()].insert(key.clone(), Meta::dir());
        self.disk[on.index()].insert(key.clone(), rel);
        self.rep.counts.dirs_created += 1;
        let e = self.base_from_cur(key)?;
        self.push_base(BaseChange::Upsert(key.clone(), e))
    }

    fn remove_dir(&mut self, on: Side, key: &RelPath) -> Result<(), ExecError> {
        self.ensure_writable(on)?;
        if !self.stat_matches(on, key, Some(&Meta::dir()))? {
            return self.skip_changed(key);
        }
        let abs = self.root(on).join(self.disk_rel(on, key));
        match fs::remove_dir(&abs) {
            Ok(()) => {
                if !self.net[on.index()] {
                    hs_fs::sync_parent(&abs);
                }
                self.cur[on.index()].remove(key);
                self.rep.counts.dirs_removed += 1;
                self.flush()?;
                let msg = format!("carpeta eliminada en {}", self.task.label(on));
                let h = self.info("rmdir", key, msg);
                self.store.commit(self.task, None, Effects { base: vec![BaseChange::Remove(key.clone())], history: vec![h], ..Default::default() })?;
            }
            Err(_) => {
                // No vacía (contiene algo nuevo o excluido): se conserva.
                self.rep.counts.dirs_kept += 1;
                self.rep.notes.push(format!("{key}: la carpeta no está vacía en {}; se conserva", self.task.label(on)));
            }
        }
        Ok(())
    }

    fn delete(&mut self, on: Side, key: &RelPath) -> Result<(), ExecError> {
        self.ensure_writable(on)?;
        let meta = self.cur[on.index()].get(key).cloned().ok_or_else(|| ExecError::Internal(format!("{key}: borrar algo ausente")))?;
        if !self.stat_matches(on, key, Some(&meta))? {
            return self.skip_changed(key);
        }
        let rel = self.disk_rel(on, key);
        let root = self.root(on).to_path_buf();
        let abs = root.join(&rel);
        let op = self.store.begin_op(&NewOp {
            task_id: &self.task.id,
            cycle_id: self.cycle_id,
            kind: "delete",
            path: key,
            disk_path: &rel,
            disk_path2: None,
            side: on,
            phase: "start",
            tmp: None,
        })?;
        let mut fx = Effects { base: vec![BaseChange::Remove(key.clone())], ..Default::default() };
        if self.task.delete_policy == DeletePolicy::Permanent {
            fs::remove_file(&abs)?;
            if !self.net[on.index()] {
                hs_fs::sync_parent(&abs);
            }
            fx.history.push(self.info("delete", key, format!("borrado definitivamente en {}", self.task.label(on))));
        } else {
            let vrel = self.version_rel(op, &rel);
            self.store.set_phase(op, "deleting", None, Some(&vrel), None)?;
            self.crash("delete", "before-move")?;
            hs_fs::move_aside(&abs, &root.join(&vrel), !self.net[on.index()])?;
            self.crash("delete", "moved")?;
            fx.versions.push(VersionRecord { side: on, original: key.clone(), stored: vrel, reason: "eliminado", size: Some(meta.size), hash: meta.hash });
            fx.history.push(self.info("delete", key, format!("eliminado en {} (guardado en versiones)", self.task.label(on))));
        }
        self.flush()?;
        self.store.commit(self.task, Some((op, "done", None)), fx)?;
        self.cur[on.index()].remove(key);
        self.rep.counts.deleted += 1;
        Ok(())
    }

    /// Prepara una copia sin tocar disco.
    fn prepare_copy(&mut self, from: Side, key: &RelPath) -> Result<CopyJob, ExecError> {
        let to = from.other();
        self.ensure_writable(to)?;
        let src_meta = self.cur[from.index()].get(key).cloned().ok_or_else(|| ExecError::Internal(format!("{key}: copiar sin origen")))?;
        let dst_meta = self.cur[to.index()].get(key).cloned();
        let src_rel = self.disk_rel(from, key);
        let dst_rel = self.disk_rel(to, key);
        let tmp = hs_fs::tmp_dir(self.root(to)).join(format!("{}.tmp", uuid::Uuid::new_v4()));
        Ok(CopyJob {
            from,
            key: key.clone(),
            src_abs: self.root(from).join(&src_rel),
            dst_abs: self.root(to).join(&dst_rel),
            src_rel,
            dst_rel,
            tmp,
            src_meta,
            dst_meta,
        })
    }

    /// Prepara y copia a temporales, en paralelo, las copias de un tramo del
    /// plan. Solo escribe temporales: nada visible cambia hasta `finish_copy`.
    fn prestage(&mut self, chunk: &[hs_reconcile::Action]) -> Result<(), ExecError> {
        let mut jobs = Vec::new();
        let mut free: [Option<Option<u64>>; 2] = [None, None];
        for a in chunk {
            let Decision::Copy { from } = a.decision else { continue };
            let to = from.other();
            let job = self.prepare_copy(from, &a.path)?;
            let f = free[to.index()].get_or_insert_with(|| hs_fs::free_space(self.task.root(to)));
            if !hs_fs::has_room(*f, job.src_meta.size) {
                self.prestaged.insert(a.path.clone(), (job, StageOutcome::NoSpace));
                continue;
            }
            if let Some(v) = f {
                *v = v.saturating_sub(job.src_meta.size);
            }
            jobs.push(job);
        }
        if jobs.is_empty() {
            return Ok(());
        }
        let verify = self.task.verify_after_copy;
        let progress = self.opts.progress;
        let t0 = std::time::Instant::now();
        let outcomes = parallel_map(&jobs, COPY_WORKERS, |j| stage_job(j, verify, progress));
        self.rep.timings.stage_ms += t0.elapsed().as_millis() as u64;
        for (j, o) in jobs.into_iter().zip(outcomes) {
            self.prestaged.insert(j.key.clone(), (j, o));
        }
        Ok(())
    }

    fn copy(&mut self, from: Side, key: &RelPath) -> Result<(), ExecError> {
        let (job, outcome) = match self.prestaged.remove(key) {
            Some(p) => p,
            None => {
                let job = self.prepare_copy(from, key)?;
                let to = from.other();
                let outcome = if hs_fs::has_room(hs_fs::free_space(self.root(to)), job.src_meta.size) {
                    stage_job(&job, self.task.verify_after_copy, self.opts.progress)
                } else {
                    StageOutcome::NoSpace
                };
                (job, outcome)
            }
        };
        self.finish_copy(job, outcome)
    }

    /// Coloca en su sitio un archivo ya copiado a un temporal.
    fn finish_copy(&mut self, job: CopyJob, outcome: StageOutcome) -> Result<(), ExecError> {
        let (from, key) = (job.from, job.key.clone());
        let to = from.other();
        let staged = match outcome {
            StageOutcome::Staged(s) => s,
            StageOutcome::Changed => return self.skip_changed(&key),
            StageOutcome::Cancelled => return Err(ExecError::Cancelled),
            StageOutcome::NoSpace => return Err(ExecError::NoSpace(self.task.label(to).to_string())),
            StageOutcome::Failed(e) => return Err(e.into()),
        };
        let discard = |t: &Path| {
            let _ = fs::remove_file(t);
        };
        let to_root = self.root(to).to_path_buf();
        if let Err(e) = self.ensure_parent(to, &job.dst_rel) {
            discard(&staged.tmp);
            return Err(e);
        }
        // El destino pudo cambiar mientras se copiaba en paralelo.
        if !self.stat_matches(to, &key, job.dst_meta.as_ref())? {
            discard(&staged.tmp);
            return self.skip_changed(&key);
        }
        self.crash("copy", "staged")?;
        let op = self.store.begin_op(&NewOp {
            task_id: &self.task.id,
            cycle_id: self.cycle_id,
            kind: "copy",
            path: &key,
            disk_path: &job.dst_rel,
            disk_path2: Some(&job.src_rel),
            side: to,
            phase: "staged",
            tmp: Some(&staged.tmp),
        })?;
        self.crash("copy", "staged-recorded")?;

        let sync_dir = !self.net[to.index()];
        let mut fx = Effects::default();
        if let Some(old) = &job.dst_meta {
            let vrel = self.version_rel(op, &job.dst_rel);
            self.store.set_phase(op, "versioning", None, Some(&vrel), None)?;
            self.crash("copy", "versioning")?;
            hs_fs::move_aside(&job.dst_abs, &to_root.join(&vrel), sync_dir)?;
            self.crash("copy", "old_versioned")?;
            fx.versions.push(VersionRecord { side: to, original: key.clone(), stored: vrel, reason: "sustituido", size: Some(old.size), hash: old.hash });
        }
        if job.dst_meta.is_some() {
            hs_fs::commit(&staged.tmp, &job.dst_abs, sync_dir)?;
        } else if !hs_fs::commit_new(&staged.tmp, &job.dst_abs, sync_dir)? {
            // Apareció un archivo con ese nombre mientras se copiaba: no se toca.
            discard(&staged.tmp);
            self.store.commit(self.task, Some((op, "skipped", None)), Effects::default())?;
            return self.skip_changed(&key);
        }
        self.crash("copy", "committed")?;

        let (st, id) = hs_fs::stat_with_id(&job.dst_abs)?;
        let new_dst = match st {
            Stat::Present(mut m) => {
                m.hash = Some(staged.hash);
                m
            }
            _ => return Err(ExecError::Internal(format!("{key}: el archivo copiado no aparece"))),
        };
        if let Some(id) = id {
            self.fid[to.index()].insert(key.clone(), id);
        }
        let mut src_m = job.src_meta;
        src_m.hash = Some(staged.hash);
        self.cur[from.index()].insert(key.clone(), src_m);
        self.cur[to.index()].insert(key.clone(), new_dst);
        self.disk[to.index()].insert(key.clone(), job.dst_rel);
        fx.base.push(BaseChange::Upsert(key.clone(), self.base_from_cur(&key)?));
        let msg = format!("copiado {} → {}", self.task.label(from), self.task.label(to));
        fx.history.push(self.info("copy", &key, msg));
        self.flush()?;
        self.store.commit(self.task, Some((op, "done", None)), fx)?;
        self.rep.counts.copied += 1;
        Ok(())
    }

    /// Crea (si falta) la carpeta que contendrá `rel`, sin atravesar enlaces.
    /// Las carpetas ya comprobadas en este ciclo no se vuelven a mirar: en un
    /// recurso SMB cada comprobación es un viaje de red.
    fn ensure_parent(&mut self, side: Side, rel: &Path) -> Result<(), ExecError> {
        let Some(parent) = rel.parent().filter(|p| !p.as_os_str().is_empty()) else { return Ok(()) };
        if self.safe_dirs[side.index()].contains(parent) {
            return Ok(());
        }
        hs_fs::ensure_dirs(self.task.root(side), parent)?;
        let mut p = parent.to_path_buf();
        loop {
            self.safe_dirs[side.index()].insert(p.clone());
            if !p.pop() || p.as_os_str().is_empty() {
                break;
            }
        }
        Ok(())
    }

    /// Ambos lados cambiaron: el más reciente conserva el nombre y el otro
    /// se guarda como copia de conflicto en ambos lados. Nada se pierde.
    fn conflict(&mut self, key: &RelPath) -> Result<(), ExecError> {
        let (Some(a), Some(b)) = (self.cur[0].get(key).cloned(), self.cur[1].get(key).cloned()) else {
            return Err(ExecError::Internal(format!("{key}: conflicto sin ambos lados")));
        };
        let winner = if b.mtime_ns > a.mtime_ns { Side::B } else { Side::A };
        let loser = winner.other();
        self.ensure_writable(loser)?;
        self.ensure_writable(winner)?;
        let lmeta = if loser == Side::A { a } else { b };
        if !self.stat_matches(loser, key, Some(&lmeta))? {
            return self.skip_changed(key);
        }

        let cname = self.conflict_name(key, loser)?;
        let lrel = self.disk_rel(loser, key);
        let crel = lrel.with_file_name(cname.file_name());
        let root = self.root(loser).to_path_buf();
        if !matches!(hs_fs::stat(&root.join(&crel))?, Stat::Missing) {
            return self.skip_changed(key);
        }

        // 1. Apartar la versión perdedora con su nombre de conflicto.
        let op = self.store.begin_op(&NewOp {
            task_id: &self.task.id,
            cycle_id: self.cycle_id,
            kind: "conflict-rename",
            path: &cname,
            disk_path: &crel,
            disk_path2: Some(&lrel),
            side: loser,
            phase: "start",
            tmp: None,
        })?;
        fs::rename(root.join(&lrel), root.join(&crel))?;
        if !self.net[loser.index()] {
            hs_fs::sync_parent(&root.join(&crel));
        }
        let fx = Effects {
            conflict: Some(ConflictRecord { path: key.clone(), conflict_path: cname.clone(), winner }),
            history: vec![HistoryRecord {
                level: Level::Warn,
                kind: "conflict",
                path: Some(key.clone()),
                message: format!(
                    "conflicto: se conserva la versión de {} y la de {} queda como «{}»",
                    self.task.label(winner),
                    self.task.label(loser),
                    cname.file_name()
                ),
            }],
            ..Default::default()
        };
        self.flush()?;
        self.store.commit(self.task, Some((op, "done", None)), fx)?;
        self.cur[loser.index()].remove(key);
        self.disk[loser.index()].remove(key);
        if let Some(id) = self.fid[loser.index()].remove(key) {
            self.fid[loser.index()].insert(cname.clone(), id);
        }
        self.cur[loser.index()].insert(cname.clone(), lmeta);
        self.disk[loser.index()].insert(cname.clone(), crel);
        self.crash("conflict", "renamed")?;

        // 2. La versión ganadora ocupa el nombre en el lado perdedor.
        self.copy(winner, key)?;
        // 3. La copia de conflicto llega también al lado ganador.
        self.copy(loser, &cname)?;
        self.rep.counts.conflicts += 1;
        Ok(())
    }

    /// El usuario renombró `from` → `to` en el otro lado: se renombra aquí
    /// también, sin borrar ni volver a copiar.
    fn rename(&mut self, on: Side, from: &RelPath, to: &RelPath) -> Result<(), ExecError> {
        self.ensure_writable(on)?;
        let meta = self.cur[on.index()].get(from).cloned().ok_or_else(|| ExecError::Internal(format!("{from}: renombrar algo ausente")))?;
        if !self.stat_matches(on, from, Some(&meta))? || !self.stat_matches(on, to, None)? {
            return self.skip_changed(to);
        }
        let root = self.root(on).to_path_buf();
        let from_rel = self.disk_rel(on, from);
        let to_rel = self.disk_rel(on, to);
        if let Some(parent) = to_rel.parent().filter(|p| !p.as_os_str().is_empty()) {
            hs_fs::ensure_dirs(&root, parent)?;
        }
        hs_fs::check_inside(&root, &to_rel)?;
        hs_fs::check_inside(&root, &from_rel)?;
        let op = self.store.begin_op(&NewOp {
            task_id: &self.task.id,
            cycle_id: self.cycle_id,
            kind: "rename",
            path: to,
            disk_path: &to_rel,
            disk_path2: Some(&from_rel),
            side: on,
            phase: "start",
            tmp: None,
        })?;
        self.crash("rename", "before")?;
        fs::rename(root.join(&from_rel), root.join(&to_rel))?;
        if !self.net[on.index()] {
            hs_fs::sync_parent(&root.join(&to_rel));
        }
        self.crash("rename", "done")?;

        self.cur[on.index()].remove(from);
        self.disk[on.index()].remove(from);
        self.cur[on.index()].insert(to.clone(), meta);
        self.disk[on.index()].insert(to.clone(), to_rel);
        if let Some(id) = self.fid[on.index()].remove(from) {
            self.fid[on.index()].insert(to.clone(), id);
        }
        let mut entry = self.base_from_cur(to)?;
        // El contenido no cambió: se conserva el hash de la base anterior.
        if entry.hash.is_none() {
            entry.hash = self.store.load_base_entry(&self.task.id, from)?.and_then(|b| b.hash);
        }
        let msg = format!("renombrado en {} (antes {from})", self.task.label(on));
        let fx = Effects {
            base: vec![BaseChange::Remove(from.clone()), BaseChange::Upsert(to.clone(), entry)],
            history: vec![self.info("rename", to, msg)],
            ..Default::default()
        };
        self.flush()?;
        self.store.commit(self.task, Some((op, "done", None)), fx)?;
        self.rep.counts.renamed += 1;
        Ok(())
    }

    fn conflict_name(&self, key: &RelPath, loser: Side) -> Result<RelPath, ExecError> {
        let name = key.file_name();
        let (stem, ext) = match name.rfind('.') {
            Some(i) if i > 0 => (&name[..i], &name[i..]),
            _ => (name, ""),
        };
        let ts = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
        let label = self.task.label(loser);
        for n in 1..1000 {
            let suffix = if n == 1 { String::new() } else { format!(" {n}") };
            let candidate = key
                .with_file_name(&format!("{stem} (conflicto {label} {ts}{suffix}){ext}"))
                .map_err(|e| ExecError::Internal(e.to_string()))?;
            let taken = self.cur[0].contains_key(&candidate) || self.cur[1].contains_key(&candidate);
            if !taken {
                return Ok(candidate);
            }
        }
        Err(ExecError::Internal(format!("{key}: no hay nombre libre para la copia de conflicto")))
    }

    // ---- Mantenimiento --------------------------------------------------

    fn clean_tmp(&mut self) {
        for side in [Side::A, Side::B] {
            if !self.task.writable(side) {
                continue;
            }
            if let Ok(rd) = fs::read_dir(hs_fs::tmp_dir(self.root(side))) {
                for e in rd.flatten() {
                    if e.file_name().to_str().is_some_and(|n| n.ends_with(".tmp")) {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
    }

    fn purge_versions(&mut self) -> Result<(), ExecError> {
        let expired = self.store.expired_versions(&self.task.id, &hs_store::now())?;
        for v in expired {
            self.tick()?;
            if !self.task.writable(v.side) || !v.stored.starts_with(Path::new(hs_core::RESERVED_DIR).join("versions")) {
                continue;
            }
            let root = self.root(v.side).to_path_buf();
            let abs = root.join(&v.stored);
            match fs::remove_file(&abs) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(_) => continue,
            }
            if let Some(parent) = abs.parent() {
                hs_fs::prune_empty_dirs(parent, &hs_fs::internal_dir(&root).join("versions"));
            }
            self.store.delete_version(v.id)?;
            self.rep.counts.purged_versions += 1;
        }
        Ok(())
    }
}

/// Convierte las eliminaciones de un plan en su contrario (ver
/// `CycleOptions::restore_deletes`).
fn discard_deletes(plan: &mut hs_reconcile::Plan, mode: hs_core::Mode) {
    use hs_core::Mode;
    let mut forward = Vec::new();
    let mut rest = Vec::new();
    for a in std::mem::take(&mut plan.actions) {
        let decision = match (&a.decision, mode) {
            // El archivo sigue en `on`: se copia de vuelta al lado donde se borró.
            (Decision::Delete { on }, Mode::TwoWay) => Decision::Copy { from: *on },
            (Decision::RemoveDir { on }, Mode::TwoWay) => Decision::MakeDir { on: on.other() },
            // En un sentido el origen no se toca: se conserva en el destino y se deja de seguir.
            (Decision::Delete { .. } | Decision::RemoveDir { .. }, Mode::OneWay) => Decision::ForgetBase,
            _ => {
                rest.push(a);
                continue;
            }
        };
        forward.push(hs_reconcile::Action { path: a.path, decision });
    }
    // Las carpetas recreadas van antes que su contenido: orden por ruta.
    rest.extend(forward);
    let (mut ahead, behind): (Vec<_>, Vec<_>) =
        rest.into_iter().partition(|a| !matches!(a.decision, Decision::Delete { .. } | Decision::RemoveDir { .. }));
    ahead.sort_by(|x, y| x.path.cmp(&y.path));
    ahead.extend(behind);
    plan.actions = ahead;
    plan.file_deletes = 0;
    plan.guard_tripped = false;
}

/// Lo que identifica el estado de un árbol: ruta, tipo, tamaño y fecha.
type Snapshot = BTreeMap<RelPath, (bool, u64, i64)>;

fn snapshot(s: &Scan) -> Snapshot {
    s.entries.iter().map(|(k, e)| (k.clone(), (e.meta.kind == hs_core::Kind::Dir, e.meta.size, e.meta.mtime_ns))).collect()
}

/// Segundos desde el último cambio visible en un árbol (fecha más reciente).
fn seconds_since_last_change(s: &Scan) -> u64 {
    let newest = s.entries.values().map(|e| e.meta.mtime_ns).max().unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0);
    (now.saturating_sub(newest).max(0) / 1_000_000_000) as u64
}

fn human_secs(s: u64) -> String {
    if s < 120 {
        format!("{s} s")
    } else if s < 7200 {
        format!("{} min", s / 60)
    } else {
        format!("{} h", s / 3600)
    }
}

/// Hash y tamaño leído de los dos lados de una ruta.
type HashPair = [std::io::Result<(hs_core::Hash, u64)>; 2];

/// Hashes de varios pares de archivos con varios hilos, en el mismo orden.
fn hash_parallel(paths: &[[PathBuf; 2]], progress: Option<&hs_core::Progress>) -> Vec<HashPair> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    const WORKERS: usize = 8;
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<Option<HashPair>>> = Mutex::new((0..paths.len()).map(|_| None).collect());
    std::thread::scope(|sc| {
        for _ in 0..WORKERS.min(paths.len()) {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(pair) = paths.get(i) else { break };
                let r = [hs_fs::hash_file_with(&pair[0], progress), hs_fs::hash_file_with(&pair[1], progress)];
                out.lock().expect("hashes")[i] = Some(r);
            });
        }
    });
    out.into_inner()
        .expect("hashes")
        .into_iter()
        .map(|r| r.expect("todos calculados"))
        .collect()
}
