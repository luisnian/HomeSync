//! `homesync`: CLI para crear tareas, simular y sincronizar con el motor real.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use hs_core::task::DEFAULT_EXCLUSIONS;
use hs_core::{DeletePolicy, MassDeleteGuard, Mode};
use hs_exec::{CycleReport, NewTask, Outcome, OwnedOptions, Supervised};
use hs_service::{Notice, Service, ServiceConfig};
use hs_store::Store;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "homesync", version, about = "Motor de sincronización HomeSync")]
struct Cli {
    /// Base de datos (por defecto, la de la aplicación).
    #[arg(long, global = true, env = "HOMESYNC_DB")]
    db: Option<PathBuf>,
    /// Socket del servicio `homesyncd` (por defecto, el de la aplicación).
    #[arg(long, global = true, env = "HOMESYNC_SOCKET")]
    socket: Option<PathBuf>,
    /// Segundos sin progreso tras los que un volumen se da por bloqueado.
    #[arg(long, global = true, default_value_t = 60)]
    stall_secs: u64,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Gestión de tareas.
    #[command(subcommand)]
    Task(TaskCmd),
    /// Simula un ciclo y muestra lo que haría, sin escribir nada.
    Plan { name: String },
    /// Ejecuta un ciclo de sincronización.
    Sync {
        name: String,
        /// Confirma que quieres superar la guarda de borrado masivo.
        #[arg(long)]
        allow_mass_delete: bool,
    },
    /// Mantiene la tarea sincronizada: un ciclo al empezar (recoge lo cambiado
    /// con la app cerrada), otro tras cada racha de cambios y otro periódico.
    Watch {
        name: String,
        /// Espera sin cambios antes de sincronizar, en milisegundos.
        #[arg(long, default_value_t = 2000)]
        debounce_ms: u64,
        /// Reconciliación completa periódica, en segundos (detecta cambios en SMB).
        #[arg(long, default_value_t = 300)]
        rescan_secs: u64,
    },
    /// Compara los dos lados archivo por archivo (nombre y contenido).
    Verify { name: String },
    /// Pausa una tarea en el servicio.
    Pause { name: String },
    /// Reanuda (activa) una tarea en el servicio.
    Resume { name: String },
    /// Estado de las tareas según el servicio `homesyncd`.
    Status,
    /// Llama a un método de la API local del servicio (diagnóstico).
    Rpc {
        method: String,
        /// Parámetros en JSON.
        #[arg(default_value = "{}")]
        params: String,
    },
    /// Historial reciente de una tarea.
    History {
        name: String,
        #[arg(long, default_value_t = 30)]
        limit: u32,
    },
    /// Conflictos abiertos.
    Conflicts { name: String },
    /// Versiones recuperables.
    Versions { name: String },
    /// Rutas protegidas de este equipo: HomeSync nunca escribe en ellas (solo
    /// pueden ser el origen de una copia en un sentido).
    #[command(subcommand)]
    Protect(ProtectCmd),
    /// Mide el coste de cada operación de archivo en una carpeta (p. ej. del
    /// NAS) y cuánto ayuda hacerlas en paralelo. Trabaja en una subcarpeta
    /// nueva que crea dentro de DIR y no toca nada más.
    Netbench {
        dir: PathBuf,
        /// Archivos por prueba.
        #[arg(long, default_value_t = 160)]
        n: usize,
    },
}

#[derive(Subcommand)]
enum ProtectCmd {
    /// Protege una ruta (p. ej. un volumen de Time Machine).
    Add { path: PathBuf },
    /// Deja de proteger una ruta.
    Remove { path: PathBuf },
    /// Lista las rutas protegidas.
    List,
}

#[derive(Clone, Copy, ValueEnum)]
enum ModeArg {
    OneWay,
    TwoWay,
}

#[derive(Clone, Copy, ValueEnum)]
enum PolicyArg {
    Versions,
    Keep,
    Permanent,
}

#[derive(Subcommand)]
enum TaskCmd {
    /// Crea una tarea.
    Add {
        #[arg(long)]
        name: String,
        /// Carpeta A (origen en unidireccional).
        #[arg(long)]
        a: PathBuf,
        /// Carpeta B (destino en unidireccional).
        #[arg(long)]
        b: PathBuf,
        #[arg(long, value_enum, default_value_t = ModeArg::OneWay)]
        mode: ModeArg,
        #[arg(long, value_enum, default_value_t = PolicyArg::Versions)]
        delete_policy: PolicyArg,
        #[arg(long, default_value_t = 30)]
        retention_days: u32,
        #[arg(long, default_value = "A")]
        label_a: String,
        #[arg(long, default_value = "B")]
        label_b: String,
        /// Patrón de exclusión adicional (repetible).
        #[arg(long = "exclude")]
        exclude: Vec<String>,
        /// No usar las exclusiones por defecto.
        #[arg(long)]
        no_default_exclusions: bool,
        /// No releer el temporal antes de sustituir (más rápido, menos seguro).
        #[arg(long)]
        no_verify: bool,
        /// Copia coherente: segundos que el origen debe llevar sin cambios
        /// antes de copiar (p. ej. 900 para Time Machine). 0 = desactivada.
        #[arg(long, default_value_t = 0)]
        quiet_secs: u64,
        /// Guarda de borrado masivo: porcentaje máximo de archivos por ciclo.
        #[arg(long)]
        guard_percent: Option<u32>,
        /// Guarda de borrado masivo: máximo absoluto de eliminaciones por ciclo.
        #[arg(long)]
        guard_max: Option<u64>,
    },
    /// Lista las tareas.
    List,
}

fn default_db() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME no definido; usa --db")?;
    let base = PathBuf::from(home);
    Ok(if cfg!(target_os = "macos") {
        base.join("Library/Application Support/HomeSync/homesync.db")
    } else {
        base.join(".local/share/homesync/homesync.db")
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    if let Cmd::Netbench { dir, n } = &cli.cmd {
        netbench::run(dir, *n)?;
        return Ok(ExitCode::SUCCESS);
    }
    let db = match cli.db {
        Some(p) => p,
        None => default_db()?,
    };
    let store = Store::open(&db).with_context(|| format!("abriendo {}", db.display()))?;
    let stall = Duration::from_secs(cli.stall_secs.max(5));
    let load = |store: &Store, name: &str| -> Result<hs_core::TaskConfig> {
        store.task_by_name(name)?.with_context(|| format!("no existe la tarea «{name}»"))
    };

    match cli.cmd {
        Cmd::Task(TaskCmd::Add {
            name,
            a,
            b,
            mode,
            delete_policy,
            retention_days,
            label_a,
            label_b,
            exclude,
            no_default_exclusions,
            no_verify,
            quiet_secs,
            guard_percent,
            guard_max,
        }) => {
            let mut exclusions: Vec<String> =
                if no_default_exclusions { vec![] } else { DEFAULT_EXCLUSIONS.iter().map(|s| s.to_string()).collect() };
            exclusions.extend(exclude);
            let t = hs_exec::create_task(
                &store,
                NewTask {
                    name,
                    mode: match mode {
                        ModeArg::OneWay => Mode::OneWay,
                        ModeArg::TwoWay => Mode::TwoWay,
                    },
                    root_a: a,
                    root_b: b,
                    label_a,
                    label_b,
                    delete_policy: match delete_policy {
                        PolicyArg::Versions => DeletePolicy::MoveToVersions,
                        PolicyArg::Keep => DeletePolicy::Keep,
                        PolicyArg::Permanent => DeletePolicy::Permanent,
                    },
                    retention_days,
                    guard: MassDeleteGuard {
                        max_percent: guard_percent.unwrap_or(MassDeleteGuard::default().max_percent).clamp(1, 100),
                        max_count: guard_max.unwrap_or(MassDeleteGuard::default().max_count).max(1),
                        ..MassDeleteGuard::default()
                    },
                    exclusions,
                    verify_after_copy: !no_verify,
                    quiet_secs,
                },
            )?;
            // Una tarea nueva empieza en pausa: primero se revisa la simulación.
            store.set_paused(&t.id, true)?;
            notify_daemon(&cli.socket);
            println!("Tarea «{}» creada ({}), en pausa.", t.name, t.id);
            println!("Revisa la simulación con «homesync plan \"{0}\"» y actívala con «homesync resume \"{0}\"».", t.name);
        }
        Cmd::Task(TaskCmd::List) => {
            let tasks = store.tasks()?;
            if tasks.is_empty() {
                println!("No hay tareas.");
            }
            for t in tasks {
                let arrow = if t.mode == Mode::OneWay { "→" } else { "↔" };
                println!("{}  {} {} {}  [{}]", t.name, t.root_a.display(), arrow, t.root_b.display(), t.delete_policy.as_str());
            }
        }
        Cmd::Plan { name } => {
            let t = load(&store, &name)?;
            return supervised_once(store, t, OwnedOptions { dry_run: true, ..Default::default() }, stall);
        }
        Cmd::Sync { name, allow_mass_delete } => {
            let t = load(&store, &name)?;
            return supervised_once(store, t, OwnedOptions { allow_mass_delete, ..Default::default() }, stall);
        }
        Cmd::Watch { name, debounce_ms, rescan_secs } => {
            let t = load(&store, &name)?;
            drop(store);
            watch_loop(db, &t, Duration::from_millis(debounce_ms), Duration::from_secs(rescan_secs.max(1)), stall)?;
        }
        Cmd::Verify { name } => {
            let t = load(&store, &name)?;
            let r = hs_exec::verify(&t, None)?;
            for p in &r.only_a {
                println!("  solo en {}: {p}", t.label_a);
            }
            for p in &r.only_b {
                println!("  solo en {}: {p}", t.label_b);
            }
            for p in &r.differ {
                println!("  distinto: {p}");
            }
            for p in &r.skipped {
                println!("  sin comprobar (en uso, ilegible o bloqueado): {p}");
            }
            if r.identical() {
                println!("Idénticos: {} archivos y {} carpetas comprobados.", r.files, r.dirs);
                return Ok(ExitCode::SUCCESS);
            }
            println!("Hay diferencias: {} solo en {}, {} solo en {}, {} distintos.", r.only_a.len(), t.label_a, r.only_b.len(), t.label_b, r.differ.len());
            return Ok(ExitCode::from(4));
        }
        Cmd::Pause { name } => set_pause(&store, &cli.socket, &name, true)?,
        Cmd::Resume { name } => set_pause(&store, &cli.socket, &name, false)?,
        Cmd::Status => {
            let sock = cli.socket.clone().or_else(hs_ipc::default_socket).context("usa --socket")?;
            let v = hs_ipc::call(&sock, "system.status", serde_json::json!({}))?;
            let tasks = v["tasks"].as_array().cloned().unwrap_or_default();
            if tasks.is_empty() {
                println!("El servicio no tiene tareas.");
            }
            for t in tasks {
                let arrow = if t["mode"] == "one-way" { "→" } else { "↔" };
                println!(
                    "{}  [{}]  {} {} {}{}",
                    t["name"].as_str().unwrap_or("?"),
                    t["state"].as_str().unwrap_or("?"),
                    t["label_a"].as_str().unwrap_or("A"),
                    arrow,
                    t["label_b"].as_str().unwrap_or("B"),
                    t["message"].as_str().map(|m| format!("  — {m}")).unwrap_or_default()
                );
            }
        }
        Cmd::Rpc { method, params } => {
            let sock = cli.socket.clone().or_else(hs_ipc::default_socket).context("usa --socket")?;
            let p: serde_json::Value = serde_json::from_str(&params).context("parámetros JSON no válidos")?;
            let v = hs_ipc::call(&sock, &method, p)?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Cmd::History { name, limit } => {
            let t = load(&store, &name)?;
            for h in store.history(&t.id, limit)? {
                println!("{}  {:5}  {:10}  {}  {}", h.ts, h.level, h.kind, h.path.unwrap_or_default(), h.message);
            }
        }
        Cmd::Conflicts { name } => {
            let t = load(&store, &name)?;
            let c = store.conflicts(&t.id)?;
            if c.is_empty() {
                println!("No hay conflictos abiertos.");
            }
            for c in c {
                println!("{}  {}  (copia: {}, ganó {})", c.detected_at, c.path, c.conflict_path, c.winner);
            }
        }
        Cmd::Netbench { .. } => unreachable!("atendido antes de abrir la base de datos"),
        Cmd::Protect(cmd) => {
            let mut list = store.protected_roots()?;
            match cmd {
                ProtectCmd::Add { path } => {
                    // Se guarda tal cual y también resuelta, por si es un enlace.
                    let canon = std::fs::canonicalize(&path).unwrap_or(path.clone());
                    for p in [path, canon] {
                        if !list.contains(&p) {
                            list.push(p);
                        }
                    }
                    for t in store.tasks()? {
                        if let Err(e) = t.check_protected(&list) {
                            anyhow::bail!("la tarea «{}» ya escribe ahí: {e}", t.name);
                        }
                    }
                    store.set_protected_roots(&list)?;
                }
                ProtectCmd::Remove { path } => {
                    let canon = std::fs::canonicalize(&path).unwrap_or(path.clone());
                    list.retain(|p| p != &path && p != &canon);
                    store.set_protected_roots(&list)?;
                }
                ProtectCmd::List => {}
            }
            for p in store.protected_roots()? {
                println!("{}", p.display());
            }
        }
        Cmd::Versions { name } => {
            let t = load(&store, &name)?;
            for v in store.versions(&t.id)? {
                let root = t.root(v.side);
                println!("{}  {}  {}  → {}  (caduca {})", v.created_at, v.reason, v.original, root.join(&v.stored).display(), v.expires_at);
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn exit_for(rep: &CycleReport) -> ExitCode {
    match rep.outcome {
        Outcome::Completed | Outcome::DryRun if rep.errors.is_empty() => ExitCode::SUCCESS,
        Outcome::Completed | Outcome::DryRun => ExitCode::from(2),
        _ => ExitCode::from(3),
    }
}

fn print_report(t: &hs_core::TaskConfig, rep: &CycleReport, dry: bool) {
    match &rep.outcome {
        Outcome::Unavailable(why) => {
            println!("No disponible: {why}");
            return;
        }
        Outcome::Waiting { reason, .. } => {
            println!("En espera: {reason}");
            return;
        }
        Outcome::Busy => {
            println!("Otra sincronización de esta tarea está en marcha.");
            return;
        }
        Outcome::GuardTripped { deletes, total } => {
            println!("Detenido por seguridad: se eliminarían {deletes} de {total} archivos.");
            println!("Revisa la simulación y, si es correcto, repite con --allow-mass-delete.");
        }
        _ => {}
    }
    let actions: Vec<_> = rep.planned.iter().filter(|a| !matches!(a.decision, hs_reconcile::Decision::AdoptBoth | hs_reconcile::Decision::ForgetBase)).collect();
    if dry || matches!(rep.outcome, Outcome::GuardTripped { .. }) {
        if actions.is_empty() {
            println!("Nada que hacer: ambos lados están al día.");
        }
        for a in &actions {
            println!("  {:<40}  {}", hs_exec::describe(t, &a.decision), a.path);
        }
    } else {
        let c = &rep.counts;
        println!(
            "Hecho: {} copiados, {} renombrados, {} carpetas creadas, {} eliminados, {} carpetas eliminadas, {} conflictos, {} registrados sin copiar.",
            c.copied, c.renamed, c.dirs_created, c.deleted, c.dirs_removed, c.conflicts, c.adopted
        );
        if c.recovered > 0 {
            println!("Recuperadas {} operaciones interrumpidas.", c.recovered);
        }
        if c.purged_versions > 0 {
            println!("Purgadas {} versiones caducadas.", c.purged_versions);
        }
    }
    for (p, why) in &rep.blocked {
        println!("  BLOQUEADO  {p}: {why}");
    }
    for (p, e) in &rep.errors {
        println!("  ERROR      {p}: {e}");
    }
    for n in &rep.notes {
        println!("  nota: {n}");
    }
    println!("Tiempos: {}", rep.timings);
}

fn supervised_once(mut store: Store, t: hs_core::TaskConfig, opts: OwnedOptions, stall: Duration) -> Result<ExitCode> {
    let mut total: Option<CycleReport> = None;
    let mut attempt = 0;
    loop {
        attempt += 1;
        match hs_exec::run_supervised(store, t.clone(), opts, stall) {
            Supervised::Done(f) => {
                let (s, r) = *f;
                store = s;
                let mut rep = r?;
                if let Some(prev) = &total {
                    let mut c = prev.counts.clone();
                    c.add(&rep.counts);
                    c.skipped_changed = rep.counts.skipped_changed;
                    rep.counts = c;
                }
                // Algo cambiaba mientras se leía (p. ej. la caché de atributos de SMB aún
                // no estaba al día): se repite en unos segundos, hasta tres veces.
                let retry = !opts.dry_run
                    && attempt < 3
                    && matches!(rep.outcome, Outcome::Completed)
                    && rep.counts.skipped_changed > 0;
                total = Some(rep);
                if retry {
                    std::thread::sleep(Duration::from_secs(3));
                    continue;
                }
                let rep = total.expect("informe");
                print_report(&t, &rep, opts.dry_run);
                return Ok(exit_for(&rep));
            }
            Supervised::Stalled(_) => return Ok(stalled_exit(stall)),
        }
    }
}

fn stalled_exit(stall: Duration) -> ExitCode {
    println!(
        "Un volumen no responde desde hace {} s (¿NAS apagado o red caída?). Se detiene sin tocar nada más; \
         lo que quedara a medias se recupera en la próxima sincronización.",
        stall.as_secs()
    );
    ExitCode::from(3)
}

fn watch_loop(db: PathBuf, t: &hs_core::TaskConfig, debounce: Duration, rescan: Duration, stall: Duration) -> Result<()> {
    let service = Service::new(ServiceConfig {
        db,
        debounce,
        rescan,
        stall,
        only_task: Some(t.id.clone()),
        ignore_pause: true,
        unavailable_alert: Duration::from_secs(1800),
        events: false,
    });
    println!("Vigilando «{}». Ctrl+C para salir.", t.name);
    service.run(&mut |n| match n {
        Notice::Report(t, rep) => print_cycle_line(t, rep),
        Notice::Stalled(_, d) => println!("[{}] Un volumen no responde desde hace {} s; en espera.", hora(), d.as_secs()),
        Notice::Resumed(_) => println!("[{}] El volumen vuelve a responder; se reanuda.", hora()),
        Notice::Watching(true, _) => println!("Cambios en tiempo real activados."),
        Notice::Watching(false, why) => println!("Sin vigilancia en tiempo real ({why}); se comprobará cada {} s.", rescan.as_secs()),
    })?;
    Ok(())
}

fn set_pause(store: &Store, socket: &Option<PathBuf>, name: &str, pause: bool) -> Result<()> {
    let t = store.task_by_name(name)?.with_context(|| format!("no existe la tarea «{name}»"))?;
    store.set_paused(&t.id, pause)?;
    notify_daemon(socket);
    println!("Tarea «{}» {}.", t.name, if pause { "en pausa" } else { "activa" });
    Ok(())
}

/// Avisa al servicio (si está en marcha) de que la lista de tareas cambió.
fn notify_daemon(socket: &Option<PathBuf>) {
    if let Some(s) = socket.clone().or_else(hs_ipc::default_socket) {
        let _ = hs_ipc::call(&s, "system.reload", serde_json::json!({}));
    }
}

fn hora() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

fn print_cycle_line(t: &hs_core::TaskConfig, rep: &CycleReport) {
    let hora = hora();
    match &rep.outcome {
        Outcome::Unavailable(why) => println!("[{hora}] En espera: {why}"),
        Outcome::Waiting { reason, .. } => println!("[{hora}] En espera: {reason}"),
        Outcome::Busy => println!("[{hora}] Otra sincronización en marcha; se reintentará."),
        Outcome::GuardTripped { deletes, total } => {
            println!("[{hora}] Detenido: se eliminarían {deletes} de {total} archivos. Revisa con «homesync plan \"{}\"».", t.name)
        }
        _ => {
            let c = &rep.counts;
            let total = c.copied + c.renamed + c.deleted + c.dirs_created + c.dirs_removed + c.conflicts;
            if total > 0 || !rep.errors.is_empty() || !rep.blocked.is_empty() {
                println!(
                    "[{hora}] {} copiados, {} renombrados, {} eliminados, {} conflictos, {} bloqueados, {} errores",
                    c.copied, c.renamed, c.deleted, c.conflicts, rep.blocked.len(), rep.errors.len()
                );
            }
        }
    }
}

/// Medición de operaciones de archivo (ver `homesync netbench`).
mod netbench {
    use anyhow::{Context, Result};
    use std::fs::{self, File, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant, SystemTime};

    /// Ejecuta `f(i)` para i en 0..n con `threads` hilos; devuelve ms por operación (tiempo real / n).
    fn timed(n: usize, threads: usize, f: impl Fn(usize) -> std::io::Result<()> + Sync) -> Result<f64> {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let err = std::sync::Mutex::new(None);
        let t0 = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..threads.min(n) {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    if let Err(e) = f(i) {
                        *err.lock().unwrap() = Some(e);
                        break;
                    }
                });
            }
        });
        if let Some(e) = err.into_inner().unwrap() {
            return Err(e.into());
        }
        Ok(t0.elapsed().as_secs_f64() * 1000.0 / n as f64)
    }

    fn create(path: &Path, mtime: bool, fsync: bool) -> std::io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(path)?;
        f.write_all(b"homesync netbench\n")?;
        if mtime {
            f.set_modified(SystemTime::now() - Duration::from_secs(3600))?;
        }
        if fsync {
            f.sync_all()?;
        }
        Ok(())
    }

    struct Row {
        what: &'static str,
        one: f64,
        eight: f64,
    }

    pub fn run(dir: &Path, n: usize) -> Result<()> {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let base = dir.join(format!("HomeSync-red-{stamp}"));
        fs::create_dir(&base).with_context(|| format!("creando {}", base.display()))?;
        println!("Midiendo en {} con {n} archivos por prueba…", base.display());
        let mut round = 0usize;
        // Cada medición en carpetas propias y nuevas, para que no se mezclen.
        let mut fresh = |subdirs: usize| -> Result<(PathBuf, Vec<PathBuf>)> {
            round += 1;
            let r = base.join(format!("r{round:02}"));
            fs::create_dir(&r)?;
            let mut ds = Vec::new();
            for k in 0..subdirs {
                let d = r.join(format!("d{k}"));
                fs::create_dir(&d)?;
                ds.push(d);
            }
            Ok((r, ds))
        };
        let mut rows = Vec::new();

        // 1. Crear y cerrar archivos pequeños, en la misma carpeta.
        let mut pair = |what: &'static str, mtime: bool, fsync: bool, spread: bool| -> Result<()> {
            let (_, d1) = fresh(1)?;
            let one = timed(n, 1, |i| create(&d1[0].join(format!("f{i}")), mtime, fsync))?;
            let (_, d8) = fresh(8)?;
            let eight = timed(n, 8, |i| {
                let d = if spread { &d8[i % 8] } else { &d8[0] };
                create(&d.join(format!("f{i}")), mtime, fsync)
            })?;
            rows.push(Row { what, one, eight });
            Ok(())
        };
        pair("crear + escribir + cerrar (misma carpeta)", false, false, false)?;
        pair("  + fecha de modificación", true, false, false)?;
        pair("  + forzar a disco (F_FULLFSYNC)", true, true, false)?;
        pair("crear + fecha + forzar (8 carpetas)", true, true, true)?;

        // 2. Renombrados: dentro de la carpeta y desde una carpeta de temporales.
        let mut renames = |what: &'static str, cross: bool| -> Result<()> {
            let mut measure = |threads: usize| -> Result<f64> {
                let (r, ds) = fresh(2)?;
                let (src, dst) = (&ds[0], if cross { &ds[1] } else { &ds[0] });
                for i in 0..n {
                    File::create(src.join(format!("t{i}")))?;
                }
                let _ = r;
                timed(n, threads, |i| fs::rename(src.join(format!("t{i}")), dst.join(format!("f{i}"))))
            };
            let one = measure(1)?;
            let eight = measure(8)?;
            rows.push(Row { what, one, eight });
            Ok(())
        };
        renames("renombrar dentro de la carpeta", false)?;
        renames("renombrar entre carpetas (temporales → destino)", true)?;

        // 3. Leer metadatos y leer un archivo pequeño.
        let (_, ds) = fresh(1)?;
        for i in 0..n {
            create(&ds[0].join(format!("f{i}")), false, false)?;
        }
        let one = timed(n, 1, |i| fs::symlink_metadata(ds[0].join(format!("f{i}"))).map(|_| ()))?;
        let eight = timed(n, 8, |i| fs::symlink_metadata(ds[0].join(format!("f{i}"))).map(|_| ()))?;
        rows.push(Row { what: "leer metadatos", one, eight });
        let one = timed(n, 1, |i| fs::read(ds[0].join(format!("f{i}"))).map(|_| ()))?;
        let eight = timed(n, 8, |i| fs::read(ds[0].join(format!("f{i}"))).map(|_| ()))?;
        rows.push(Row { what: "abrir + leer + cerrar", one, eight });

        println!();
        println!("{:<50} {:>12} {:>12} {:>9}", "operación (ms por archivo)", "1 hilo", "8 hilos", "mejora");
        for r in &rows {
            println!("{:<50} {:>12.2} {:>12.2} {:>8.1}×", r.what, r.one, r.eight, r.one / r.eight.max(0.001));
        }
        println!();
        println!("Para borrar la carpeta de la medición:  rm -rf \"{}\"", base.display());
        Ok(())
    }
}
