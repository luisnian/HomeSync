//! Verificación completa: compara los dos lados de una tarea archivo por
//! archivo, por nombre lógico (Unicode NFC, como los ve macOS) y por contenido.

use hs_core::{Kind, Progress, RelPath, Side, TaskConfig};
use hs_scan::Exclusions;
use std::io;

#[derive(Clone, Debug, Default)]
pub struct VerifyReport {
    pub files: u64,
    pub dirs: u64,
    pub only_a: Vec<RelPath>,
    pub only_b: Vec<RelPath>,
    /// Mismo nombre, distinto tipo o contenido.
    pub differ: Vec<RelPath>,
    /// No se pudieron leer o comparar (bloqueados, ilegibles, en uso…).
    pub skipped: Vec<RelPath>,
}

impl VerifyReport {
    pub fn identical(&self) -> bool {
        self.only_a.is_empty() && self.only_b.is_empty() && self.differ.is_empty()
    }
}

/// Compara A y B. Lee el contenido completo de cada archivo presente en ambos.
pub fn verify(task: &TaskConfig, progress: Option<&Progress>) -> io::Result<VerifyReport> {
    let excl = Exclusions::new(&task.exclusions);
    let sa = hs_scan::scan_with(&task.root_a, &excl, progress)?;
    let sb = hs_scan::scan_with(&task.root_b, &excl, progress)?;
    let mut r = VerifyReport::default();
    let unknown: Vec<&RelPath> = sa
        .unreadable
        .iter()
        .chain(&sb.unreadable)
        .chain(&sa.collisions)
        .chain(&sb.collisions)
        .chain(&sa.in_use)
        .chain(&sb.in_use)
        .chain(&sa.cloud_only)
        .chain(&sb.cloud_only)
        .collect();
    let skip = |p: &RelPath| unknown.iter().any(|u| u.contains(p));

    for (k, ea) in &sa.entries {
        if skip(k) {
            r.skipped.push(k.clone());
            continue;
        }
        let Some(eb) = sb.entries.get(k) else {
            r.only_a.push(k.clone());
            continue;
        };
        if ea.meta.kind != eb.meta.kind {
            r.differ.push(k.clone());
            continue;
        }
        if ea.meta.kind == Kind::Dir {
            r.dirs += 1;
            continue;
        }
        r.files += 1;
        if ea.meta.size != eb.meta.size {
            r.differ.push(k.clone());
            continue;
        }
        let ha = hs_fs::hash_file_with(&task.root(Side::A).join(&ea.disk), progress);
        let hb = hs_fs::hash_file_with(&task.root(Side::B).join(&eb.disk), progress);
        match (ha, hb) {
            (Ok((x, _)), Ok((y, _))) if x == y => {}
            (Ok(_), Ok(_)) => r.differ.push(k.clone()),
            (Err(e), _) | (_, Err(e)) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
            _ => r.skipped.push(k.clone()),
        }
    }
    for k in sb.entries.keys() {
        if !sa.entries.contains_key(k) {
            if skip(k) {
                r.skipped.push(k.clone());
            } else {
                r.only_b.push(k.clone());
            }
        }
    }
    Ok(r)
}
