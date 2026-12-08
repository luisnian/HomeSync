//! Utilidades compartidas por las pruebas de integración.
#![allow(dead_code)]

use hs_core::task::DEFAULT_EXCLUSIONS;
use hs_core::{DeletePolicy, MassDeleteGuard, Mode, TaskConfig};
use hs_exec::{create_task, CycleOptions, CycleReport, NewTask};
use hs_store::Store;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

pub struct Env {
    pub dir: tempfile::TempDir,
    pub a: PathBuf,
    pub b: PathBuf,
    pub store: Store,
    pub task: TaskConfig,
}

impl Env {
    pub fn new(mode: Mode, policy: DeletePolicy) -> Env {
        Self::with(mode, policy, |_| {})
    }

    /// Crea el entorno; `seed` puede poblar las carpetas antes de crear la tarea.
    pub fn with(mode: Mode, policy: DeletePolicy, seed: impl FnOnce(&Path)) -> Env {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("MacBook");
        let b = dir.path().join("NAS");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        seed(dir.path());
        let store = Store::open(&dir.path().join("hs.db")).unwrap();
        let task = create_task(
            &store,
            NewTask {
                name: "prueba".into(),
                mode,
                root_a: a.clone(),
                root_b: b.clone(),
                label_a: "MacBook".into(),
                label_b: "NAS".into(),
                delete_policy: policy,
                retention_days: 30,
                guard: MassDeleteGuard::default(),
                exclusions: DEFAULT_EXCLUSIONS.iter().map(|s| s.to_string()).collect(),
                verify_after_copy: true,
                quiet_secs: 0,
            },
        )
        .unwrap();
        let a = task.root_a.clone();
        let b = task.root_b.clone();
        Env { dir, a, b, store, task }
    }

    pub fn sync(&mut self) -> CycleReport {
        hs_exec::run_cycle(&mut self.store, &self.task, &CycleOptions::default()).unwrap()
    }

    pub fn sync_with(&mut self, opts: &CycleOptions) -> Result<CycleReport, hs_exec::ExecError> {
        hs_exec::run_cycle(&mut self.store, &self.task, opts)
    }

    pub fn plan(&mut self) -> CycleReport {
        hs_exec::run_cycle(&mut self.store, &self.task, &CycleOptions { dry_run: true, ..Default::default() }).unwrap()
    }
}

static CLOCK: AtomicI64 = AtomicI64::new(1_600_000_000);

/// Escribe un archivo con una fecha siempre creciente (los relojes de
/// algunos sistemas de archivos tienen poca resolución en las pruebas).
pub fn write(root: &Path, rel: &str, content: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, content).unwrap();
    // Saltos de 3 s: más que el margen con el que una copia en un sentido da
    // por iguales, sin historial, dos archivos del mismo tamaño y fecha.
    let t = CLOCK.fetch_add(3, Ordering::SeqCst);
    let f = fs::OpenOptions::new().write(true).open(&p).unwrap();
    f.set_modified(UNIX_EPOCH + Duration::from_secs(t as u64)).unwrap();
}

pub fn read(root: &Path, rel: &str) -> Option<Vec<u8>> {
    fs::read(root.join(rel)).ok()
}

/// Árbol visible (sin `.homesync`): ruta → contenido (None = carpeta).
pub fn tree(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    fn walk(root: &Path, rel: &Path, out: &mut BTreeMap<String, Option<Vec<u8>>>) {
        for e in fs::read_dir(root.join(rel)).unwrap() {
            let e = e.unwrap();
            let name = e.file_name();
            if name == ".homesync" {
                continue;
            }
            let r = rel.join(&name);
            let key = r.to_str().unwrap().to_string();
            let ft = e.file_type().unwrap();
            if ft.is_dir() {
                out.insert(key, None);
                walk(root, &r, out);
            } else if ft.is_file() {
                out.insert(key, Some(fs::read(root.join(&r)).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, Path::new(""), &mut out);
    out
}

/// Todos los contenidos de archivo en la raíz, incluidas las versiones.
pub fn all_contents(root: &Path) -> BTreeSet<Vec<u8>> {
    fn walk(p: &Path, out: &mut BTreeSet<Vec<u8>>) {
        let Ok(rd) = fs::read_dir(p) else { return };
        for e in rd.flatten() {
            let ft = e.file_type().unwrap();
            let name = e.file_name();
            if ft.is_dir() {
                if name == "tmp" && p.ends_with(".homesync") {
                    continue;
                }
                walk(&e.path(), out);
            } else if ft.is_file() {
                if p.ends_with(".homesync") {
                    continue; // marcador y cerrojo
                }
                out.insert(fs::read(e.path()).unwrap());
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(root, &mut out);
    out
}

/// Contenidos de usuario (sin `.homesync`).
pub fn visible_contents(root: &Path) -> BTreeSet<Vec<u8>> {
    tree(root).into_values().flatten().collect()
}
