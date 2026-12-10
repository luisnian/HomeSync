//! `homesyncd`: servicio residente. Mantiene sincronizadas todas las tareas y
//! ofrece la API local que usan la app y la CLI.

use anyhow::{Context, Result};
use clap::Parser;
use hs_core::task::DEFAULT_EXCLUSIONS;
use hs_core::{DeletePolicy, MassDeleteGuard, Mode, TaskConfig};
use hs_exec::{NewTask, OwnedOptions, Supervised};
use hs_ipc::{Handler, RpcError};
use hs_reconcile::Decision;
use hs_service::{Command, Handle, Notice, Service, ServiceConfig, StatusMap};
use hs_store::Store;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "homesyncd", version, about = "Servicio residente de HomeSync")]
struct Args {
    #[arg(long, env = "HOMESYNC_DB")]
    db: Option<PathBuf>,
    #[arg(long, env = "HOMESYNC_SOCKET")]
    socket: Option<PathBuf>,
    #[arg(long, default_value_t = 2000)]
    debounce_ms: u64,
    #[arg(long, default_value_t = 300)]
    rescan_secs: u64,
    #[arg(long, default_value_t = 60)]
    stall_secs: u64,
    /// Minutos sin acceso a una carpeta antes de avisar.
    #[arg(long, default_value_t = 1800)]
    unavailable_alert_secs: u64,
    /// Registro con rotación. Por defecto, ~/Library/Logs/HomeSync/homesyncd.log
    /// cuando se usa la base de datos de la aplicación; con --db, ninguno.
    #[arg(long)]
    log: Option<PathBuf>,
    /// Puente de estado de solo lectura para un panel de la red local, p. ej.
    /// 192.168.1.114:8082 (IPv4 privada; nunca 0.0.0.0). Apagado por defecto.
    /// Requiere --status-token-file.
    #[arg(long, env = "HOMESYNC_STATUS_LISTEN")]
    status_listen: Option<String>,
    /// Fichero (permisos 0600) con el token del puente de estado.
    #[arg(long, env = "HOMESYNC_STATUS_TOKEN_FILE")]
    status_token_file: Option<PathBuf>,
}

fn main() -> Result<()> {
    // Las señales de salida se atienden en un hilo propio (ver `wait_signals`):
    // se bloquean antes de crear ningún otro hilo para que todos las hereden bloqueadas.
    let signals = block_signals();
    let a = Args::parse();
    let custom_db = a.db.is_some();
    let db = a.db.or_else(hs_ipc::default_db).context("no se pudo determinar la base de datos; usa --db")?;
    let socket = a.socket.or_else(hs_ipc::default_socket).context("no se pudo determinar el socket; usa --socket")?;
    let log_path = a.log.or_else(|| if custom_db { None } else { logfile::default_path() });
    logfile::init(log_path);

    // Una sola instancia por base de datos: la segunda sale sin tocar nada.
    if let Some(dir) = db.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creando {}", dir.display()))?;
    }
    let lock_path = db.with_extension("lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("abriendo {}", lock_path.display()))?;
    if lock.try_lock().is_err() {
        log("ya hay otro servicio HomeSync en marcha con esta base de datos; este sale sin hacer nada");
        return Ok(());
    }

    Store::open(&db).with_context(|| format!("abriendo {}", db.display()))?;
    let stall = Duration::from_secs(a.stall_secs.max(5));

    let listener = hs_ipc::bind(&socket).with_context(|| format!("abriendo {}", socket.display()))?;
    let service = Service::new(ServiceConfig {
        db: db.clone(),
        debounce: Duration::from_millis(a.debounce_ms),
        rescan: Duration::from_secs(a.rescan_secs.max(1)),
        stall,
        only_task: None,
        ignore_pause: false,
        unavailable_alert: Duration::from_secs(a.unavailable_alert_secs.max(1)),
        events: true,
    });
    let handle = service.handle();
    if let Some(set) = signals {
        let h = handle.clone();
        std::thread::spawn(move || {
            wait_signals(set);
            log("señal de salida recibida; cerrando");
            h.send(Command::Shutdown);
        });
    }
    let handler = make_handler(db, service.status(), handle, stall, ExeInfo::current());
    hs_ipc::serve(listener, handler.clone());
    if let Some(listen) = &a.status_listen {
        let addr = hs_ipc::bridge::parse_listen(listen).map_err(anyhow::Error::msg).context("--status-listen")?;
        let file = a.status_token_file.as_ref().context("--status-listen necesita --status-token-file")?;
        let token = hs_ipc::bridge::read_token(file).map_err(anyhow::Error::msg).context("--status-token-file")?;
        let (bound, _) = hs_ipc::bridge::serve(addr, token, handler).with_context(|| format!("abriendo el puente en {addr}"))?;
        log(&format!("puente de estado (solo lectura) en {bound}"));
    }
    log(&format!("servicio en marcha (versión {}); API en {}", env!("CARGO_PKG_VERSION"), socket.display()));

    let r = service.run(&mut |n| match n {
        Notice::Report(t, rep) => {
            let c = &rep.counts;
            let total = c.copied + c.renamed + c.deleted + c.dirs_created + c.dirs_removed + c.conflicts;
            match &rep.outcome {
                hs_exec::Outcome::Unavailable(why) => log(&format!("«{}» en espera: {why}", t.name)),
                hs_exec::Outcome::Waiting { reason, .. } => log(&format!("«{}» {reason}", t.name)),
                hs_exec::Outcome::GuardTripped { deletes, total } => {
                    log(&format!("«{}» detenida: se eliminarían {deletes} de {total} archivos", t.name))
                }
                _ if total > 0 || !rep.errors.is_empty() => log(&format!(
                    "«{}»: {} copiados, {} renombrados, {} eliminados, {} conflictos, {} errores ({})",
                    t.name, c.copied, c.renamed, c.deleted, c.conflicts, rep.errors.len(), rep.timings
                )),
                _ => {}
            }
        }
        Notice::Stalled(t, d) => log(&format!("«{}»: un volumen no responde desde hace {} s; en espera", t.name, d.as_secs())),
        Notice::Resumed(t) => log(&format!("«{}»: el volumen vuelve a responder", t.name)),
        Notice::Watching(true, _) => log("vigilancia en tiempo real activa"),
        Notice::Watching(false, why) => log(&format!("sin vigilancia en tiempo real ({why}); solo comprobaciones periódicas")),
    });
    let _ = std::fs::remove_file(&socket);
    log("servicio detenido");
    drop(lock);
    r.map_err(Into::into)
}

fn log(msg: &str) {
    logfile::write(&format!("{} {msg}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S")));
}

/// Ejecutable en marcha: la app lo compara con el que lleva dentro para saber
/// si este servicio es de una versión anterior.
#[derive(Clone)]
struct ExeInfo {
    path: String,
    mtime_ms: Option<i64>,
}

impl ExeInfo {
    fn current() -> ExeInfo {
        let exe = std::env::current_exe().ok();
        let mtime_ms = exe
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok())
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64);
        ExeInfo { path: exe.map(|p| p.display().to_string()).unwrap_or_default(), mtime_ms }
    }
}

#[cfg(unix)]
fn block_signals() -> Option<libc::sigset_t> {
    // SAFETY: llamadas POSIX sobre un sigset_t propio, antes de crear hilos.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::sigaddset(&mut set, libc::SIGHUP);
        (libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut()) == 0).then_some(set)
    }
}

#[cfg(unix)]
fn wait_signals(set: libc::sigset_t) {
    let mut sig: libc::c_int = 0;
    // SAFETY: `set` lo creó `block_signals` y las señales están bloqueadas en todos los hilos.
    unsafe {
        libc::sigwait(&set, &mut sig);
    }
}

/// Registro con rotación: 5 archivos de 5 MB como máximo.
mod logfile {
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::Mutex;

    const MAX_BYTES: u64 = 5 * 1024 * 1024;
    const KEEP: u32 = 5;

    struct Log {
        path: PathBuf,
        file: File,
    }

    static LOG: Mutex<Option<Log>> = Mutex::new(None);

    pub fn default_path() -> Option<PathBuf> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        Some(if cfg!(target_os = "macos") {
            home.join("Library/Logs/HomeSync/homesyncd.log")
        } else {
            home.join(".local/state/homesync/homesyncd.log")
        })
    }

    fn open(path: &PathBuf) -> Option<File> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok()?;
        }
        OpenOptions::new().create(true).append(true).open(path).ok()
    }

    pub fn init(path: Option<PathBuf>) {
        let Some(path) = path else { return };
        if let Some(file) = open(&path) {
            *LOG.lock().expect("registro") = Some(Log { path, file });
        }
    }

    fn rotate(log: &mut Log) {
        let name = |i: u32| PathBuf::from(format!("{}.{i}", log.path.display()));
        let _ = std::fs::remove_file(name(KEEP - 1));
        for i in (1..KEEP - 1).rev() {
            let _ = std::fs::rename(name(i), name(i + 1));
        }
        let _ = std::fs::rename(&log.path, name(1));
        if let Some(f) = open(&log.path) {
            log.file = f;
        }
    }

    /// Escribe en la salida estándar y, si hay registro, en el archivo.
    pub fn write(line: &str) {
        println!("{line}");
        append(line);
    }

    fn append(line: &str) {
        let mut g = LOG.lock().expect("registro");
        if let Some(log) = g.as_mut() {
            if log.file.metadata().map(|m| m.len() >= MAX_BYTES).unwrap_or(false) {
                rotate(log);
            }
            let _ = writeln!(log.file, "{line}");
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn rota_y_conserva_cinco() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("d.log");
            init(Some(path.clone()));
            let big = "x".repeat(1024 * 1024);
            for _ in 0..40 {
                append(&big);
            }
            *LOG.lock().unwrap() = None;
            let mut files: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
            files.sort();
            assert_eq!(files.len(), 5, "{files:?}");
            for f in &files {
                assert!(std::fs::metadata(dir.path().join(f)).unwrap().len() <= MAX_BYTES + 2 * 1024 * 1024);
            }
        }
    }
}

fn str_param<'a>(p: &'a Value, k: &str) -> Result<&'a str, RpcError> {
    p.get(k).and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params(format!("falta «{k}»")))
}

fn find_task(store: &Store, key: &str) -> Result<TaskConfig, RpcError> {
    let tasks = store.tasks().map_err(|e| RpcError::failed(e.to_string()))?;
    tasks
        .into_iter()
        .find(|t| t.id == key || t.name == key)
        .ok_or_else(|| RpcError::invalid_params(format!("no existe la tarea «{key}»")))
}

/// Guarda de borrado masivo con los valores que lleguen (`guard_percent`, `guard_max`).
fn guard_from(p: &Value, base: MassDeleteGuard) -> MassDeleteGuard {
    MassDeleteGuard {
        max_percent: p.get("guard_percent").and_then(Value::as_u64).map(|v| v.clamp(1, 100) as u32).unwrap_or(base.max_percent),
        min_count: base.min_count,
        max_count: p.get("guard_max").and_then(Value::as_u64).map(|v| v.max(1)).unwrap_or(base.max_count),
    }
}

fn task_json(t: &TaskConfig) -> Value {
    json!({
        "id": t.id, "name": t.name, "mode": t.mode.as_str(),
        "root_a": t.root_a, "root_b": t.root_b, "label_a": t.label_a, "label_b": t.label_b,
        "delete_policy": t.delete_policy.as_str(), "retention_days": t.retention_days,
        "exclusions": t.exclusions, "quiet_secs": t.quiet_secs,
        "guard_percent": t.guard.max_percent, "guard_max": t.guard.max_count,
    })
}

fn make_handler(db: PathBuf, status: StatusMap, handle: Handle, stall: Duration, exe: ExeInfo) -> Handler {
    Arc::new(move |method, p| {
        let open = || Store::open(&db).map_err(|e| RpcError::failed(e.to_string()));
        match method {
            "system.status" => {
                let tasks: Vec<Value> = status
                    .lock()
                    .expect("estado")
                    .values()
                    .map(|s| serde_json::to_value(s).expect("serializable"))
                    .collect();
                Ok(json!({
                    "protocol": hs_ipc::PROTOCOL_VERSION, "version": env!("CARGO_PKG_VERSION"),
                    "exe": exe.path, "exe_mtime_ms": exe.mtime_ms, "pid": std::process::id(),
                    "tasks": tasks,
                }))
            }
            "system.config" => {
                let prot = open()?.protected_roots().map_err(|e| RpcError::failed(e.to_string()))?;
                Ok(json!({
                    "hostname": computer_name(),
                    "home": std::env::var_os("HOME").map(PathBuf::from),
                    "protected": prot,
                }))
            }
            "fs.volumes" => {
                let prot = open()?.protected_roots().map_err(|e| RpcError::failed(e.to_string()))?;
                let vols = volumes();
                let paths: Vec<PathBuf> = vols.iter().map(|(_, p)| p.clone()).collect();
                let space = spaces(&paths);
                Ok(Value::Array(
                    vols.iter()
                        .zip(space)
                        .map(|((name, path), sp)| {
                            // Los discos de /Volumes ya son rutas resueltas: no se tocan.
                            let mut v = entry_json(name, path, path, &prot);
                            if let Some((total, free)) = sp {
                                v["total"] = json!(total);
                                v["free"] = json!(free);
                            }
                            v
                        })
                        .collect(),
                ))
            }
            "fs.list" => {
                let path = PathBuf::from(
                    p.get("path").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("falta path"))?,
                );
                if !path.is_absolute() {
                    return Err(RpcError::invalid_params("la ruta debe ser absoluta"));
                }
                let hidden = p.get("hidden").and_then(Value::as_bool).unwrap_or(false);
                let prot = open()?.protected_roots().map_err(|e| RpcError::failed(e.to_string()))?;
                let mut dirs: Vec<(String, PathBuf)> = std::fs::read_dir(&path)
                    .map_err(|e| RpcError::failed(format!("{}: {e}", path.display())))?
                    .filter_map(Result::ok)
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
                    .filter(|(n, _)| hidden || !(n.starts_with('.') || n == "Icon\r"))
                    .collect();
                dirs.sort_by_key(|(n, _)| n.to_lowercase());
                let truncated = dirs.len() > 2000;
                dirs.truncate(2000);
                // Una sola resolución para la carpeta; sus subcarpetas se deducen.
                let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                Ok(json!({
                    "path": path,
                    "parent": path.parent(),
                    "protected": is_protected_at(&path, &canon, &prot),
                    "truncated": truncated,
                    "entries": dirs.iter().map(|(n, p)| entry_json(n, p, &canon.join(n), &prot)).collect::<Vec<_>>(),
                }))
            }
            "fs.mkdir" => {
                // Crea una sola carpeta nueva (para elegir un destino en otro equipo).
                let path = PathBuf::from(
                    p.get("path").and_then(Value::as_str).ok_or_else(|| RpcError::invalid_params("falta path"))?,
                );
                let parent = path.parent().filter(|_| path.is_absolute() && path.file_name().is_some());
                let Some(parent) = parent else {
                    return Err(RpcError::invalid_params("la ruta debe ser absoluta"));
                };
                let prot = open()?.protected_roots().map_err(|e| RpcError::failed(e.to_string()))?;
                let pc = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
                if prot.iter().any(|r| pc.starts_with(r) || parent.starts_with(r)) {
                    return Err(RpcError::failed(format!("{} está protegido: HomeSync nunca escribe en él", parent.display())));
                }
                std::fs::create_dir(&path).map_err(|e| RpcError::failed(format!("{}: {e}", path.display())))?;
                let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                Ok(entry_json(&path.file_name().unwrap_or_default().to_string_lossy(), &path, &canon, &prot))
            }
            "system.shutdown" => {
                handle.send(Command::Shutdown);
                Ok(json!({"ok": true}))
            }
            "events.since" => {
                let seq = p.get("seq").and_then(Value::as_i64).unwrap_or(0);
                let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(100).min(1000) as u32;
                let store = open()?;
                let last = store.last_event_seq().map_err(|e| RpcError::failed(e.to_string()))?;
                let list: Vec<Value> = store
                    .events_since(seq, limit)
                    .map_err(|e| RpcError::failed(e.to_string()))?
                    .into_iter()
                    .map(|e| {
                        json!({"seq": e.seq, "ts": e.ts, "task_id": e.task_id, "task_name": e.task_name,
                               "kind": e.kind, "message": e.message, "count": e.count})
                    })
                    .collect();
                Ok(json!({"last_seq": last, "events": list}))
            }
            "guard.confirm" | "guard.discard" => {
                let store = open()?;
                let t = find_task(&store, str_param(&p, "task")?)?;
                let pending = status.lock().expect("estado").get(&t.id).and_then(|s| s.guard_deletes);
                let Some(deletes) = pending else {
                    return Err(RpcError::invalid_params("esta tarea no tiene un borrado masivo retenido"));
                };
                let opts = if method == "guard.confirm" {
                    OwnedOptions { confirm_deletes: Some(deletes), ..Default::default() }
                } else {
                    OwnedOptions { restore_deletes: true, ..Default::default() }
                };
                handle.send(Command::RunWith(t.id, opts));
                Ok(json!({"ok": true, "deletes": deletes}))
            }
            "system.reload" => {
                handle.send(Command::Reload);
                Ok(json!({"ok": true}))
            }
            "task.list" => Ok(Value::Array(open()?.tasks().map_err(|e| RpcError::failed(e.to_string()))?.iter().map(task_json).collect())),
            "task.create" => {
                let mode = Mode::parse(p.get("mode").and_then(Value::as_str).unwrap_or("one-way"))
                    .ok_or_else(|| RpcError::invalid_params("modo no válido"))?;
                let policy = DeletePolicy::parse(p.get("delete_policy").and_then(Value::as_str).unwrap_or("versions"))
                    .ok_or_else(|| RpcError::invalid_params("política no válida"))?;
                let mut exclusions: Vec<String> = DEFAULT_EXCLUSIONS.iter().map(|s| s.to_string()).collect();
                if let Some(extra) = p.get("exclusions").and_then(Value::as_array) {
                    for e in extra.iter().filter_map(Value::as_str) {
                        if !exclusions.iter().any(|x| x == e) {
                            exclusions.push(e.to_string());
                        }
                    }
                }
                let t = hs_exec::create_task(
                    &open()?,
                    NewTask {
                        name: str_param(&p, "name")?.to_string(),
                        mode,
                        root_a: PathBuf::from(str_param(&p, "a")?),
                        root_b: PathBuf::from(str_param(&p, "b")?),
                        label_a: p.get("label_a").and_then(Value::as_str).unwrap_or("A").to_string(),
                        label_b: p.get("label_b").and_then(Value::as_str).unwrap_or("B").to_string(),
                        delete_policy: policy,
                        retention_days: p.get("retention_days").and_then(Value::as_u64).unwrap_or(30) as u32,
                        guard: guard_from(&p, MassDeleteGuard::default()),
                        exclusions,
                        verify_after_copy: true,
                        quiet_secs: p.get("quiet_secs").and_then(Value::as_u64).unwrap_or(0),
                    },
                )
                .map_err(|e| RpcError::failed(e.to_string()))?;
                // La tarea nueva no se activa sola: primero se revisa la simulación.
                open()?.set_paused(&t.id, true).map_err(|e| RpcError::failed(e.to_string()))?;
                handle.send(Command::Reload);
                Ok(task_json(&t))
            }
            "task.pause" | "task.resume" => {
                let store = open()?;
                let t = find_task(&store, str_param(&p, "task")?)?;
                store.set_paused(&t.id, method == "task.pause").map_err(|e| RpcError::failed(e.to_string()))?;
                handle.send(Command::Reload);
                if method == "task.resume" {
                    handle.send(Command::RunNow(t.id.clone()));
                }
                Ok(json!({"ok": true}))
            }
            "task.runNow" => {
                let t = find_task(&open()?, str_param(&p, "task")?)?;
                handle.send(Command::RunNow(t.id));
                Ok(json!({"ok": true}))
            }
            "task.plan" => {
                let store = open()?;
                let t = find_task(&store, str_param(&p, "task")?)?;
                match hs_exec::run_supervised(store, t.clone(), OwnedOptions { dry_run: true, ..Default::default() }, stall) {
                    Supervised::Done(f) => {
                        let (_s, r) = *f;
                        let rep = r.map_err(|e| RpcError::failed(e.to_string()))?;
                        let actions: Vec<Value> = rep
                            .planned
                            .iter()
                            .filter(|a| !matches!(a.decision, Decision::AdoptBoth | Decision::ForgetBase))
                            .map(|a| {
                                let (kind, to) = match a.decision {
                                    Decision::Copy { from } => ("copy", Some(from.other())),
                                    Decision::MakeDir { on } => ("mkdir", Some(on)),
                                    Decision::Delete { on } => ("delete", Some(on)),
                                    Decision::RemoveDir { on } => ("rmdir", Some(on)),
                                    Decision::MoveFrom { on, .. } => ("rename", Some(on)),
                                    Decision::Conflict => ("conflict", None),
                                    _ => ("other", None),
                                };
                                json!({
                                    "path": a.path.as_str(),
                                    "action": hs_exec::describe(&t, &a.decision),
                                    "kind": kind,
                                    "to": to.map(|s| s.as_str()),
                                    "size": a.size,
                                })
                            })
                            .collect();
                        let adopted = rep.planned.iter().filter(|a| matches!(a.decision, Decision::AdoptBoth)).count();
                        Ok(json!({
                            "outcome": format!("{:?}", rep.outcome),
                            "already_equal": adopted,
                            "actions": actions,
                            "blocked": rep.blocked.iter().map(|(p, w)| json!({"path": p.as_str(), "reason": w})).collect::<Vec<_>>(),
                        }))
                    }
                    Supervised::Stalled(_) => Err(RpcError::failed("un volumen no responde")),
                }
            }
            "history.list" => {
                let store = open()?;
                let t = find_task(&store, str_param(&p, "task")?)?;
                let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(50) as u32;
                let h = store.history(&t.id, limit).map_err(|e| RpcError::failed(e.to_string()))?;
                Ok(Value::Array(
                    h.into_iter()
                        .map(|h| json!({"ts": h.ts, "level": h.level, "kind": h.kind, "path": h.path, "message": h.message}))
                        .collect(),
                ))
            }
            "conflict.list" => {
                let store = open()?;
                let t = find_task(&store, str_param(&p, "task")?)?;
                let c = store.conflicts(&t.id).map_err(|e| RpcError::failed(e.to_string()))?;
                Ok(Value::Array(
                    c.into_iter()
                        .map(|c| {
                            json!({
                                "id": c.id, "task": t.name, "path": c.path, "conflict_path": c.conflict_path,
                                "winner": c.winner, "detected_at": c.detected_at,
                                "label_a": t.label_a, "label_b": t.label_b,
                                "path_a": t.root_a.join(&c.path), "copy_a": t.root_a.join(&c.conflict_path),
                            })
                        })
                        .collect(),
                ))
            }
            "version.list" => {
                let store = open()?;
                let t = find_task(&store, str_param(&p, "task")?)?;
                let v = store.versions(&t.id).map_err(|e| RpcError::failed(e.to_string()))?;
                Ok(Value::Array(
                    v.into_iter()
                        .map(|v| {
                            json!({
                                "id": v.id, "side": v.side.as_str(), "original": v.original, "reason": v.reason,
                                "stored": t.root(v.side).join(&v.stored), "created_at": v.created_at, "expires_at": v.expires_at,
                            })
                        })
                        .collect(),
                ))
            }
            "conflict.resolve" => {
                let mut store = open()?;
                let t = find_task(&store, str_param(&p, "task")?)?;
                let id = p.get("id").and_then(Value::as_i64).ok_or_else(|| RpcError::invalid_params("falta «id»"))?;
                let keep = hs_exec::Keep::parse(str_param(&p, "keep")?)
                    .ok_or_else(|| RpcError::invalid_params("«keep» debe ser original, copy o both"))?;
                hs_exec::resolve_conflict(&mut store, &t, id, keep).map_err(|e| RpcError::failed(e.to_string()))?;
                handle.send(Command::RunNow(t.id));
                Ok(json!({"ok": true}))
            }
            "version.restore" => {
                let mut store = open()?;
                let t = find_task(&store, str_param(&p, "task")?)?;
                let id = p.get("id").and_then(Value::as_i64).ok_or_else(|| RpcError::invalid_params("falta «id»"))?;
                let path = hs_exec::restore_version(&mut store, &t, id).map_err(|e| RpcError::failed(e.to_string()))?;
                handle.send(Command::RunNow(t.id));
                Ok(json!({"ok": true, "path": path.as_str()}))
            }
            "task.update" => {
                let store = open()?;
                let mut t = find_task(&store, str_param(&p, "task")?)?;
                if let Some(v) = p.get("name").and_then(Value::as_str) {
                    t.name = v.trim().to_string();
                }
                if let Some(v) = p.get("label_a").and_then(Value::as_str) {
                    t.label_a = v.to_string();
                }
                if let Some(v) = p.get("label_b").and_then(Value::as_str) {
                    t.label_b = v.to_string();
                }
                if let Some(v) = p.get("delete_policy").and_then(Value::as_str) {
                    t.delete_policy = DeletePolicy::parse(v).ok_or_else(|| RpcError::invalid_params("política no válida"))?;
                }
                if let Some(v) = p.get("retention_days").and_then(Value::as_u64) {
                    t.retention_days = v as u32;
                }
                if let Some(v) = p.get("exclusions").and_then(Value::as_array) {
                    t.exclusions = Vec::new();
                    for e in v.iter().filter_map(Value::as_str) {
                        if !t.exclusions.iter().any(|x| x == e) {
                            t.exclusions.push(e.to_string());
                        }
                    }
                }
                if let Some(v) = p.get("quiet_secs").and_then(Value::as_u64) {
                    t.quiet_secs = v;
                }
                t.guard = guard_from(&p, t.guard);
                t.validate().map_err(|e| RpcError::invalid_params(e.to_string()))?;
                store.update_task(&t).map_err(|e| RpcError::failed(e.to_string()))?;
                handle.send(Command::Reload);
                Ok(task_json(&t))
            }
            "task.remove" => {
                let mut store = open()?;
                let t = find_task(&store, str_param(&p, "task")?)?;
                hs_exec::remove_task(&mut store, &t).map_err(|e| RpcError::failed(e.to_string()))?;
                handle.send(Command::Reload);
                Ok(json!({"ok": true}))
            }
            m => Err(RpcError::method_not_found(m)),
        }
    })
}

/// Nombre del equipo tal como lo muestra macOS (o el de red, si no).
fn computer_name() -> String {
    #[cfg(target_os = "macos")]
    if let Ok(o) = std::process::Command::new("/usr/sbin/scutil").args(["--get", "ComputerName"]).output()
        && o.status.success()
    {
        let n = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if !n.is_empty() {
            return n;
        }
    }
    let mut buf = [0u8; 256];
    // SAFETY: el búfer es válido y se pasa su tamaño.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0;
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    if ok { String::from_utf8_lossy(&buf[..end]).into_owned() } else { "este equipo".into() }
}

/// Discos montados: el del sistema y los de /Volumes (sin repetir el del sistema).
fn volumes() -> Vec<(String, PathBuf)> {
    let mut out = vec![("Disco del sistema".to_string(), PathBuf::from("/"))];
    if let Ok(rd) = std::fs::read_dir("/Volumes") {
        // El disco del sistema aparece en /Volumes como enlace a «/». Se mira el
        // tipo de la entrada del directorio, sin entrar en los discos (uno de
        // red dormido haría esperar).
        let mut v: Vec<(String, PathBuf)> = rd
            .filter_map(Result::ok)
            .filter(|e| {
                !(e.file_type().is_ok_and(|t| t.is_symlink())
                    && std::fs::read_link(e.path()).is_ok_and(|t| t == std::path::Path::new("/")))
            })
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
            .filter(|(n, _)| !n.starts_with('.'))
            .collect();
        v.sort_by_key(|(n, _)| n.to_lowercase());
        out.extend(v);
    }
    out
}

/// ¿Está `path` dentro de una ruta protegida (o la contiene)? Sin tocar el
/// disco: `canon` es la ruta ya resuelta (las protegidas se guardan resueltas).
fn is_protected_at(path: &std::path::Path, canon: &std::path::Path, prot: &[PathBuf]) -> bool {
    let root = std::path::Path::new("/");
    prot.iter().any(|q| {
        [path, canon].iter().any(|p| p.starts_with(q) || (q.starts_with(p) && *p != root))
    })
}

fn entry_json(name: &str, path: &std::path::Path, canon: &std::path::Path, prot: &[PathBuf]) -> Value {
    json!({ "name": name, "path": path, "protected": is_protected_at(path, canon, prot) })
}

/// Espacio de cada disco, sin esperar más de 2 s por ninguno (un volumen de
/// red dormido puede tardar mucho en responder).
fn spaces(paths: &[PathBuf]) -> Vec<Option<(u64, u64)>> {
    let (tx, rx) = std::sync::mpsc::channel();
    for (i, p) in paths.iter().enumerate() {
        let (tx, p) = (tx.clone(), p.clone());
        std::thread::spawn(move || {
            let _ = tx.send((i, hs_fs::space(&p)));
        });
    }
    drop(tx);
    let mut out = vec![None; paths.len()];
    let end = std::time::Instant::now() + Duration::from_secs(2);
    while let Some(left) = end.checked_duration_since(std::time::Instant::now()) {
        match rx.recv_timeout(left) {
            Ok((i, s)) => out[i] = s,
            Err(_) => break,
        }
    }
    out
}
