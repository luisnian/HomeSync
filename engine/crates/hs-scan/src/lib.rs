//! Escaneo de un árbol de archivos.
//!
//! Devuelve, para cada ruta lógica (`RelPath` en NFC), su nombre real en
//! disco y sus metadatos. Lo que no se puede leer se marca como ilegible para
//! que el motor no lo confunda con un borrado.

use hs_core::{Kind, Meta, Progress, RelPath, RESERVED_DIR};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use unicode_normalization::UnicodeNormalization;

/// Patrones de exclusión sobre nombres de archivo. Admiten `*` y `?`.
#[derive(Clone, Debug, Default)]
pub struct Exclusions {
    patterns: Vec<Vec<char>>,
}

impl Exclusions {
    pub fn new<S: AsRef<str>>(patterns: &[S]) -> Self {
        Exclusions { patterns: patterns.iter().map(|p| p.as_ref().nfc().collect::<String>().chars().collect()).collect() }
    }

    pub fn matches(&self, name: &str) -> bool {
        let name: Vec<char> = name.chars().collect();
        self.patterns.iter().any(|p| glob(p, &name))
    }
}

fn glob(p: &[char], s: &[char]) -> bool {
    // Algoritmo clásico con retroceso al último `*`.
    let (mut pi, mut si) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Una entrada encontrada en disco.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Ruta real relativa a la raíz, tal como está escrita en disco.
    pub disk: PathBuf,
    pub meta: Meta,
    /// Identificador de archivo (inodo) del sistema, si existe.
    pub file_id: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub entries: BTreeMap<RelPath, Entry>,
    /// Rutas cuyo contenido no se pudo leer: su estado es desconocido.
    pub unreadable: Vec<RelPath>,
    /// Rutas cuyo nombre choca con otro (mayúsculas o normalización).
    pub collisions: Vec<RelPath>,
    /// Elementos ignorados (enlaces simbólicos, nombres no UTF-8, especiales).
    pub skipped: Vec<(PathBuf, &'static str)>,
    /// Archivos abiertos en una aplicación (bloqueo o diario al lado).
    pub in_use: Vec<RelPath>,
    /// Archivos de iCloud sin descargar.
    pub cloud_only: Vec<RelPath>,
}

/// Sufijos de archivos que indican que el archivo vecino está abierto.
const IN_USE_SUFFIXES: &[&str] = &[".lock", "-lock", "-wal", "-journal"];

/// Bandera de macOS de los archivos «sin datos» (en la nube, no descargados).
pub const SF_DATALESS: u32 = 0x4000_0000;

#[cfg(target_os = "macos")]
fn is_dataless(md: &Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    md.st_flags() & SF_DATALESS != 0
}

#[cfg(not(target_os = "macos"))]
fn is_dataless(_md: &Metadata) -> bool {
    false
}

/// Fecha de modificación en nanosegundos desde la época Unix.
pub fn mtime_ns(md: &Metadata) -> io::Result<i64> {
    let t = md.modified()?;
    Ok(match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_nanos()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_nanos()).unwrap_or(i64::MAX),
    })
}

#[cfg(unix)]
fn file_id(md: &Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    md.ino()
}

#[cfg(not(unix))]
fn file_id(_md: &Metadata) -> u64 {
    0
}

/// Escanea `root`. Falla solo si la propia raíz no se puede leer.
pub fn scan(root: &Path, excl: &Exclusions) -> io::Result<Scan> {
    scan_with(root, excl, None)
}

/// Hilos que leen carpetas a la vez. En un recurso SMB cada lectura de
/// metadatos es un viaje de red: varias en vuelo a la vez ocultan la latencia.
const SCAN_WORKERS: usize = 8;
/// A partir de cuántos elementos se leen en paralelo los metadatos de una misma carpeta.
const PARALLEL_STAT_MIN: usize = 64;

/// Lo encontrado en una carpeta.
#[derive(Default)]
struct DirResult {
    entries: Vec<(RelPath, Entry)>,
    subdirs: Vec<(PathBuf, RelPath)>,
    unreadable: Vec<RelPath>,
    collisions: Vec<RelPath>,
    skipped: Vec<(PathBuf, &'static str)>,
    in_use: Vec<RelPath>,
    cloud_only: Vec<RelPath>,
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelado")
}

/// Como `scan`, anotando progreso por entrada. Si se cancela devuelve `Interrupted`.
///
/// Recorre las carpetas con varios hilos; el resultado no depende del orden
/// en que se lean (las listas salen ordenadas).
pub fn scan_with(root: &Path, excl: &Exclusions, progress: Option<&Progress>) -> io::Result<Scan> {
    use std::sync::{Condvar, Mutex};

    struct Shared {
        queue: Vec<(PathBuf, Option<RelPath>)>,
        active: usize,
        out: Scan,
        error: Option<io::Error>,
    }
    let shared = Mutex::new(Shared {
        queue: vec![(PathBuf::new(), None)],
        active: 0,
        out: Scan::default(),
        error: None,
    });
    let wake = Condvar::new();

    std::thread::scope(|s| {
        for _ in 0..SCAN_WORKERS {
            s.spawn(|| loop {
                let job = {
                    let mut g = shared.lock().expect("escaneo");
                    loop {
                        if g.error.is_some() {
                            break None;
                        }
                        if let Some(j) = g.queue.pop() {
                            g.active += 1;
                            break Some(j);
                        }
                        if g.active == 0 {
                            break None;
                        }
                        g = wake.wait(g).expect("escaneo");
                    }
                };
                let Some((disk_dir, key_dir)) = job else {
                    wake.notify_all();
                    return;
                };
                let r = scan_dir(root, &disk_dir, key_dir.as_ref(), excl, progress);
                let mut g = shared.lock().expect("escaneo");
                g.active -= 1;
                match r {
                    Ok(d) => {
                        g.queue.extend(d.subdirs.into_iter().map(|(p, k)| (p, Some(k))));
                        let out = &mut g.out;
                        out.entries.extend(d.entries);
                        out.unreadable.extend(d.unreadable);
                        out.collisions.extend(d.collisions);
                        out.skipped.extend(d.skipped);
                        out.in_use.extend(d.in_use);
                        out.cloud_only.extend(d.cloud_only);
                    }
                    Err(e) => {
                        if g.error.is_none() {
                            g.error = Some(e);
                        }
                        g.queue.clear();
                    }
                }
                drop(g);
                wake.notify_all();
            });
        }
    });

    let g = shared.into_inner().expect("escaneo");
    if let Some(e) = g.error {
        return Err(e);
    }
    let mut out = g.out;
    out.unreadable.sort();
    out.collisions.sort();
    out.collisions.dedup();
    out.skipped.sort();
    out.in_use.sort();
    out.cloud_only.sort();
    Ok(out)
}

/// Lee una carpeta. Solo devuelve error si es la raíz (no se puede leer) o si se cancela.
fn scan_dir(
    root: &Path,
    disk_dir: &Path,
    key_dir: Option<&RelPath>,
    excl: &Exclusions,
    progress: Option<&Progress>,
) -> io::Result<DirResult> {
    let mut out = DirResult::default();
    let read = match fs::read_dir(root.join(disk_dir)) {
        Ok(r) => r,
        Err(e) => match key_dir {
            None => return Err(e),
            Some(k) => {
                out.unreadable.push(k.clone());
                return Ok(out);
            }
        },
    };

    // Hijos agrupados por clave de colisión.
    let mut children: Vec<(String, std::ffi::OsString)> = Vec::new();
    // Todos los nombres, también los excluidos, para detectar bloqueos.
    let mut all_names: BTreeSet<String> = BTreeSet::new();
    let mut dir_failed = false;
    for item in read {
        if !hs_core::progress::tick(progress) {
            return Err(cancelled());
        }
        let item = match item {
            Ok(i) => i,
            Err(_) => {
                dir_failed = true;
                break;
            }
        };
        let os_name = item.file_name();
        let Some(name) = os_name.to_str() else {
            out.skipped.push((disk_dir.join(&os_name), "nombre no UTF-8"));
            continue;
        };
        if name == RESERVED_DIR {
            continue;
        }
        let nfc: String = name.nfc().collect();
        all_names.insert(nfc.clone());
        if excl.matches(&nfc) {
            continue;
        }
        children.push((nfc, os_name));
    }
    if dir_failed {
        return match key_dir {
            None => Err(io::Error::other("no se pudo listar la raíz por completo")),
            Some(k) => {
                out.unreadable.push(k.clone());
                Ok(out)
            }
        };
    }

    let mut counts: HashMap<String, usize> = HashMap::new();
    for (nfc, _) in &children {
        *counts.entry(nfc.to_lowercase()).or_default() += 1;
    }

    // Claves válidas y sin colisión: las que hay que mirar en disco.
    let mut todo: Vec<(String, RelPath, PathBuf)> = Vec::with_capacity(children.len());
    for (nfc, os_name) in children {
        let key = match key_dir {
            None => RelPath::from_name(&nfc),
            Some(k) => k.join(&nfc),
        };
        let Ok(key) = key else {
            out.skipped.push((disk_dir.join(&os_name), "nombre no válido"));
            continue;
        };
        if counts[&nfc.to_lowercase()] > 1 {
            // Dos nombres que en un disco sin distinción de mayúsculas serían el mismo.
            out.collisions.push(key);
            continue;
        }
        todo.push((nfc, key, disk_dir.join(&os_name)));
    }

    // Metadatos: un viaje de red por archivo en SMB. En carpetas grandes se
    // piden varios a la vez. Se anota progreso para que no parezca un bloqueo.
    let stat = |item: &(String, RelPath, PathBuf)| -> Option<io::Result<Metadata>> {
        if !hs_core::progress::tick(progress) {
            return None;
        }
        Some(fs::symlink_metadata(root.join(&item.2)))
    };
    let metas: Vec<Option<io::Result<Metadata>>> = if todo.len() >= PARALLEL_STAT_MIN {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<Option<io::Result<Metadata>>>>> =
            todo.iter().map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..SCAN_WORKERS.min(todo.len()) {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= todo.len() {
                        break;
                    }
                    *slots[i].lock().expect("metadatos") = Some(stat(&todo[i]));
                });
            }
        });
        slots.into_iter().map(|m| m.into_inner().expect("metadatos").flatten()).collect()
    } else {
        todo.iter().map(stat).collect()
    };

    for ((nfc, key, disk), md) in todo.into_iter().zip(metas) {
        let md = match md {
            None => return Err(cancelled()),
            Some(Ok(m)) => m,
            Some(Err(_)) => {
                out.unreadable.push(key);
                continue;
            }
        };
        let ft = md.file_type();
        if ft.is_symlink() {
            out.skipped.push((disk, "enlace simbólico"));
            continue;
        }
        if ft.is_file() {
            if is_dataless(&md) {
                out.cloud_only.push(key.clone());
            }
            if IN_USE_SUFFIXES.iter().any(|s| all_names.contains(&format!("{nfc}{s}"))) {
                out.in_use.push(key.clone());
            }
        }
        let meta = if ft.is_dir() {
            Meta::dir()
        } else if ft.is_file() {
            match mtime_ns(&md) {
                Ok(t) => Meta { kind: Kind::File, size: md.len(), mtime_ns: t, hash: None },
                Err(_) => {
                    out.unreadable.push(key);
                    continue;
                }
            }
        } else {
            out.skipped.push((disk, "archivo especial"));
            continue;
        };
        if meta.kind == Kind::Dir {
            out.subdirs.push((disk.clone(), key.clone()));
        }
        out.entries.push((key, Entry { disk, meta, file_id: file_id(&md) }));
    }
    Ok(out)
}

/// Rutas que chocan entre los dos lados: claves distintas que serían el
/// mismo nombre en un disco sin distinción de mayúsculas.
pub fn cross_collisions<'a>(keys: impl IntoIterator<Item = &'a RelPath>) -> Vec<RelPath> {
    let mut groups: BTreeMap<String, BTreeSet<&RelPath>> = BTreeMap::new();
    for k in keys {
        groups.entry(k.collision_key()).or_default().insert(k);
    }
    groups.into_values().filter(|g| g.len() > 1).flatten().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn patrones() {
        let e = Exclusions::new(&["*.tmp", "._*", "~$*", ".DS_Store", "a?c"]);
        assert!(e.matches("x.tmp"));
        assert!(e.matches("._foto.jpg"));
        assert!(e.matches("~$informe.docx"));
        assert!(e.matches(".DS_Store"));
        assert!(e.matches("abc"));
        assert!(!e.matches("abbc"));
        assert!(!e.matches("x.tmpl"));
        assert!(!e.matches("foto.jpg"));
    }

    #[test]
    fn escanea_y_excluye() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        fs::create_dir_all(r.join("sub/deep")).unwrap();
        fs::write(r.join("a.txt"), b"hola").unwrap();
        fs::write(r.join("sub/deep/b.txt"), b"mundo!").unwrap();
        fs::write(r.join("sub/.DS_Store"), b"x").unwrap();
        fs::create_dir_all(r.join(".homesync/tmp")).unwrap();
        fs::write(r.join(".homesync/tmp/z"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", r.join("enlace")).unwrap();

        let s = scan(r, &Exclusions::new(&[".DS_Store"])).unwrap();
        let keys: Vec<_> = s.entries.keys().map(|k| k.as_str().to_string()).collect();
        assert_eq!(keys, ["a.txt", "sub", "sub/deep", "sub/deep/b.txt"]);
        assert_eq!(s.entries[&RelPath::new("sub/deep/b.txt").unwrap()].meta.size, 6);
        #[cfg(unix)]
        assert!(s.skipped.iter().any(|(_, why)| *why == "enlace simbólico"));
    }

    #[test]
    fn normaliza_nombres_y_detecta_colisiones() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        // En Linux ambos nombres pueden coexistir; en macOS el segundo choca.
        fs::write(r.join("Foto.jpg"), b"1").unwrap();
        let second = fs::write(r.join("foto.jpg"), b"2");
        fs::write(r.join("cafe\u{301}.txt"), b"x").unwrap();
        let s = scan(r, &Exclusions::default()).unwrap();
        let cafe = RelPath::new("café.txt").unwrap();
        assert_eq!(s.entries[&cafe].disk, PathBuf::from("cafe\u{301}.txt"));
        if second.is_ok() && fs::read(r.join("Foto.jpg")).unwrap() == b"1" {
            assert_eq!(s.collisions.len(), 2);
            assert!(!s.entries.contains_key(&RelPath::new("Foto.jpg").unwrap()));
        }
    }

    #[test]
    fn detecta_archivos_abiertos() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        fs::write(r.join("Catalogo.lrcat"), b"db").unwrap();
        fs::write(r.join("Catalogo.lrcat.lock"), b"").unwrap();
        fs::write(r.join("Catalogo.lrcat-wal"), b"").unwrap();
        fs::write(r.join("cerrado.lrcat"), b"db").unwrap();
        let excl = Exclusions::new(hs_core::task::DEFAULT_EXCLUSIONS);
        let s = scan(r, &excl).unwrap();
        assert_eq!(s.in_use, vec![RelPath::new("Catalogo.lrcat").unwrap()]);
        assert!(!s.entries.contains_key(&RelPath::new("Catalogo.lrcat.lock").unwrap()), "el bloqueo no se sincroniza");
        assert!(s.entries.contains_key(&RelPath::new("cerrado.lrcat").unwrap()));
    }

    #[test]
    fn muchas_carpetas_y_archivos_en_paralelo() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let mut expected = Vec::new();
        for i in 0..30 {
            let dir = format!("c{i:02}");
            fs::create_dir_all(r.join(&dir).join("sub")).unwrap();
            expected.push(dir.clone());
            expected.push(format!("{dir}/sub"));
            // Más de PARALLEL_STAT_MIN en algunas carpetas, menos en otras.
            let n = if i % 3 == 0 { 100 } else { 5 };
            for j in 0..n {
                fs::write(r.join(&dir).join(format!("f{j:03}.txt")), format!("{i}-{j}")).unwrap();
                expected.push(format!("{dir}/f{j:03}.txt"));
            }
            fs::write(r.join(&dir).join("sub/x.txt"), b"x").unwrap();
            expected.push(format!("{dir}/sub/x.txt"));
            fs::write(r.join(&dir).join("Abc.txt"), b"1").unwrap();
            let clash = fs::write(r.join(&dir).join("abc.txt"), b"2").is_ok() && fs::read(r.join(&dir).join("Abc.txt")).unwrap() == b"1";
            if !clash {
                expected.push(format!("{dir}/Abc.txt"));
            }
        }
        expected.sort();
        for _ in 0..5 {
            let s = scan(r, &Exclusions::default()).unwrap();
            let keys: Vec<String> = s.entries.keys().map(|k| k.as_str().to_string()).collect();
            assert_eq!(keys, expected);
            assert_eq!(s.entries[&RelPath::new("c03/f099.txt").unwrap()].meta.size, "3-99".len() as u64);
            let mut sorted = s.collisions.clone();
            sorted.sort();
            assert_eq!(s.collisions, sorted, "listas ordenadas: el resultado no depende de los hilos");
        }
    }

    #[test]
    fn cancelar_detiene_el_escaneo() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..200 {
            fs::write(d.path().join(format!("f{i}")), b"x").unwrap();
        }
        let p = Progress::default();
        p.cancel();
        let e = scan_with(d.path(), &Exclusions::default(), Some(&p)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
    }

    #[test]
    fn colisiones_entre_lados() {
        let a = RelPath::new("dir/Foto.jpg").unwrap();
        let b = RelPath::new("dir/foto.jpg").unwrap();
        let c = RelPath::new("otra.jpg").unwrap();
        let v = cross_collisions([&a, &b, &c]);
        assert_eq!(v.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn carpeta_ilegible_no_parece_vacia() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        fs::create_dir(r.join("cerrada")).unwrap();
        fs::write(r.join("cerrada/x"), b"x").unwrap();
        fs::set_permissions(r.join("cerrada"), fs::Permissions::from_mode(0o000)).unwrap();
        let s = scan(r, &Exclusions::default()).unwrap();
        fs::set_permissions(r.join("cerrada"), fs::Permissions::from_mode(0o755)).unwrap();
        // Si se ejecuta como root los permisos no se aplican; solo se comprueba si hubo error.
        if !s.entries.contains_key(&RelPath::new("cerrada/x").unwrap()) {
            assert_eq!(s.unreadable, vec![RelPath::new("cerrada").unwrap()]);
        }
    }
}
