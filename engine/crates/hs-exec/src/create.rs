//! Alta de tareas con todas las comprobaciones previas.

use hs_core::{DeletePolicy, MassDeleteGuard, Mode, Side, TaskConfig, TaskError};
use hs_store::{Store, StoreError};
use hs_volumes::VolumeError;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct NewTask {
    pub name: String,
    pub mode: Mode,
    pub root_a: PathBuf,
    pub root_b: PathBuf,
    pub label_a: String,
    pub label_b: String,
    pub delete_policy: DeletePolicy,
    pub retention_days: u32,
    pub guard: MassDeleteGuard,
    pub exclusions: Vec<String>,
    pub verify_after_copy: bool,
    pub quiet_secs: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error("no se puede usar {0}: {1}")]
    Root(PathBuf, io::Error),
    #[error("{0} no es una carpeta")]
    NotDir(PathBuf),
    #[error(transparent)]
    Task(#[from] TaskError),
    #[error("ya existe una tarea llamada «{0}»")]
    Exists(String),
    #[error("se solapa con la tarea «{0}»: dos tareas no pueden escribir en la misma carpeta")]
    Overlap(String),
    #[error("formaría un ciclo con la tarea «{0}»")]
    Cycle(String),
    #[error(transparent)]
    Volume(#[from] VolumeError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

fn canonical_dir(p: &Path) -> Result<PathBuf, CreateError> {
    let c = fs::canonicalize(p).map_err(|e| CreateError::Root(p.to_path_buf(), e))?;
    if !c.is_dir() {
        return Err(CreateError::NotDir(c));
    }
    Ok(c)
}

fn overlap(p: &Path, q: &Path) -> bool {
    p.starts_with(q) || q.starts_with(p)
}

fn edges(t: &TaskConfig) -> Vec<(PathBuf, PathBuf)> {
    match t.mode {
        Mode::OneWay => vec![(t.root_a.clone(), t.root_b.clone())],
        Mode::TwoWay => vec![(t.root_a.clone(), t.root_b.clone()), (t.root_b.clone(), t.root_a.clone())],
    }
}

/// Dos tareas no pueden escribir en carpetas que se solapan.
fn check_overlaps(new: &TaskConfig, existing: &[TaskConfig]) -> Result<(), CreateError> {
    for t in existing {
        for sn in [Side::A, Side::B] {
            for so in [Side::A, Side::B] {
                if overlap(new.root(sn), t.root(so)) && new.writable(sn) && t.writable(so) {
                    return Err(CreateError::Overlap(t.name.clone()));
                }
            }
        }
    }
    Ok(())
}

/// Las cadenas (MacBook → NAS → BACKUP) se permiten; los ciclos no.
fn check_cycles(new: &TaskConfig, existing: &[TaskConfig]) -> Result<(), CreateError> {
    let others: Vec<(PathBuf, PathBuf, &str)> = existing
        .iter()
        .flat_map(|t| edges(t).into_iter().map(move |(s, d)| (s, d, t.name.as_str())))
        .collect();
    for (src, dst) in edges(new) {
        // ¿Puede lo que llega a `dst` volver a `src` a través de otras tareas?
        let mut reached: Vec<PathBuf> = vec![dst.clone()];
        let mut via: Option<&str> = None;
        let mut changed = true;
        while changed {
            changed = false;
            for (s, d, name) in &others {
                if reached.iter().any(|r| overlap(r, s)) && !reached.contains(d) {
                    reached.push(d.clone());
                    via.get_or_insert(name);
                    changed = true;
                }
            }
        }
        if reached.iter().skip(1).any(|r| overlap(r, &src)) {
            return Err(CreateError::Cycle(via.unwrap_or("?").to_string()));
        }
    }
    Ok(())
}

/// Da de alta una tarea: valida, comprueba solapes y ciclos, escribe los
/// marcadores en los lados en los que se escribirá y la guarda.
pub fn create_task(store: &Store, n: NewTask) -> Result<TaskConfig, CreateError> {
    let cfg = TaskConfig {
        id: uuid::Uuid::new_v4().to_string(),
        name: n.name.trim().to_string(),
        mode: n.mode,
        root_a: canonical_dir(&n.root_a)?,
        root_b: canonical_dir(&n.root_b)?,
        label_a: n.label_a,
        label_b: n.label_b,
        delete_policy: n.delete_policy,
        retention_days: n.retention_days,
        guard: n.guard,
        exclusions: n.exclusions,
        verify_after_copy: n.verify_after_copy,
        quiet_secs: n.quiet_secs,
    };
    cfg.validate()?;
    cfg.check_protected(&store.protected_roots()?)?;
    if store.task_by_name(&cfg.name)?.is_some() {
        return Err(CreateError::Exists(cfg.name));
    }
    let existing = store.tasks()?;
    check_overlaps(&cfg, &existing)?;
    check_cycles(&cfg, &existing)?;

    let mut written = Vec::new();
    let result = (|| {
        for side in [Side::A, Side::B] {
            if cfg.writable(side) {
                let had = hs_volumes::read_marker(cfg.root(side))?.is_some();
                hs_volumes::write_marker(cfg.root(side), &cfg.id, side)?;
                if !had {
                    written.push(side);
                }
            }
        }
        store.insert_task(&cfg)?;
        Ok(())
    })();
    if let Err(e) = result {
        for side in written {
            let _ = fs::remove_file(hs_volumes::marker_path(cfg.root(side)));
        }
        return Err(e);
    }
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nt(name: &str, mode: Mode, a: &Path, b: &Path) -> NewTask {
        NewTask {
            name: name.into(),
            mode,
            root_a: a.into(),
            root_b: b.into(),
            label_a: "A".into(),
            label_b: "B".into(),
            delete_policy: DeletePolicy::MoveToVersions,
            retention_days: 30,
            guard: MassDeleteGuard::default(),
            exclusions: vec![],
            verify_after_copy: true,
            quiet_secs: 0,
        }
    }

    #[test]
    fn cadenas_si_ciclos_no() {
        let d = tempfile::tempdir().unwrap();
        let [mb, nas, bk, otra] = ["macbook", "nas", "backup", "otra"].map(|n| {
            let p = d.path().join(n);
            fs::create_dir(&p).unwrap();
            p
        });
        let s = Store::open_in_memory().unwrap();
        create_task(&s, nt("t1", Mode::OneWay, &mb, &nas)).unwrap();
        // Cadena NAS → BACKUP: permitida.
        create_task(&s, nt("t2", Mode::OneWay, &nas, &bk)).unwrap();
        // BACKUP → MacBook cerraría el ciclo.
        assert!(matches!(create_task(&s, nt("t3", Mode::OneWay, &bk, &mb)), Err(CreateError::Cycle(_))));
        // Otra tarea que escribe en el NAS: solape.
        assert!(matches!(create_task(&s, nt("t4", Mode::OneWay, &otra, &nas)), Err(CreateError::Overlap(_))));
        // Subcarpeta de un destino: también solape.
        let sub = nas.join("sub");
        fs::create_dir(&sub).unwrap();
        assert!(matches!(create_task(&s, nt("t5", Mode::TwoWay, &otra, &sub)), Err(CreateError::Overlap(_))));
        // Nombre repetido.
        assert!(create_task(&s, nt("t1", Mode::OneWay, &otra, &d.path().join("x"))).is_err());
        // El origen de una tarea unidireccional no recibe marcador.
        assert!(hs_volumes::read_marker(&mb).unwrap().is_none());
        assert!(hs_volumes::read_marker(&nas).unwrap().is_some());
    }

    #[test]
    fn rechaza_raices_anidadas() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        fs::create_dir_all(a.join("b")).unwrap();
        let s = Store::open_in_memory().unwrap();
        assert!(matches!(create_task(&s, nt("x", Mode::OneWay, &a, &a.join("b"))), Err(CreateError::Task(_))));
        assert!(hs_volumes::read_marker(&a.join("b")).unwrap().is_none(), "no deja marcadores huérfanos");
    }
}
