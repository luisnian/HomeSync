//! Prueba exhaustiva del reconciliador: todas las combinaciones de base,
//! A y B, en ambos modos y con todas las políticas de eliminación.

use super::*;
use hs_core::Hash;

fn h(n: u8) -> Option<Hash> {
    Some(Hash([n; 32]))
}

/// Contenidos de prueba. `touched` tiene el contenido de `v0` con otra fecha.
fn variants(with_hash: bool) -> Vec<(&'static str, Option<Meta>)> {
    let f = |size, mtime, hash: Option<Hash>| {
        Some(Meta { kind: Kind::File, size, mtime_ns: mtime, hash: if with_hash { hash } else { None } })
    };
    vec![
        ("absent", None),
        ("v0", f(10, 100, h(0))),
        ("touched", f(10, 150, h(0))),
        ("v1", f(10, 200, h(1))),
        ("v2", f(20, 300, h(2))),
        ("dir", Some(Meta::dir())),
    ]
}

fn bases() -> Vec<(&'static str, Option<BaseEntry>)> {
    vec![
        ("none", None),
        ("v0", Some(BaseEntry { kind: Kind::File, size: 10, hash: h(0), a_mtime_ns: 100, b_mtime_ns: 100, a_file_id: Some(1), b_file_id: Some(2) })),
        ("dir", Some(BaseEntry { kind: Kind::Dir, size: 0, hash: None, a_mtime_ns: 0, b_mtime_ns: 0, a_file_id: None, b_file_id: None })),
    ]
}

fn rules_all() -> Vec<Rules> {
    let mut v = vec![Rules { mode: Mode::TwoWay, delete_policy: DeletePolicy::MoveToVersions }];
    v.push(Rules { mode: Mode::TwoWay, delete_policy: DeletePolicy::Permanent });
    for p in [DeletePolicy::MoveToVersions, DeletePolicy::Keep, DeletePolicy::Permanent] {
        v.push(Rules { mode: Mode::OneWay, delete_policy: p });
    }
    v
}

/// Contenido lógico (sin fecha) para comprobar convergencia.
fn content(m: &Option<Meta>) -> Option<(Kind, u64, Option<Hash>)> {
    m.as_ref().map(|m| (m.kind, m.size, m.hash))
}

/// Aplica la decisión de forma simbólica.
fn apply(d: &Decision, a: &Option<Meta>, b: &Option<Meta>) -> (Option<Meta>, Option<Meta>) {
    match *d {
        Decision::Copy { from: Side::A } => (a.clone(), a.clone()),
        Decision::Copy { from: Side::B } => (b.clone(), b.clone()),
        Decision::MakeDir { on: Side::A } => (Some(Meta::dir()), b.clone()),
        Decision::MakeDir { on: Side::B } => (a.clone(), Some(Meta::dir())),
        Decision::Delete { on: Side::A } | Decision::RemoveDir { on: Side::A } => (None, b.clone()),
        Decision::Delete { on: Side::B } | Decision::RemoveDir { on: Side::B } => (a.clone(), None),
        _ => (a.clone(), b.clone()),
    }
}

fn mirror_base(b: &Option<BaseEntry>) -> Option<BaseEntry> {
    b.as_ref().map(|e| BaseEntry { a_mtime_ns: e.b_mtime_ns, b_mtime_ns: e.a_mtime_ns, a_file_id: e.b_file_id, b_file_id: e.a_file_id, ..e.clone() })
}

fn mirror_decision(d: &Decision) -> Decision {
    match *d {
        Decision::Copy { from } => Decision::Copy { from: from.other() },
        Decision::MakeDir { on } => Decision::MakeDir { on: on.other() },
        Decision::Delete { on } => Decision::Delete { on: on.other() },
        Decision::RemoveDir { on } => Decision::RemoveDir { on: on.other() },
        ref d => d.clone(),
    }
}

#[test]
fn exhaustivo_con_hash_conocido() {
    let mut checked = 0;
    for rules in rules_all() {
        for (bn, base) in bases() {
            for (an, a) in variants(true) {
                for (bn2, b) in variants(true) {
                    let ctx = format!("{:?}/{:?} base={bn} A={an} B={bn2}", rules.mode, rules.delete_policy);
                    let d = decide(&rules, base.as_ref(), a.as_ref(), b.as_ref());
                    let ca = classify(base.as_ref(), Side::A, a.as_ref());
                    let cb = classify(base.as_ref(), Side::B, b.as_ref());

                    // Con el hash conocido nunca hace falta pedirlo.
                    assert_ne!(d, Decision::NeedHashes, "{ctx}");

                    // Invariante 2: en unidireccional nunca se escribe en A.
                    if rules.mode == Mode::OneWay {
                        assert_ne!(d.writes_on(), Some(Side::A), "{ctx}: {d:?} escribe en el origen");
                        assert_ne!(d, Decision::Conflict, "{ctx}");
                    }

                    // Nunca se elimina algo que cambió desde la base.
                    if let Decision::Delete { on } | Decision::RemoveDir { on } = d {
                        let c = if on == Side::A { ca } else { cb };
                        assert_eq!(c, Change::Unchanged, "{ctx}: borra un lado con cambios");
                        assert!(base.is_some(), "{ctx}: borra algo que nunca se sincronizó");
                    }

                    // Bidireccional: nunca se sobrescribe un lado con cambios propios.
                    if rules.mode == Mode::TwoWay {
                        if let Decision::Copy { from } = d {
                            let c = if from == Side::A { cb } else { ca };
                            assert!(
                                matches!(c, Change::Unchanged | Change::Absent | Change::Deleted),
                                "{ctx}: sobrescribe cambios del otro lado ({c:?})"
                            );
                        }
                        // Ambos cambiaron con contenido distinto: conflicto o bloqueo.
                        if ca.changed() && cb.changed() && content(&a) != content(&b) {
                            assert!(
                                matches!(d, Decision::Conflict | Decision::Blocked(_)),
                                "{ctx}: cambios en ambos lados sin conflicto: {d:?}"
                            );
                        }
                        // Simetría: intercambiar lados da la decisión espejo.
                        let dm = decide(&rules, mirror_base(&base).as_ref(), b.as_ref(), a.as_ref());
                        assert_eq!(dm, mirror_decision(&d), "{ctx}: no es simétrico");
                    }

                    // Convergencia: tras aplicar, ambos lados coinciden en contenido,
                    // salvo decisiones que dejan el caso al usuario o casos de solo-destino.
                    let (a2, b2) = apply(&d, &a, &b);
                    let converges = content(&a2) == content(&b2);
                    let allowed_divergence = matches!(d, Decision::Conflict | Decision::Blocked(_))
                        || (rules.mode == Mode::OneWay && a.is_none() && matches!(d, Decision::Nothing | Decision::ForgetBase));
                    assert!(converges || allowed_divergence, "{ctx}: {d:?} no converge");
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 5 * 3 * 6 * 6);
}

#[test]
fn sin_hash_pide_hash_solo_si_hace_falta() {
    for rules in rules_all() {
        for (bn, base) in bases() {
            for (an, a) in variants(false) {
                for (bn2, b) in variants(false) {
                    let d = decide(&rules, base.as_ref(), a.as_ref(), b.as_ref());
                    if d == Decision::NeedHashes {
                        let (a, b) = (a.as_ref().unwrap(), b.as_ref().unwrap());
                        assert!(
                            a.kind == Kind::File && b.kind == Kind::File && a.size == b.size,
                            "{:?} base={bn} A={an} B={bn2}: pide hash sin necesidad",
                            rules.mode
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn casos_clave() {
    let tw = Rules { mode: Mode::TwoWay, delete_policy: DeletePolicy::MoveToVersions };
    let ow = Rules { mode: Mode::OneWay, delete_policy: DeletePolicy::MoveToVersions };
    let base = bases()[1].1.clone();
    let v: BTreeMap<_, _> = variants(true).into_iter().collect();
    let (v0, v1, v2) = (v["v0"].clone(), v["v1"].clone(), v["v2"].clone());

    // Nuevo en A → copiar a B.
    assert_eq!(decide(&tw, None, v1.as_ref(), None), Decision::Copy { from: Side::A });
    // Modificado en B, A intacto → copiar B → A.
    assert_eq!(decide(&tw, base.as_ref(), v0.as_ref(), v2.as_ref()), Decision::Copy { from: Side::B });
    // Modificado en ambos con distinto contenido → conflicto.
    assert_eq!(decide(&tw, base.as_ref(), v1.as_ref(), v2.as_ref()), Decision::Conflict);
    // Borrado en A, intacto en B → borrar en B.
    assert_eq!(decide(&tw, base.as_ref(), None, v0.as_ref()), Decision::Delete { on: Side::B });
    // Borrado en A, modificado en B → se conserva la modificación.
    assert_eq!(decide(&tw, base.as_ref(), None, v2.as_ref()), Decision::Copy { from: Side::B });
    // Unidireccional: archivo solo en el destino que nunca se sincronizó → no se toca.
    assert_eq!(decide(&ow, None, None, v1.as_ref()), Decision::Nothing);
    // Unidireccional: destino editado y origen borrado → se conserva el destino.
    assert_eq!(decide(&ow, base.as_ref(), None, v2.as_ref()), Decision::ForgetBase);
    // Unidireccional: destino editado y origen intacto → se restaura desde el origen.
    assert_eq!(decide(&ow, base.as_ref(), v0.as_ref(), v2.as_ref()), Decision::Copy { from: Side::A });
}

fn rp(s: &str) -> RelPath {
    RelPath::new(s).unwrap()
}

#[test]
fn plan_ordena_y_aplica_guarda() {
    let tw = Rules { mode: Mode::TwoWay, delete_policy: DeletePolicy::MoveToVersions };
    let base_file = bases()[1].1.clone();
    let base_dir = bases()[2].1.clone();
    let v0 = variants(true)[1].1.clone();
    let mut st = BTreeMap::new();
    // Carpeta d borrada en A con dos archivos; carpeta n nueva en B con un archivo.
    st.insert(rp("d"), PathState { base: base_dir.clone(), a: None, b: Some(Meta::dir()) });
    st.insert(rp("d/x"), PathState { base: base_file.clone(), a: None, b: v0.clone() });
    st.insert(rp("d/y"), PathState { base: base_file.clone(), a: None, b: v0.clone() });
    st.insert(rp("n"), PathState { base: None, a: None, b: Some(Meta::dir()) });
    st.insert(rp("n/f"), PathState { base: None, a: None, b: v0.clone() });
    let p = plan(&tw, &MassDeleteGuard::default(), &st, &[], &[]);
    let order: Vec<_> = p.actions.iter().map(|a| a.path.as_str().to_string()).collect();
    assert_eq!(order, ["n", "n/f", "d/y", "d/x", "d"]);
    assert_eq!(p.file_deletes, 2);
    assert!(!p.guard_tripped);

    let strict = MassDeleteGuard { max_percent: 20, min_count: 1, max_count: 500 };
    assert!(plan(&tw, &strict, &st, &[], &[]).guard_tripped);
}

#[test]
fn plan_bloquea_descendientes() {
    let tw = Rules { mode: Mode::TwoWay, delete_policy: DeletePolicy::MoveToVersions };
    let v0 = variants(true)[1].1.clone();
    let mut st = BTreeMap::new();
    // "x" es carpeta en A y archivo en B: bloqueado, y su contenido también.
    st.insert(rp("x"), PathState { base: None, a: Some(Meta::dir()), b: v0.clone() });
    st.insert(rp("x/f"), PathState { base: None, a: v0.clone(), b: None });
    st.insert(rp("y"), PathState { base: None, a: v0.clone(), b: None });
    let p = plan(&tw, &MassDeleteGuard::default(), &st, &[], &[]);
    assert_eq!(p.actions.len(), 1);
    assert_eq!(p.actions[0].path, rp("y"));
    assert_eq!(p.blocked.len(), 2);

    // Colisión de nombres detectada por el escáner.
    let p = plan(&tw, &MassDeleteGuard::default(), &st, &[(rp("y"), BlockReason::NameCollision)], &[]);
    assert!(p.blocked.iter().any(|(path, r)| path == &rp("y") && *r == BlockReason::NameCollision));
}

#[test]
fn detecta_renombrados() {
    let tw = Rules { mode: Mode::TwoWay, delete_policy: DeletePolicy::MoveToVersions };
    let base = bases()[1].1.clone(); // tamaño 10, fecha 100, inodos A=1, B=2
    let v0 = variants(true)[1].1.clone();
    let mut st = BTreeMap::new();
    // En A: "viejo" desaparece y "carpeta/nuevo" aparece con el mismo tamaño y fecha.
    st.insert(rp("viejo"), PathState { base: base.clone(), a: None, b: v0.clone() });
    st.insert(rp("carpeta"), PathState { base: None, a: Some(Meta::dir()), b: None });
    st.insert(rp("carpeta/nuevo"), PathState { base: None, a: v0.clone(), b: None });
    let mut ida = BTreeMap::new();
    ida.insert(rp("carpeta/nuevo"), 1u64);
    let idb = BTreeMap::new();
    let r = detect_renames(Mode::TwoWay, &st, [&ida, &idb]);
    assert_eq!(r, vec![Rename { from: rp("viejo"), to: rp("carpeta/nuevo"), side: Side::A, verify_hash: false }]);

    // Sin inodo coincidente hay que verificar con hash.
    ida.insert(rp("carpeta/nuevo"), 99);
    assert!(detect_renames(Mode::TwoWay, &st, [&ida, &idb])[0].verify_hash);

    // El plan crea la carpeta y renombra en B, sin borrar ni copiar.
    let p = plan(&tw, &MassDeleteGuard::default(), &st, &[], &r);
    let ds: Vec<_> = p.actions.iter().map(|a| (a.path.as_str(), a.decision.clone())).collect();
    assert_eq!(
        ds,
        vec![
            ("carpeta", Decision::MakeDir { on: Side::B }),
            ("carpeta/nuevo", Decision::MoveFrom { on: Side::B, from: rp("viejo") }),
        ]
    );
    assert_eq!(p.file_deletes, 0);

    // Si B modificó el antiguo, no es un renombrado.
    let v2 = variants(true)[4].1.clone();
    st.insert(rp("viejo"), PathState { base: base.clone(), a: None, b: v2 });
    assert!(detect_renames(Mode::TwoWay, &st, [&ida, &idb]).is_empty());

    // Dos candidatos iguales sin inodos que los distingan: nada.
    st.insert(rp("viejo"), PathState { base: base.clone(), a: None, b: v0.clone() });
    st.insert(rp("otro-nuevo"), PathState { base: None, a: v0.clone(), b: None });
    let ida2 = BTreeMap::new();
    assert!(detect_renames(Mode::TwoWay, &st, [&ida2, &idb]).is_empty());

    // Unidireccional: los renombrados en B no cuentan.
    let mut st = BTreeMap::new();
    st.insert(rp("viejo"), PathState { base: base.clone(), a: v0.clone(), b: None });
    st.insert(rp("nuevo"), PathState { base: None, a: None, b: v0.clone() });
    assert!(detect_renames(Mode::OneWay, &st, [&ida2, &idb]).is_empty());
}

    #[test]
    fn sin_historial_basta_tamano_y_fecha() {
        let r1 = Rules { mode: Mode::OneWay, delete_policy: DeletePolicy::MoveToVersions };
        let r2 = Rules { mode: Mode::TwoWay, delete_policy: DeletePolicy::MoveToVersions };
        let s = 1_000_000_000i64;
        let a = Meta::file(10, 100 * s + 300_000_000);
        // HFS+ redondea al segundo; dentro del margen: iguales sin leerlos.
        assert_eq!(decide(&r1, None, Some(&a), Some(&Meta::file(10, 100 * s))), Decision::AdoptBoth);
        assert_eq!(decide(&r1, None, Some(&a), Some(&Meta::file(10, 102 * s))), Decision::AdoptBoth);
        // Fuera del margen o con otro tamaño: como siempre (hash o copia).
        assert_ne!(decide(&r1, None, Some(&a), Some(&Meta::file(10, 103 * s))), Decision::AdoptBoth);
        assert_ne!(decide(&r1, None, Some(&a), Some(&Meta::file(11, 100 * s))), Decision::AdoptBoth);
        // En ambos sentidos se compara el contenido.
        assert_eq!(decide(&r2, None, Some(&a), Some(&Meta::file(10, 100 * s))), Decision::NeedHashes);
        // Con historial no se relaja: los dos cambiaron y hace falta el hash.
        let base = BaseEntry {
            kind: Kind::File,
            size: 10,
            hash: None,
            a_mtime_ns: 50 * s,
            b_mtime_ns: 50 * s,
            a_file_id: None,
            b_file_id: None,
        };
        assert_eq!(decide(&r2, Some(&base), Some(&a), Some(&Meta::file(10, 100 * s))), Decision::NeedHashes);
    }
