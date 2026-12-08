//! Pruebas por propiedades: secuencias aleatorias de cambios del usuario en
//! ambos lados, intercaladas con sincronizaciones.
//!
//! Propiedades:
//! 1. Ningún contenido presente antes de sincronizar se pierde: sigue en A,
//!    en B o en la zona de versiones.
//! 2. En unidireccional, sincronizar nunca modifica A.
//! 3. Tras una sincronización final sin cambios, ambos lados convergen.

mod common;

use common::*;
use hs_core::{DeletePolicy, Mode};
use hs_exec::{CycleOptions, Outcome};
use proptest::prelude::*;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

const FILES: [&str; 5] = ["a.txt", "b.txt", "d/c.txt", "d/e.txt", "d/f/g.txt"];

#[derive(Clone, Debug)]
enum Op {
    Write { b_side: bool, file: usize },
    Delete { b_side: bool, file: usize },
    RemoveTree { b_side: bool },
    Rename { b_side: bool, from: usize, to: usize },
    Sync,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => (any::<bool>(), 0..FILES.len()).prop_map(|(b_side, file)| Op::Write { b_side, file }),
        2 => (any::<bool>(), 0..FILES.len()).prop_map(|(b_side, file)| Op::Delete { b_side, file }),
        1 => any::<bool>().prop_map(|b_side| Op::RemoveTree { b_side }),
        2 => (any::<bool>(), 0..FILES.len(), 0..FILES.len()).prop_map(|(b_side, from, to)| Op::Rename { b_side, from, to }),
        3 => Just(Op::Sync),
    ]
}

fn everything(e: &Env) -> BTreeSet<Vec<u8>> {
    all_contents(&e.a).union(&all_contents(&e.b)).cloned().collect()
}

fn visible(e: &Env) -> BTreeSet<Vec<u8>> {
    visible_contents(&e.a).union(&visible_contents(&e.b)).cloned().collect()
}

fn apply_user(root: &Path, op: &Op, n: &mut u32) {
    match *op {
        Op::Write { file, .. } => {
            *n += 1;
            write(root, FILES[file], format!("contenido {n} de {}", FILES[file]).as_bytes());
        }
        Op::Delete { file, .. } => {
            let _ = fs::remove_file(root.join(FILES[file]));
        }
        Op::RemoveTree { .. } => {
            let _ = fs::remove_dir_all(root.join("d"));
        }
        Op::Rename { from, to, .. } => {
            let (f, t) = (root.join(FILES[from]), root.join(FILES[to]));
            if from != to && f.is_file() && !t.exists() {
                fs::create_dir_all(t.parent().unwrap()).unwrap();
                fs::rename(f, t).unwrap();
            }
        }
        Op::Sync => {}
    }
}

fn check_no_loss(e: &Env, before: &BTreeSet<Vec<u8>>, ctx: &str) {
    let after = everything(e);
    for c in before {
        assert!(after.contains(c), "{ctx}: se perdió {:?}", String::from_utf8_lossy(c));
    }
}

fn config() -> ProptestConfig {
    let cases = std::env::var("HOMESYNC_PROPTEST_CASES").ok().and_then(|s| s.parse().ok()).unwrap_or(48);
    ProptestConfig { cases, ..ProptestConfig::default() }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn bidireccional_sin_perdidas_y_converge(ops in prop::collection::vec(op(), 1..40)) {
        let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
        let mut n = 0;
        for (i, o) in ops.iter().enumerate() {
            match o {
                Op::Sync => {
                    let before = visible(&e);
                    let r = e.sync();
                    prop_assert!(r.errors.is_empty(), "paso {i}: errores {:?}", r.errors);
                    check_no_loss(&e, &before, &format!("paso {i}"));
                }
                Op::Write { b_side, .. } | Op::Delete { b_side, .. } | Op::RemoveTree { b_side } | Op::Rename { b_side, .. } => {
                    let root = if *b_side { e.b.clone() } else { e.a.clone() };
                    apply_user(&root, o, &mut n);
                }
            }
        }
        let before = visible(&e);
        let r = e.sync_with(&CycleOptions { allow_mass_delete: true, ..Default::default() }).unwrap();
        prop_assert!(matches!(r.outcome, Outcome::Completed), "{:?}", r.outcome);
        prop_assert!(r.errors.is_empty(), "{:?}", r.errors);
        e.sync_with(&CycleOptions { allow_mass_delete: true, ..Default::default() }).unwrap();
        check_no_loss(&e, &before, "final");
        prop_assert_eq!(tree(&e.a), tree(&e.b));
        let p = e.sync_with(&CycleOptions { dry_run: true, allow_mass_delete: true, ..Default::default() }).unwrap();
        prop_assert!(p.planned.is_empty(), "quedan acciones: {:?}", p.planned);
    }

    #[test]
    fn unidireccional_origen_intocable_y_sin_perdidas(ops in prop::collection::vec(op(), 1..40)) {
        let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
        let mut n = 0;
        for (i, o) in ops.iter().enumerate() {
            match o {
                Op::Sync => {
                    let a_before = tree(&e.a);
                    let before = visible(&e);
                    let r = e.sync();
                    prop_assert!(r.errors.is_empty(), "paso {i}: errores {:?}", r.errors);
                    prop_assert_eq!(&tree(&e.a), &a_before, "paso {}: el origen cambió", i);
                    check_no_loss(&e, &before, &format!("paso {i}"));
                }
                Op::Write { b_side, .. } | Op::Delete { b_side, .. } | Op::RemoveTree { b_side } | Op::Rename { b_side, .. } => {
                    let root = if *b_side { e.b.clone() } else { e.a.clone() };
                    apply_user(&root, o, &mut n);
                }
            }
        }
        let a_before = tree(&e.a);
        let before = visible(&e);
        let r = e.sync_with(&CycleOptions { allow_mass_delete: true, ..Default::default() }).unwrap();
        prop_assert!(r.errors.is_empty(), "{:?}", r.errors);
        prop_assert_eq!(&tree(&e.a), &a_before);
        check_no_loss(&e, &before, "final");
        // Todo lo del origen está en el destino con el mismo contenido.
        let tb = tree(&e.b);
        for (k, v) in tree(&e.a) {
            prop_assert_eq!(tb.get(&k), Some(&v), "{} no llegó al destino", k);
        }
    }
}
