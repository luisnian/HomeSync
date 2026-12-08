//! E/S segura sobre la raíz de un extremo.
//!
//! Reglas: nunca se sale de la raíz (no se atraviesan enlaces simbólicos),
//! nunca queda un archivo a medio escribir en su ruta final y nada se
//! sustituye ni se borra sin apartarlo antes a la zona de versiones.

use hs_core::{Hash, Kind, Meta, Progress, RESERVED_DIR};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const BUF: usize = 1 << 20;

#[derive(Debug, thiserror::Error)]
pub enum FsError {
    #[error("E/S: {0}")]
    Io(#[from] io::Error),
    #[error("el origen cambió mientras se copiaba")]
    SourceChanged,
    #[error("la verificación del archivo copiado falló")]
    VerifyFailed,
    #[error("la ruta saldría de la raíz autorizada: {0}")]
    Escapes(PathBuf),
    #[error("cancelado")]
    Cancelled,
}

/// Estado de una ruta en disco.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stat {
    Missing,
    Present(Meta),
    /// Enlace simbólico u objeto especial: nunca se toca.
    Other,
}

pub fn stat(path: &Path) -> io::Result<Stat> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Stat::Missing),
        Err(e) => Err(e),
        Ok(md) => {
            let ft = md.file_type();
            if ft.is_dir() {
                Ok(Stat::Present(Meta::dir()))
            } else if ft.is_file() {
                Ok(Stat::Present(Meta::file(md.len(), hs_scan::mtime_ns(&md)?)))
            } else {
                Ok(Stat::Other)
            }
        }
    }
}

/// Espacio libre (para el usuario) en el volumen que contiene `path`.
pub fn free_space(path: &Path) -> Option<u64> {
    space(path).map(|(_, free)| free)
}

/// Capacidad total y espacio libre (para el usuario) del volumen de `path`.
pub fn space(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: `statvfs` rellena la estructura; se comprueba el resultado.
        unsafe {
            let mut s: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(c.as_ptr(), &mut s) != 0 {
                return None;
            }
            #[allow(clippy::unnecessary_cast)]
            let frsize = s.f_frsize as u64;
            #[allow(clippy::unnecessary_cast)]
            Some(((s.f_blocks as u64).saturating_mul(frsize), (s.f_bavail as u64).saturating_mul(frsize)))
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Margen que siempre se deja libre en un volumen de destino.
pub const FREE_MARGIN: u64 = 256 << 20;

/// ¿Cabe un archivo de `size` bytes dejando el margen? Si no se sabe, se intenta.
pub fn has_room(free: Option<u64>, size: u64) -> bool {
    free.is_none_or(|f| f >= size.saturating_add(FREE_MARGIN))
}

/// Identificador de archivo (inodo), si el sistema lo ofrece.
pub fn file_id(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::symlink_metadata(path).ok().map(|m| m.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// `stat` e inodo con una sola consulta (un solo viaje de red en SMB).
pub fn stat_with_id(path: &Path) -> io::Result<(Stat, Option<u64>)> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((Stat::Missing, None)),
        Err(e) => Err(e),
        Ok(md) => {
            #[cfg(unix)]
            let id = {
                use std::os::unix::fs::MetadataExt;
                Some(md.ino())
            };
            #[cfg(not(unix))]
            let id = None;
            let ft = md.file_type();
            let st = if ft.is_dir() {
                Stat::Present(Meta::dir())
            } else if ft.is_file() {
                Stat::Present(Meta::file(md.len(), hs_scan::mtime_ns(&md)?))
            } else {
                Stat::Other
            };
            Ok((st, id))
        }
    }
}

/// ¿Coinciden tipo, tamaño y fecha? (Las carpetas solo comparan el tipo.)
pub fn same_meta(observed: &Meta, expected: &Meta) -> bool {
    observed.kind == expected.kind
        && (observed.kind == Kind::Dir || (observed.size == expected.size && observed.mtime_ns == expected.mtime_ns))
}

pub fn hash_file(path: &Path) -> io::Result<(Hash, u64)> {
    hash_file_with(path, None)
}

/// Como `hash_file`, anotando progreso por bloque; si se cancela devuelve `Interrupted`.
pub fn hash_file_with(path: &Path, progress: Option<&Progress>) -> io::Result<(Hash, u64)> {
    let mut f = File::open(path)?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; BUF];
    let mut n_total = 0u64;
    loop {
        if !hs_core::progress::tick(progress) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelado"));
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        n_total += n as u64;
    }
    Ok((Hash(*h.finalize().as_bytes()), n_total))
}

fn system_time(ns: i64) -> SystemTime {
    if ns >= 0 {
        UNIX_EPOCH + Duration::from_nanos(ns as u64)
    } else {
        UNIX_EPOCH - Duration::from_nanos(ns.unsigned_abs())
    }
}

/// Comprueba que `rel` es relativa, sin `..`, y que ninguna parte existente
/// del camino desde `root` es un enlace simbólico.
pub fn check_inside(root: &Path, rel: &Path) -> Result<(), FsError> {
    let mut cur = root.to_path_buf();
    for c in rel.components() {
        match c {
            Component::Normal(n) => cur.push(n),
            _ => return Err(FsError::Escapes(rel.to_path_buf())),
        }
        match fs::symlink_metadata(&cur) {
            Ok(md) if md.file_type().is_symlink() => return Err(FsError::Escapes(rel.to_path_buf())),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Crea las carpetas de `rel` (relativa a `root`) que falten, una a una,
/// rechazando enlaces simbólicos. Devuelve las que creó.
pub fn ensure_dirs(root: &Path, rel: &Path) -> Result<Vec<PathBuf>, FsError> {
    check_inside(root, rel)?;
    let mut created = Vec::new();
    let mut cur = root.to_path_buf();
    let mut rel_cur = PathBuf::new();
    for c in rel.components() {
        let Component::Normal(n) = c else {
            return Err(FsError::Escapes(rel.to_path_buf()));
        };
        cur.push(n);
        rel_cur.push(n);
        match fs::symlink_metadata(&cur) {
            Ok(md) if md.is_dir() && !md.file_type().is_symlink() => {}
            Ok(_) => return Err(FsError::Io(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} no es una carpeta", rel_cur.display())))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&cur)?;
                created.push(rel_cur.clone());
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(created)
}

/// Carpeta interna de HomeSync en una raíz.
pub fn internal_dir(root: &Path) -> PathBuf {
    root.join(RESERVED_DIR)
}

pub fn tmp_dir(root: &Path) -> PathBuf {
    internal_dir(root).join("tmp")
}

/// Resultado de copiar un archivo a un temporal.
#[derive(Clone, Debug)]
pub struct Staged {
    pub tmp: PathBuf,
    pub hash: Hash,
    pub size: u64,
    pub mtime_ns: i64,
}

/// Copia `src` a `tmp` (que no debe existir) calculando BLAKE3, fija la fecha
/// del origen, fuerza a disco y comprueba que el origen no cambió durante la
/// copia. Con `verify`, relee el temporal y compara el hash.
pub fn stage_copy(src: &Path, expected: &Meta, tmp: &Path, verify: bool, progress: Option<&Progress>) -> Result<Staged, FsError> {
    let res = stage_inner(src, expected, tmp, verify, progress);
    if res.is_err() {
        let _ = fs::remove_file(tmp);
    }
    res
}

fn stage_inner(src: &Path, expected: &Meta, tmp: &Path, verify: bool, progress: Option<&Progress>) -> Result<Staged, FsError> {
    let mut input = File::open(src)?;
    // La carpeta de temporales casi siempre existe: se intenta crear el archivo
    // directamente (en SMB cada comprobación previa es un viaje de red).
    let mut out = match OpenOptions::new().write(true).create_new(true).open(tmp) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = tmp.parent() {
                fs::create_dir_all(parent)?;
            }
            OpenOptions::new().write(true).create_new(true).open(tmp)?
        }
        r => r?,
    };
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; BUF];
    let mut size = 0u64;
    loop {
        if !hs_core::progress::tick(progress) {
            return Err(FsError::Cancelled);
        }
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        size += n as u64;
    }
    out.set_modified(system_time(expected.mtime_ns))?;
    // En Apple, sync_all usa F_FULLFSYNC.
    out.sync_all()?;
    drop(out);

    // ¿Cambió el origen mientras lo leíamos?
    match stat(src)? {
        Stat::Present(m) if same_meta(&m, expected) && size == expected.size => {}
        _ => return Err(FsError::SourceChanged),
    }
    let hash = Hash(*h.finalize().as_bytes());
    if verify {
        let (h2, n2) = match hash_file_with(tmp, progress) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(FsError::Cancelled),
            r => r?,
        };
        if h2 != hash || n2 != size {
            return Err(FsError::VerifyFailed);
        }
    }
    Ok(Staged { tmp: tmp.to_path_buf(), hash, size, mtime_ns: expected.mtime_ns })
}

/// Aparta `path` a `dest` (dentro de la zona de versiones del mismo volumen).
/// `sync_dir`: forzar a disco la carpeta (inútil y caro en volúmenes de red).
pub fn move_aside(path: &Path, dest: &Path, sync_dir: bool) -> io::Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::symlink_metadata(dest).is_ok() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "la versión ya existe"));
    }
    fs::rename(path, dest)?;
    if sync_dir {
        sync_parent(dest);
    }
    Ok(())
}

/// Coloca el temporal en su ruta final con un renombrado atómico.
pub fn commit(tmp: &Path, dst: &Path, sync_dir: bool) -> io::Result<()> {
    fs::rename(tmp, dst)?;
    if sync_dir {
        sync_parent(dst);
    }
    Ok(())
}

/// Coloca un archivo nuevo: como `commit`, pero sin sustituir nunca lo que
/// haya en `dst`. Devuelve `false` (y deja el temporal) si `dst` ya existe:
/// alguien lo creó mientras se copiaba.
pub fn commit_new(tmp: &Path, dst: &Path, sync_dir: bool) -> io::Result<bool> {
    match rename_noreplace(tmp, dst) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        // El sistema de archivos no admite el renombrado exclusivo: se comprueba antes.
        Err(e) if is_unsupported(&e) => {
            if fs::symlink_metadata(dst).is_ok() {
                return Ok(false);
            }
            fs::rename(tmp, dst)?;
        }
        Err(e) => return Err(e),
    }
    if sync_dir {
        sync_parent(dst);
    }
    Ok(true)
}

fn is_unsupported(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(c) if c == libc::ENOTSUP || c == libc::EINVAL || c == libc::ENOSYS)
        || e.kind() == io::ErrorKind::Unsupported
}

#[cfg(target_os = "macos")]
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn renamex_np(from: *const libc::c_char, to: *const libc::c_char, flags: libc::c_uint) -> libc::c_int;
    }
    const RENAME_EXCL: libc::c_uint = 0x0000_0004;
    let f = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let t = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: cadenas C válidas durante la llamada; se comprueba el resultado.
    if unsafe { renamex_np(f.as_ptr(), t.as_ptr(), RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let f = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let t = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: cadenas C válidas durante la llamada; se comprueba el resultado.
    let r = unsafe { libc::renameat2(libc::AT_FDCWD, f.as_ptr(), libc::AT_FDCWD, t.as_ptr(), libc::RENAME_NOREPLACE) };
    if r == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn rename_noreplace(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// ¿Está `path` en un volumen de red (SMB, NFS, AFP, WebDAV)?
pub fn is_network_volume(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
        // SAFETY: `statfs` rellena la estructura; se comprueba el resultado.
        unsafe {
            let mut s: libc::statfs = std::mem::zeroed();
            if libc::statfs(c.as_ptr(), &mut s) != 0 {
                return false;
            }
            let name = std::ffi::CStr::from_ptr(s.f_fstypename.as_ptr()).to_string_lossy().to_lowercase();
            matches!(name.as_str(), "smbfs" | "nfs" | "afpfs" | "webdav" | "cifs")
        }
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
        // SAFETY: `statfs` rellena la estructura; se comprueba el resultado.
        unsafe {
            let mut s: libc::statfs = std::mem::zeroed();
            if libc::statfs(c.as_ptr(), &mut s) != 0 {
                return false;
            }
            #[allow(clippy::unnecessary_cast)]
            let t = s.f_type as u64;
            matches!(t, 0xFF53_4D42 | 0xFE53_4D42 | 0x6969 | 0x517B)
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = path;
        false
    }
}

/// Fuerza a disco la entrada de directorio (mejor esfuerzo).
pub fn sync_parent(path: &Path) {
    if let Some(p) = path.parent()
        && let Ok(d) = File::open(p) {
            let _ = d.sync_all();
        }
}

/// Borra carpetas vacías desde `start` hacia arriba sin pasar de `stop`.
pub fn prune_empty_dirs(start: &Path, stop: &Path) {
    let mut cur = start.to_path_buf();
    while cur.starts_with(stop) && cur != stop {
        if fs::remove_dir(&cur).is_err() {
            break;
        }
        if !cur.pop() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta_of(p: &Path) -> Meta {
        match stat(p).unwrap() {
            Stat::Present(m) => m,
            s => panic!("{s:?}"),
        }
    }

    #[test]
    fn copia_atomica_conserva_fecha_y_hash() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("origen.bin");
        fs::write(&src, vec![7u8; 3 * BUF + 5]).unwrap();
        let m = meta_of(&src);
        let tmp = d.path().join("t/x.tmp");
        let st = stage_copy(&src, &m, &tmp, true, None).unwrap();
        assert_eq!(st.size, m.size);
        assert_eq!(st.hash, hash_file(&src).unwrap().0);
        let dst = d.path().join("dst.bin");
        commit(&tmp, &dst, true).unwrap();
        assert_eq!(meta_of(&dst).mtime_ns, m.mtime_ns);
        assert!(!tmp.exists());
    }

    #[test]
    fn detecta_origen_cambiado() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("o");
        fs::write(&src, b"uno").unwrap();
        let mut m = meta_of(&src);
        m.size += 1; // lo esperado ya no coincide
        let tmp = d.path().join("x.tmp");
        assert!(matches!(stage_copy(&src, &m, &tmp, false, None), Err(FsError::SourceChanged)));
        assert!(!tmp.exists(), "el temporal se limpia");
    }

    #[cfg(unix)]
    #[test]
    fn no_atraviesa_enlaces() {
        let d = tempfile::tempdir().unwrap();
        let fuera = tempfile::tempdir().unwrap();
        let root = d.path();
        std::os::unix::fs::symlink(fuera.path(), root.join("salida")).unwrap();
        assert!(matches!(check_inside(root, Path::new("salida/x")), Err(FsError::Escapes(_))));
        assert!(matches!(ensure_dirs(root, Path::new("salida/y")), Err(FsError::Escapes(_))));
        assert!(matches!(check_inside(root, Path::new("../x")), Err(FsError::Escapes(_))));
        assert!(fs::read_dir(fuera.path()).unwrap().next().is_none(), "nada se escribió fuera");
    }

    #[test]
    fn copia_cancelada_no_deja_temporal() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("grande");
        fs::write(&src, vec![3u8; 4 * BUF]).unwrap();
        let m = meta_of(&src);
        let tmp = d.path().join("x.tmp");
        let p = Progress::new();
        p.cancel();
        assert!(matches!(stage_copy(&src, &m, &tmp, true, Some(&p)), Err(FsError::Cancelled)));
        assert!(!tmp.exists());
    }

    #[test]
    fn colocar_nuevo_no_sustituye() {
        let d = tempfile::tempdir().unwrap();
        let (tmp, dst) = (d.path().join("t"), d.path().join("f"));
        fs::write(&tmp, b"nuevo").unwrap();
        assert!(commit_new(&tmp, &dst, true).unwrap());
        assert_eq!(fs::read(&dst).unwrap(), b"nuevo");
        fs::write(&tmp, b"otro").unwrap();
        assert!(!commit_new(&tmp, &dst, true).unwrap(), "lo que ya existe no se toca");
        assert_eq!(fs::read(&dst).unwrap(), b"nuevo");
        assert!(tmp.exists(), "el temporal queda para descartarlo");
    }

    #[test]
    fn temporal_en_carpeta_que_no_existe() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("s");
        fs::write(&src, b"datos").unwrap();
        let m = match stat(&src).unwrap() { Stat::Present(m) => m, _ => unreachable!() };
        let tmp = d.path().join("nueva/carpeta/t");
        let st = stage_copy(&src, &m, &tmp, true, None).unwrap();
        assert_eq!(st.size, 5);
    }

    #[test]
    fn volumen_local_no_es_de_red() {
        let d = tempfile::tempdir().unwrap();
        assert!(!is_network_volume(d.path()));
    }

    #[test]
    fn espacio_libre() {
        let d = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        assert!(free_space(d.path()).is_some_and(|f| f > 0));
        assert!(has_room(Some(FREE_MARGIN + 10), 10));
        assert!(!has_room(Some(FREE_MARGIN + 9), 10));
        assert!(has_room(None, u64::MAX));
    }

    #[test]
    fn crea_carpetas_y_poda() {
        let d = tempfile::tempdir().unwrap();
        let created = ensure_dirs(d.path(), Path::new("a/b/c")).unwrap();
        assert_eq!(created.len(), 3);
        prune_empty_dirs(&d.path().join("a/b/c"), d.path());
        assert!(!d.path().join("a").exists());
    }
}
