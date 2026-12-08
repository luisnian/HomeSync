//! Reconciliación a tres vías.
//!
//! Para cada ruta se compara el estado actual de A y de B con el estado
//! base (lo último que ambos lados tenían igual) y se decide qué hacer.
//! Es una función pura: no toca disco, así que se prueba de forma exhaustiva.
//!
//! El método sigue el de Unison: un lado "cambió" si difiere de la base;
//! si solo cambió uno, se propaga; si cambiaron los dos con contenidos
//! distintos, es un conflicto.

use hs_core::{BaseEntry, DeletePolicy, Kind, MassDeleteGuard, Meta, Mode, RelPath, Side};
use std::collections::BTreeMap;

/// Cómo está un lado respecto a la base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// No existe ni existía en la base.
    Absent,
    /// Existe y no estaba en la base.
    Created,
    /// Coincide con la base.
    Unchanged,
    /// Mismo tipo que en la base pero tamaño o fecha distintos.
    Modified,
    /// Era archivo y ahora carpeta, o al revés.
    KindChanged,
    /// Estaba en la base y ya no existe.
    Deleted,
}

impl Change {
    fn changed(self) -> bool {
        matches!(self, Change::Created | Change::Modified | Change::KindChanged)
    }
}

pub fn classify(base: Option<&BaseEntry>, side: Side, cur: Option<&Meta>) -> Change {
    match (base, cur) {
        (None, None) => Change::Absent,
        (None, Some(_)) => Change::Created,
        (Some(_), None) => Change::Deleted,
        (Some(b), Some(m)) => {
            if b.kind != m.kind {
                Change::KindChanged
            } else if m.kind == Kind::Dir {
                Change::Unchanged
            } else if m.size != b.size || m.mtime_ns != b.mtime(side) {
                Change::Modified
            } else {
                Change::Unchanged
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BlockReason {
    /// Un lado tiene archivo y el otro carpeta en la misma ruta.
    KindMismatch,
    /// Un lado cambió de archivo a carpeta (o al revés) y el otro no cambió.
    KindChange,
    /// Un antecesor de esta ruta está bloqueado.
    BlockedAncestor,
    /// El nombre choca con otro que solo difiere en mayúsculas o normalización.
    NameCollision,
    /// No se pudo leer en algún lado: su estado es desconocido.
    Unreadable,
    /// Abierto en una aplicación (tiene archivo de bloqueo o diario al lado).
    InUse,
    /// Está en iCloud sin descargar: leerlo forzaría la descarga.
    CloudOnly,
    /// Combinación que no debería darse; se bloquea por prudencia.
    Internal,
}

impl BlockReason {
    pub fn describe(&self) -> &'static str {
        match self {
            BlockReason::KindMismatch => "archivo en un lado y carpeta en el otro",
            BlockReason::KindChange => "un lado cambió entre archivo y carpeta",
            BlockReason::BlockedAncestor => "una carpeta superior está bloqueada",
            BlockReason::NameCollision => "nombre que solo difiere en mayúsculas o acentos de otro",
            BlockReason::Unreadable => "no se pudo leer; su estado es desconocido",
            BlockReason::InUse => "abierto en una aplicación; se sincronizará al cerrarla",
            BlockReason::CloudOnly => "en iCloud sin descargar; no se descarga para sincronizarlo",
            BlockReason::Internal => "estado inesperado",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Nada que hacer.
    Nothing,
    /// Ambos lados ya coinciden: registrar la base con lo observado.
    AdoptBoth,
    /// Olvidar la entrada base sin tocar disco.
    ForgetBase,
    /// Copiar el archivo de `from` al otro lado (crear o sustituir; lo sustituido va a versiones).
    Copy { from: Side },
    /// Crear la carpeta en `on`.
    MakeDir { on: Side },
    /// Eliminar el archivo en `on` según la política.
    Delete { on: Side },
    /// Eliminar la carpeta en `on` solo si está vacía.
    RemoveDir { on: Side },
    /// Renombrar en `on` el archivo `from` a esta ruta (el usuario lo renombró en el otro lado).
    MoveFrom { on: Side, from: RelPath },
    /// Hace falta el hash de ambos lados para decidir.
    NeedHashes,
    /// Ambos lados cambiaron con contenido distinto.
    Conflict,
    /// No se toca: requiere al usuario.
    Blocked(BlockReason),
}

impl Decision {
    /// Lado en el que esta decisión escribe o borra, si alguno.
    pub fn writes_on(&self) -> Option<Side> {
        match *self {
            Decision::Copy { from } => Some(from.other()),
            Decision::MakeDir { on } | Decision::Delete { on } | Decision::RemoveDir { on } | Decision::MoveFrom { on, .. } => Some(on),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    pub mode: Mode,
    pub delete_policy: DeletePolicy,
}

/// ¿Tienen A y B el mismo contenido? `None` si hace falta el hash.
pub fn same_content(a: &Meta, b: &Meta) -> Option<bool> {
    if a.kind != b.kind {
        return Some(false);
    }
    if a.kind == Kind::Dir {
        return Some(true);
    }
    if a.size != b.size {
        return Some(false);
    }
    match (a.hash, b.hash) {
        (Some(x), Some(y)) => Some(x == y),
        _ => None,
    }
}

fn materialize(from: Side, m: &Meta) -> Decision {
    match m.kind {
        Kind::File => Decision::Copy { from },
        Kind::Dir => Decision::MakeDir { on: from.other() },
    }
}

fn remove(on: Side, m: &Meta) -> Decision {
    match m.kind {
        Kind::File => Decision::Delete { on },
        Kind::Dir => Decision::RemoveDir { on },
    }
}

fn pick<'m>(side: Side, a: Option<&'m Meta>, b: Option<&'m Meta>) -> Option<&'m Meta> {
    match side {
        Side::A => a,
        Side::B => b,
    }
}

/// Propagar `from` sobre el otro lado, salvo que ya coincidan.
fn copy_or_adopt(from: Side, a: Option<&Meta>, b: Option<&Meta>) -> Decision {
    let src = pick(from, a, b).expect("copy_or_adopt sin origen");
    match pick(from.other(), a, b) {
        None => materialize(from, src),
        Some(dst) => match same_content(src, dst) {
            Some(true) => Decision::AdoptBoth,
            None => Decision::NeedHashes,
            Some(false) if src.kind != dst.kind => Decision::Blocked(BlockReason::KindMismatch),
            Some(false) => Decision::Copy { from },
        },
    }
}

fn both_changed(a: &Meta, b: &Meta) -> Decision {
    match same_content(a, b) {
        Some(true) => Decision::AdoptBoth,
        None => Decision::NeedHashes,
        Some(false) if a.kind != b.kind => Decision::Blocked(BlockReason::KindMismatch),
        Some(false) => Decision::Conflict,
    }
}

fn two_way(base: Option<&BaseEntry>, a: Option<&Meta>, b: Option<&Meta>) -> Decision {
    use Change::*;
    let ca = classify(base, Side::A, a);
    let cb = classify(base, Side::B, b);
    match (ca, cb) {
        (Absent, Absent) | (Unchanged, Unchanged) => Decision::Nothing,
        (Deleted, Deleted) => Decision::ForgetBase,
        (Deleted, Unchanged) => remove(Side::B, b.unwrap()),
        (Unchanged, Deleted) => remove(Side::A, a.unwrap()),
        (Deleted, Modified | KindChanged) => materialize(Side::B, b.unwrap()),
        (Modified | KindChanged, Deleted) => materialize(Side::A, a.unwrap()),
        (Created, Absent) => materialize(Side::A, a.unwrap()),
        (Absent, Created) => materialize(Side::B, b.unwrap()),
        (Modified, Unchanged) => copy_or_adopt(Side::A, a, b),
        (Unchanged, Modified) => copy_or_adopt(Side::B, a, b),
        (KindChanged, Unchanged) | (Unchanged, KindChanged) => Decision::Blocked(BlockReason::KindChange),
        (x, y) if x.changed() && y.changed() => both_changed(a.unwrap(), b.unwrap()),
        _ => Decision::Blocked(BlockReason::Internal),
    }
}

fn one_way(policy: DeletePolicy, base: Option<&BaseEntry>, a: Option<&Meta>, b: Option<&Meta>) -> Decision {
    let ca = classify(base, Side::A, a);
    let cb = classify(base, Side::B, b);
    match (a, b) {
        (None, None) => {
            if base.is_some() {
                Decision::ForgetBase
            } else {
                Decision::Nothing
            }
        }
        // Solo existe en el destino.
        (None, Some(bm)) => match base {
            // Nunca se sincronizó: no es nuestro, se deja intacto.
            None => Decision::Nothing,
            Some(_) if policy == DeletePolicy::Keep => Decision::ForgetBase,
            // Se borró en el origen y el destino sigue como se dejó: propagar.
            Some(_) if cb == Change::Unchanged => remove(Side::B, bm),
            // Alguien lo editó en el destino tras sincronizar: se conserva.
            Some(_) => Decision::ForgetBase,
        },
        (Some(am), None) => materialize(Side::A, am),
        (Some(am), Some(bm)) => {
            if am.kind != bm.kind {
                Decision::Blocked(BlockReason::KindMismatch)
            } else if am.kind == Kind::Dir {
                match base {
                    Some(be) if be.kind == Kind::Dir => Decision::Nothing,
                    _ => Decision::AdoptBoth,
                }
            } else if ca == Change::Unchanged && cb == Change::Unchanged {
                Decision::Nothing
            } else {
                copy_or_adopt(Side::A, a, b)
            }
        }
    }
}

/// Margen de fecha para dar por iguales dos archivos sin historial: HFS+ y
/// algunos volúmenes de red guardan la fecha al segundo (FAT, a 2 s).
pub const ADOPT_MTIME_TOLERANCE_NS: i64 = 2_000_000_000;

/// Copia en un sentido, primera vez que se ve una ruta y ya está en los dos
/// lados (p. ej. un destino que llenó otro programa): mismo tamaño y misma
/// fecha (± 2 s) bastan para darlos por iguales, sin leerlos enteros. Es el
/// criterio de FreeFileSync y rsync. El riesgo aceptado: un destino distinto con
/// el mismo tamaño y fecha no se corrige hasta que cambie el origen (el origen
/// nunca se toca). En ambos sentidos no se aplica: allí un error así podría
/// mezclar dos versiones, y se compara el contenido.
pub fn same_without_history(a: &Meta, b: &Meta) -> bool {
    if let (Some(x), Some(y)) = (a.hash, b.hash) {
        // Si ya se conoce el contenido, manda el contenido.
        return a.kind == b.kind && x == y;
    }
    a.kind == Kind::File
        && b.kind == Kind::File
        && a.size == b.size
        && (a.mtime_ns - b.mtime_ns).abs() <= ADOPT_MTIME_TOLERANCE_NS
}

/// Decide qué hacer con una ruta.
pub fn decide(rules: &Rules, base: Option<&BaseEntry>, a: Option<&Meta>, b: Option<&Meta>) -> Decision {
    if rules.mode == Mode::OneWay
        && base.is_none()
        && let (Some(am), Some(bm)) = (a, b)
        && same_without_history(am, bm)
    {
        return Decision::AdoptBoth;
    }
    match rules.mode {
        Mode::TwoWay => two_way(base, a, b),
        Mode::OneWay => one_way(rules.delete_policy, base, a, b),
    }
}

/// Estado completo de una ruta para planificar.
#[derive(Clone, Debug, Default)]
pub struct PathState {
    pub base: Option<BaseEntry>,
    pub a: Option<Meta>,
    pub b: Option<Meta>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub path: RelPath,
    pub decision: Decision,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// En orden de ejecución: primero creaciones y copias (padres antes que
    /// hijos), después eliminaciones (hijos antes que padres).
    pub actions: Vec<Action>,
    pub need_hashes: Vec<RelPath>,
    pub blocked: Vec<(RelPath, BlockReason)>,
    /// Archivos que el plan elimina.
    pub file_deletes: u64,
    /// Archivos en la base de la tarea.
    pub base_files: u64,
    pub guard_tripped: bool,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.actions.iter().all(|a| matches!(a.decision, Decision::Nothing))
    }
}

/// Un archivo que el usuario renombró o movió dentro de la tarea.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rename {
    pub from: RelPath,
    pub to: RelPath,
    /// Lado en el que el usuario hizo el renombrado.
    pub side: Side,
    /// El inodo no lo confirma: hay que comprobar el hash del archivo nuevo.
    pub verify_hash: bool,
}

fn side_meta(st: &PathState, side: Side) -> Option<&Meta> {
    match side {
        Side::A => st.a.as_ref(),
        Side::B => st.b.as_ref(),
    }
}

/// Busca renombrados: una ruta sincronizada que desaparece en un lado y otra
/// nueva que aparece en el mismo lado con igual tamaño y fecha, mientras el
/// otro lado conserva la antigua sin cambios. Solo empareja casos sin
/// ambigüedad; el resto se trata como eliminación más copia (que es seguro).
pub fn detect_renames(
    mode: Mode,
    states: &BTreeMap<RelPath, PathState>,
    file_ids: [&BTreeMap<RelPath, u64>; 2],
) -> Vec<Rename> {
    let sides: &[Side] = match mode {
        Mode::OneWay => &[Side::A],
        Mode::TwoWay => &[Side::A, Side::B],
    };
    let mut out = Vec::new();
    for &s in sides {
        let o = s.other();
        let mut olds: BTreeMap<(u64, i64), Vec<&RelPath>> = BTreeMap::new();
        let mut news: BTreeMap<(u64, i64), Vec<&RelPath>> = BTreeMap::new();
        for (k, st) in states {
            match (&st.base, side_meta(st, s), side_meta(st, o)) {
                (Some(be), None, Some(om))
                    if be.kind == Kind::File && classify(Some(be), o, Some(om)) == Change::Unchanged =>
                {
                    olds.entry((be.size, be.mtime(s))).or_default().push(k);
                }
                (None, Some(m), None) if m.kind == Kind::File => {
                    news.entry((m.size, m.mtime_ns)).or_default().push(k);
                }
                _ => {}
            }
        }
        for (key, ns) in &news {
            let Some(os) = olds.get(key) else { continue };
            let inode_of = |n: &RelPath| file_ids[s.index()].get(n).copied();
            let base_inode = |old: &RelPath| states[old].base.as_ref().and_then(|b| b.file_id(s));
            if ns.len() == 1 && os.len() == 1 {
                let same = inode_of(ns[0]).is_some() && inode_of(ns[0]) == base_inode(os[0]);
                out.push(Rename { from: os[0].clone(), to: ns[0].clone(), side: s, verify_hash: !same });
            } else {
                // Varios candidatos: solo se empareja por inodo, uno a uno.
                for n in ns {
                    let Some(id) = inode_of(n) else { continue };
                    let m: Vec<_> = os.iter().filter(|old| base_inode(old) == Some(id)).collect();
                    if m.len() == 1 {
                        out.push(Rename { from: (*m[0]).clone(), to: (*n).clone(), side: s, verify_hash: false });
                    }
                }
            }
        }
    }
    // Cada ruta en un solo renombrado.
    let mut seen = std::collections::BTreeSet::new();
    let mut dup = std::collections::BTreeSet::new();
    for r in &out {
        for p in [&r.from, &r.to] {
            if !seen.insert(p.clone()) {
                dup.insert(p.clone());
            }
        }
    }
    out.retain(|r| !dup.contains(&r.from) && !dup.contains(&r.to));
    out
}

/// Planifica todas las rutas. `preblocked` son rutas (y todo lo que cuelga
/// de ellas) que el escáner ya marcó como intocables. `renames` son los
/// renombrados ya confirmados.
pub fn plan(
    rules: &Rules,
    guard: &MassDeleteGuard,
    states: &BTreeMap<RelPath, PathState>,
    preblocked: &[(RelPath, BlockReason)],
    renames: &[Rename],
) -> Plan {
    let mut p = Plan::default();
    let mut blocked_roots: Vec<RelPath> = preblocked.iter().map(|(r, _)| r.clone()).collect();
    let mut decided: Vec<(RelPath, Decision)> = Vec::with_capacity(states.len());
    let renames: Vec<&Rename> = renames
        .iter()
        .filter(|r| !blocked_roots.iter().any(|b| b.contains(&r.from) || b.contains(&r.to)))
        .collect();
    let in_rename = |path: &RelPath| renames.iter().any(|r| &r.from == path || &r.to == path);

    for (path, st) in states {
        if st.base.as_ref().is_some_and(|b| b.kind == Kind::File) {
            p.base_files += 1;
        }
        if in_rename(path) {
            continue;
        }
        if let Some((_, r)) = preblocked.iter().find(|(c, _)| c.contains(path)) {
            p.blocked.push((path.clone(), r.clone()));
            continue;
        }
        let d = decide(rules, st.base.as_ref(), st.a.as_ref(), st.b.as_ref());
        match d {
            Decision::Blocked(ref r) => {
                blocked_roots.push(path.clone());
                p.blocked.push((path.clone(), r.clone()));
            }
            Decision::NeedHashes => p.need_hashes.push(path.clone()),
            Decision::Nothing => {}
            d => decided.push((path.clone(), d)),
        }
    }

    for r in &renames {
        decided.push((r.to.clone(), Decision::MoveFrom { on: r.side.other(), from: r.from.clone() }));
    }

    // Nada bajo una ruta bloqueada se toca.
    let mut forward = Vec::new();
    let mut backward = Vec::new();
    for (path, d) in decided {
        let from = match &d {
            Decision::MoveFrom { from, .. } => Some(from.clone()),
            _ => None,
        };
        if blocked_roots.iter().any(|r| r.is_ancestor_of(&path) || from.as_ref().is_some_and(|f| r.contains(f))) {
            p.blocked.push((path, BlockReason::BlockedAncestor));
            continue;
        }
        match d {
            Decision::Delete { .. } => {
                p.file_deletes += 1;
                backward.push(Action { path, decision: d });
            }
            Decision::RemoveDir { .. } => backward.push(Action { path, decision: d }),
            _ => forward.push(Action { path, decision: d }),
        }
    }
    backward.reverse();
    forward.sort_by(|x: &Action, y: &Action| x.path.cmp(&y.path));
    p.actions = forward;
    p.actions.extend(backward);
    p.guard_tripped = guard.tripped(p.file_deletes, p.base_files);
    p
}

#[cfg(test)]
mod tests;
