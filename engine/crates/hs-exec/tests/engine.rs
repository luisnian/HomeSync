//! Pruebas de integración del motor sobre carpetas reales.

mod common;

use common::*;
use hs_core::{DeletePolicy, Mode};
use hs_exec::{CycleOptions, Hooks, Outcome};
use std::cell::Cell;
use std::fs;

#[test]
fn unidireccional_basico_y_origen_intocable() {
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    write(&e.a, "nota.txt", b"hola");
    write(&e.a, "Fotos/2026/a.jpg", &vec![1u8; 200_000]);
    write(&e.a, "Fotos/.DS_Store", b"basura");
    write(&e.b, "solo-en-nas.txt", b"no es mio");
    let antes = tree(&e.a);

    let r = e.sync();
    assert_eq!(r.outcome, Outcome::Completed);
    assert_eq!(r.counts.copied, 2);
    assert_eq!(read(&e.b, "Fotos/2026/a.jpg").unwrap().len(), 200_000);
    assert!(read(&e.b, "Fotos/.DS_Store").is_none(), "exclusión respetada");
    assert_eq!(read(&e.b, "solo-en-nas.txt").unwrap(), b"no es mio", "lo que nunca se sincronizó no se toca");
    assert_eq!(tree(&e.a), antes, "el origen no cambia");
    assert!(!e.a.join(".homesync").exists(), "ni siquiera recibe carpeta interna");

    // Segundo ciclo: nada que hacer.
    let r = e.plan();
    assert!(r.planned.is_empty(), "{:?}", r.planned);

    // Modificar y borrar en el origen.
    write(&e.a, "nota.txt", b"hola de nuevo");
    fs::remove_file(e.a.join("Fotos/2026/a.jpg")).unwrap();
    let r = e.sync();
    assert_eq!((r.counts.copied, r.counts.deleted), (1, 1));
    assert_eq!(read(&e.b, "nota.txt").unwrap(), b"hola de nuevo");
    assert!(read(&e.b, "Fotos/2026/a.jpg").is_none());
    let todo = all_contents(&e.b);
    assert!(todo.contains(b"hola".as_slice()), "la versión anterior se guardó");
    assert!(todo.contains(&vec![1u8; 200_000]), "lo eliminado se guardó en versiones");
    assert_eq!(e.store.versions(&e.task.id).unwrap().len(), 2);
}

#[test]
fn unidireccional_destino_editado() {
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    write(&e.a, "x.txt", b"original");
    write(&e.a, "y.txt", b"y");
    e.sync();
    // Alguien edita el destino: se restaura desde el origen y la edición va a versiones.
    write(&e.b, "x.txt", b"editado en el NAS");
    // Alguien edita el destino de un archivo que luego se borra en el origen: se conserva.
    write(&e.b, "y.txt", b"y editado");
    fs::remove_file(e.a.join("y.txt")).unwrap();
    e.sync();
    assert_eq!(read(&e.b, "x.txt").unwrap(), b"original");
    assert!(all_contents(&e.b).contains(b"editado en el NAS".as_slice()));
    assert_eq!(read(&e.b, "y.txt").unwrap(), b"y editado");
}

#[test]
fn bidireccional_propaga_en_ambos_sentidos() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    write(&e.a, "desde-a.txt", b"A");
    write(&e.b, "desde-b/f.txt", b"B");
    e.sync();
    assert_eq!(tree(&e.a), tree(&e.b));

    write(&e.b, "desde-a.txt", b"A editado en B");
    fs::remove_file(e.a.join("desde-b/f.txt")).unwrap();
    fs::remove_dir(e.a.join("desde-b")).unwrap();
    let r = e.sync();
    assert_eq!((r.counts.copied, r.counts.deleted, r.counts.dirs_removed), (1, 1, 1));
    assert_eq!(tree(&e.a), tree(&e.b));
    assert_eq!(read(&e.a, "desde-a.txt").unwrap(), b"A editado en B");
    assert!(all_contents(&e.b).contains(b"B".as_slice()));
    assert!(e.plan().planned.is_empty());
}

#[test]
fn bidireccional_mismo_contenido_no_copia() {
    let mut e = Env::with(Mode::TwoWay, DeletePolicy::MoveToVersions, |d| {
        write(&d.join("MacBook"), "igual.txt", b"mismo contenido");
        write(&d.join("NAS"), "igual.txt", b"mismo contenido");
    });
    let r = e.sync();
    assert_eq!((r.counts.copied, r.counts.adopted, r.counts.conflicts), (0, 1, 0));
}

#[test]
fn conflicto_conserva_ambas_versiones() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    write(&e.a, "doc.txt", b"base");
    e.sync();
    write(&e.a, "doc.txt", b"version del MacBook");
    write(&e.b, "doc.txt", b"version del NAS, mas reciente");
    let r = e.sync();
    assert_eq!(r.counts.conflicts, 1);
    assert_eq!(tree(&e.a), tree(&e.b));
    let t = tree(&e.a);
    assert_eq!(t["doc.txt"].as_deref().unwrap(), b"version del NAS, mas reciente");
    let copia = t.keys().find(|k| k.starts_with("doc (conflicto MacBook ")).expect("copia de conflicto");
    assert!(copia.ends_with(".txt"));
    assert_eq!(t[copia].as_deref().unwrap(), b"version del MacBook");
    assert_eq!(e.store.conflicts(&e.task.id).unwrap().len(), 1);
    assert!(e.plan().planned.is_empty());
}

#[test]
fn borrado_contra_modificacion_conserva_la_modificacion() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    write(&e.a, "f.txt", b"v1");
    write(&e.a, "otro.txt", b"otro");
    e.sync();
    fs::remove_file(e.a.join("f.txt")).unwrap();
    write(&e.b, "f.txt", b"v2 editada");
    e.sync();
    assert_eq!(read(&e.a, "f.txt").unwrap(), b"v2 editada");
}

#[test]
fn volumen_desmontado_no_es_borrado() {
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    write(&e.a, "f.txt", b"dato");
    e.sync();
    // Simula un disco desmontado: la carpeta destino existe pero vacía, sin marcador.
    let nas_real = e.dir.path().join("nas-real");
    fs::rename(&e.b, &nas_real).unwrap();
    fs::create_dir(&e.b).unwrap();
    let r = e.sync();
    assert!(matches!(r.outcome, Outcome::Unavailable(_)), "{:?}", r.outcome);
    assert!(tree(&e.b).is_empty(), "no se escribió nada en el punto de montaje vacío");

    // Origen que desaparece por completo.
    fs::remove_dir(&e.b).unwrap();
    fs::rename(&nas_real, &e.b).unwrap();
    let a_real = e.dir.path().join("a-real");
    fs::rename(&e.a, &a_real).unwrap();
    let r = e.sync();
    assert!(matches!(r.outcome, Outcome::Unavailable(_)));
    // Origen presente pero vacío (p. ej. punto de montaje sin disco).
    fs::create_dir(&e.a).unwrap();
    let r = e.sync();
    assert!(matches!(r.outcome, Outcome::Unavailable(_)), "{:?}", r.outcome);
    assert_eq!(read(&e.b, "f.txt").unwrap(), b"dato", "nada se propagó");
}

#[test]
fn guarda_de_borrado_masivo() {
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    for i in 0..40 {
        write(&e.a, &format!("f{i:02}.txt"), format!("contenido {i}").as_bytes());
    }
    write(&e.a, "queda.txt", b"queda");
    e.sync();
    for i in 0..40 {
        fs::remove_file(e.a.join(format!("f{i:02}.txt"))).unwrap();
    }
    let r = e.sync();
    assert!(matches!(r.outcome, Outcome::GuardTripped { deletes: 40, total: 41 }), "{:?}", r.outcome);
    assert_eq!(tree(&e.b).len(), 41, "no se borró nada");
    let r = e.sync_with(&CycleOptions { allow_mass_delete: true, ..Default::default() }).unwrap();
    assert_eq!(r.counts.deleted, 40);
    assert_eq!(all_contents(&e.b).len(), 41, "todo sigue en versiones");
}

#[test]
fn borrado_definitivo_y_no_propagar() {
    let mut e = Env::new(Mode::OneWay, DeletePolicy::Permanent);
    write(&e.a, "f.txt", b"x");
    write(&e.a, "otro.txt", b"otro");
    e.sync();
    fs::remove_file(e.a.join("f.txt")).unwrap();
    e.sync();
    assert!(read(&e.b, "f.txt").is_none());
    assert!(e.store.versions(&e.task.id).unwrap().is_empty());

    let mut e = Env::new(Mode::OneWay, DeletePolicy::Keep);
    write(&e.a, "f.txt", b"x");
    write(&e.a, "otro.txt", b"otro");
    e.sync();
    fs::remove_file(e.a.join("f.txt")).unwrap();
    e.sync();
    assert_eq!(read(&e.b, "f.txt").unwrap(), b"x");
    assert!(e.plan().planned.is_empty(), "queda como archivo solo del destino");
}

#[cfg(unix)]
#[test]
fn no_escribe_fuera_por_enlaces() {
    let fuera = tempfile::tempdir().unwrap();
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    std::os::unix::fs::symlink(fuera.path(), e.b.join("x")).unwrap();
    write(&e.a, "x/f.txt", b"no debe salir");
    let r = e.sync();
    assert!(fs::read_dir(fuera.path()).unwrap().next().is_none(), "nada fuera de la raíz");
    assert!(r.counts.copied == 0);
}

#[test]
fn cambio_durante_la_sincronizacion_se_reintenta() {
    // El archivo cambia entre el escaneo y la copia: se salta y el siguiente ciclo lo copia.
    struct Tocar(std::path::PathBuf);
    impl Hooks for Tocar {
        fn before_execute(&self) {
            write(&self.0, "f.txt", b"dos, distinto");
        }
    }
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    write(&e.a, "f.txt", b"uno");
    let hook = Tocar(e.a.clone());
    let r = e.sync_with(&CycleOptions { hooks: Some(&hook), ..Default::default() }).unwrap();
    assert_eq!((r.counts.copied, r.counts.skipped_changed), (0, 1));
    assert!(read(&e.b, "f.txt").is_none(), "no se copió una versión obsoleta");
    let r = e.sync();
    assert_eq!(r.counts.copied, 1);
    assert_eq!(read(&e.b, "f.txt").unwrap(), b"dos, distinto");
}

/// Simula una caída en un punto concreto (solo la primera vez).
struct CrashAt {
    kind: &'static str,
    phase: &'static str,
    fired: Cell<bool>,
}

impl Hooks for CrashAt {
    fn crash_after(&self, kind: &str, phase: &str) -> bool {
        if !self.fired.get() && kind == self.kind && phase == self.phase {
            self.fired.set(true);
            return true;
        }
        false
    }
}

#[test]
fn recuperacion_tras_caidas_en_cada_fase() {
    let points = [
        ("copy", "staged"),
        ("copy", "staged-recorded"),
        ("copy", "versioning"),
        ("copy", "old_versioned"),
        ("copy", "committed"),
        ("delete", "before-move"),
        ("delete", "moved"),
        ("conflict", "renamed"),
        ("rename", "before"),
        ("rename", "done"),
    ];
    for (kind, phase) in points {
        let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
        write(&e.a, "mod.txt", b"mod v1");
        write(&e.a, "del.txt", b"se borrara");
        write(&e.a, "conf.txt", b"conf base");
        write(&e.a, "ren.txt", b"se renombrara");
        for i in 0..12 {
            write(&e.a, &format!("relleno{i}.txt"), format!("r{i}").as_bytes());
        }
        e.sync();
        write(&e.a, "mod.txt", b"mod v2 desde A");
        fs::remove_file(e.a.join("del.txt")).unwrap();
        write(&e.a, "conf.txt", b"conf de A");
        write(&e.b, "conf.txt", b"conf de B, la mas reciente");
        write(&e.b, "nuevo.txt", b"nuevo en B");
        fs::create_dir(e.a.join("movidos")).unwrap();
        fs::rename(e.a.join("ren.txt"), e.a.join("movidos/renombrado.txt")).unwrap();
        let antes: Vec<Vec<u8>> = all_contents(&e.a).union(&all_contents(&e.b)).cloned().collect();

        let crash = CrashAt { kind, phase, fired: Cell::new(false) };
        let r = e.sync_with(&CycleOptions { hooks: Some(&crash), ..Default::default() });
        assert!(crash.fired.get(), "{kind}/{phase}: el punto de caída no se alcanzó");
        assert!(matches!(r, Err(hs_exec::ExecError::SimulatedCrash)));

        // Tras la caída, dos ciclos normales deben dejarlo todo coherente.
        let r1 = e.sync();
        assert_eq!(r1.outcome, Outcome::Completed, "{kind}/{phase}");
        e.sync();
        assert_eq!(tree(&e.a), tree(&e.b), "{kind}/{phase}: los lados no convergen");
        assert!(e.plan().planned.is_empty(), "{kind}/{phase}: quedan acciones pendientes");
        assert_eq!(e.store.count_ops(&e.task.id, "running").unwrap(), 0, "{kind}/{phase}");
        let despues = all_contents(&e.a).union(&all_contents(&e.b)).cloned().collect::<std::collections::BTreeSet<_>>();
        for c in &antes {
            assert!(despues.contains(c), "{kind}/{phase}: se perdió {:?}", String::from_utf8_lossy(c));
        }
        assert!(read(&e.a, "del.txt").is_none() && read(&e.b, "del.txt").is_none(), "{kind}/{phase}");
        assert_eq!(read(&e.a, "mod.txt").unwrap(), b"mod v2 desde A", "{kind}/{phase}");
    }
}

#[test]
fn dos_procesos_no_sincronizan_a_la_vez() {
    let e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(e.b.join(".homesync/lock")).unwrap();
    lock.lock().unwrap();
    let mut e = e;
    let r = e.sync();
    assert_eq!(r.outcome, Outcome::Busy);
}

#[test]
fn simulacion_no_escribe_nada() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    write(&e.a, "a.txt", b"a");
    write(&e.b, "b.txt", b"b");
    let (ta, tb) = (tree(&e.a), tree(&e.b));
    let r = e.plan();
    assert_eq!(r.outcome, Outcome::DryRun);
    assert_eq!(r.planned.len(), 2);
    assert_eq!((tree(&e.a), tree(&e.b)), (ta, tb));
    assert!(e.store.load_base(&e.task.id).unwrap().is_empty());
}

#[test]
fn vaciar_un_lado_requiere_confirmacion() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    write(&e.a, "unico.txt", b"unico");
    e.sync();
    fs::remove_file(e.a.join("unico.txt")).unwrap();
    let r = e.sync();
    assert!(matches!(r.outcome, Outcome::Unavailable(_)), "{:?}", r.outcome);
    assert!(read(&e.b, "unico.txt").is_some());
    let r = e.sync_with(&CycleOptions { allow_mass_delete: true, ..Default::default() }).unwrap();
    assert_eq!(r.counts.deleted, 1);
    assert!(all_contents(&e.b).contains(b"unico".as_slice()));
}

#[test]
fn nombres_unicode_en_otra_normalizacion() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    // Carpeta en NFD en A (como las crea HFS+); el archivo nuevo en B va dentro de ella.
    write(&e.a, "cafe\u{301}/menu.txt", b"menu");
    e.sync();
    write(&e.b, "café/postre.txt", b"postre");
    e.sync();
    assert_eq!(read(&e.a, "cafe\u{301}/postre.txt").unwrap(), b"postre");
    assert!(e.plan().planned.is_empty());
}

#[test]
fn renombrar_carpeta_no_copia_ni_borra() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    for i in 0..30 {
        write(&e.a, &format!("Viaje/foto{i:02}.jpg"), format!("foto {i}").repeat(100).as_bytes());
    }
    write(&e.a, "otra.txt", b"otra");
    e.sync();
    fs::rename(e.a.join("Viaje"), e.a.join("Viaje Islandia 2026")).unwrap();
    let r = e.sync();
    assert_eq!(r.outcome, Outcome::Completed);
    assert_eq!((r.counts.renamed, r.counts.copied, r.counts.deleted, r.counts.dirs_removed), (30, 0, 0, 1));
    assert_eq!(tree(&e.a), tree(&e.b));
    assert!(e.store.versions(&e.task.id).unwrap().is_empty(), "nada pasó por versiones");
    assert!(e.plan().planned.is_empty());

    // También desde B y moviendo entre carpetas.
    fs::create_dir(e.b.join("Archivo")).unwrap();
    fs::rename(e.b.join("otra.txt"), e.b.join("Archivo/otra.txt")).unwrap();
    let r = e.sync();
    assert_eq!((r.counts.renamed, r.counts.copied), (1, 0));
    assert_eq!(read(&e.a, "Archivo/otra.txt").unwrap(), b"otra");
    assert_eq!(tree(&e.a), tree(&e.b));
}

#[test]
fn renombrar_en_unidireccional() {
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    write(&e.a, "a.txt", b"a");
    write(&e.a, "b.txt", b"b");
    e.sync();
    fs::rename(e.a.join("a.txt"), e.a.join("a-renombrado.txt")).unwrap();
    let r = e.sync();
    assert_eq!((r.counts.renamed, r.counts.copied, r.counts.deleted), (1, 0, 0));
    assert_eq!(read(&e.b, "a-renombrado.txt").unwrap(), b"a");
    assert!(read(&e.b, "a.txt").is_none());
}

#[test]
fn renombrar_y_modificar_no_es_renombrado() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    write(&e.a, "a.txt", b"contenido");
    write(&e.a, "b.txt", b"b");
    e.sync();
    fs::rename(e.a.join("a.txt"), e.a.join("c.txt")).unwrap();
    write(&e.a, "c.txt", b"contenido cambiado");
    let r = e.sync();
    assert_eq!((r.counts.renamed, r.counts.copied, r.counts.deleted), (0, 1, 1));
    assert_eq!(tree(&e.a), tree(&e.b));
    assert!(all_contents(&e.b).contains(b"contenido".as_slice()), "el antiguo queda en versiones");
}

#[test]
fn renombrado_por_copia_se_confirma_con_hash() {
    // Algunas apps "mueven" copiando y borrando: el inodo cambia pero el contenido y la fecha no.
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    write(&e.a, "a.txt", b"mismo contenido");
    write(&e.a, "b.txt", b"b");
    e.sync();
    let md = fs::metadata(e.a.join("a.txt")).unwrap();
    fs::copy(e.a.join("a.txt"), e.a.join("movido.txt")).unwrap();
    fs::OpenOptions::new().write(true).open(e.a.join("movido.txt")).unwrap().set_modified(md.modified().unwrap()).unwrap();
    fs::remove_file(e.a.join("a.txt")).unwrap();
    let r = e.sync();
    assert_eq!((r.counts.renamed, r.counts.copied), (1, 0));
    assert_eq!(tree(&e.a), tree(&e.b));
}

fn take_store(e: &mut Env) -> hs_store::Store {
    std::mem::replace(&mut e.store, hs_store::Store::open_in_memory().unwrap())
}

#[test]
fn ciclo_bloqueado_se_detecta_y_se_recupera() {
    use hs_exec::{CycleWorker, OwnedOptions, Poll};
    use std::time::Duration;
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    for i in 0..5 {
        write(&e.a, &format!("f{i}.txt"), format!("dato {i}").as_bytes());
    }
    // Simula un recurso que deja de responder 1,5 s justo antes de ejecutar.
    let store = take_store(&mut e);
    let mut w = CycleWorker::spawn_with(
        store,
        e.task.clone(),
        OwnedOptions::default(),
        Some(Box::new(|| std::thread::sleep(Duration::from_millis(1500)))),
    );
    let mut stalled = false;
    let finished = loop {
        match w.poll(Duration::from_millis(100), Duration::from_millis(400)) {
            Poll::Stalled => stalled = true,
            Poll::Finished(f) => break f,
            Poll::Running | Poll::StillStalled => {}
        }
    };
    assert!(stalled, "el bloqueo debía detectarse");
    let (store, r) = *finished;
    assert!(matches!(r, Err(hs_exec::ExecError::Cancelled)), "al volver, el ciclo se detiene");
    assert!(tree(&e.b).is_empty(), "no siguió con un plan obsoleto");
    e.store = store;
    // El siguiente ciclo lo hace todo con normalidad.
    let r = e.sync();
    assert_eq!(r.counts.copied, 5);
    assert_eq!(tree(&e.a), tree(&e.b));
}

#[test]
fn ciclo_supervisado_normal() {
    use hs_exec::{run_supervised, OwnedOptions, Supervised};
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    write(&e.a, "x.txt", b"x");
    let store = take_store(&mut e);
    match run_supervised(store, e.task.clone(), OwnedOptions::default(), std::time::Duration::from_secs(30)) {
        Supervised::Done(f) => {
            let (store, r) = *f;
            assert_eq!(r.unwrap().counts.copied, 1);
            e.store = store;
        }
        Supervised::Stalled(_) => panic!("no debía bloquearse"),
    }
    assert_eq!(read(&e.b, "x.txt").unwrap(), b"x");
}

#[test]
fn cancelar_a_mitad_de_copia_grande() {
    use hs_core::Progress;
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    write(&e.a, "grande.bin", &vec![9u8; 8 << 20]);
    write(&e.a, "otro.txt", b"otro");
    // Se cancela tras unos pocos pasos: la copia se interrumpe a medias.
    struct Cancelar<'a>(&'a Progress);
    impl Hooks for Cancelar<'_> {
        fn before_execute(&self) {
            self.0.cancel();
        }
    }
    let p = Progress::new();
    let hook = Cancelar(&p);
    let r = e.sync_with(&CycleOptions { hooks: Some(&hook), progress: Some(&p), ..Default::default() });
    assert!(matches!(r, Err(hs_exec::ExecError::Cancelled)));
    assert!(read(&e.b, "grande.bin").is_none(), "nunca un archivo a medias en su sitio");
    let r = e.sync();
    assert_eq!(r.counts.copied, 2);
    assert_eq!(read(&e.b, "grande.bin").unwrap().len(), 8 << 20);
    let tmp = e.b.join(".homesync/tmp");
    assert!(!tmp.exists() || fs::read_dir(tmp).unwrap().next().is_none(), "sin temporales huérfanos");
}

#[test]
fn catalogo_abierto_espera_a_que_se_cierre() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    write(&e.a, "Lightroom/Catalogo.lrcat", b"catalogo v1");
    write(&e.a, "Lightroom/otro.txt", b"otro");
    e.sync();
    // Lightroom abierto: el catálogo cambia y aparecen su bloqueo y su diario.
    write(&e.a, "Lightroom/Catalogo.lrcat", b"catalogo v2 a medio escribir");
    write(&e.a, "Lightroom/Catalogo.lrcat.lock", b"");
    write(&e.a, "Lightroom/Catalogo.lrcat-wal", b"wal");
    let r = e.sync();
    assert_eq!(r.counts.copied, 0, "no se copia mientras está abierto");
    assert!(r.blocked.iter().any(|(p, _)| p.as_str() == "Lightroom/Catalogo.lrcat"));
    assert_eq!(read(&e.b, "Lightroom/Catalogo.lrcat").unwrap(), b"catalogo v1");
    assert!(read(&e.b, "Lightroom/Catalogo.lrcat.lock").is_none());
    // Al cerrarse Lightroom desaparecen el bloqueo y el diario.
    fs::remove_file(e.a.join("Lightroom/Catalogo.lrcat.lock")).unwrap();
    fs::remove_file(e.a.join("Lightroom/Catalogo.lrcat-wal")).unwrap();
    write(&e.a, "Lightroom/Catalogo.lrcat", b"catalogo v2 completo");
    let r = e.sync();
    assert_eq!(r.counts.copied, 1);
    assert_eq!(read(&e.b, "Lightroom/Catalogo.lrcat").unwrap(), b"catalogo v2 completo");
}

#[test]
fn verificacion_completa() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    write(&e.a, "cafe\u{301}/menu\u{301}.txt", b"menu");
    write(&e.a, "x.txt", b"12345");
    e.sync();
    // B con el nombre en NFC: para macOS es el mismo archivo.
    let r = hs_exec::verify(&e.task, None).unwrap();
    assert!(r.identical(), "{r:?}");
    assert_eq!((r.files, r.dirs), (2, 1));
    // Mismo tamaño, otro contenido: la verificación lo detecta.
    fs::write(e.b.join("x.txt"), b"54321").unwrap();
    let r = hs_exec::verify(&e.task, None).unwrap();
    assert_eq!(r.differ.len(), 1);
    fs::write(e.b.join("solo.txt"), b"s").unwrap();
    assert_eq!(hs_exec::verify(&e.task, None).unwrap().only_b.len(), 1);
}

fn crear_conflicto(e: &mut Env) -> i64 {
    write(&e.a, "doc.txt", b"base");
    write(&e.a, "otro.txt", b"otro");
    e.sync();
    write(&e.a, "doc.txt", b"version MacBook");
    write(&e.b, "doc.txt", b"version NAS, mas reciente");
    e.sync();
    let c = e.store.conflicts(&e.task.id).unwrap();
    assert_eq!(c.len(), 1);
    c[0].id
}

fn sin_copias_de_conflicto(root: &std::path::Path) -> bool {
    !tree(root).keys().any(|k| k.contains("conflicto"))
}

#[test]
fn resolver_conflicto_quedandose_con_la_reciente() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    let id = crear_conflicto(&mut e);
    hs_exec::resolve_conflict(&mut e.store, &e.task, id, hs_exec::Keep::Original).unwrap();
    e.sync();
    assert_eq!(tree(&e.a), tree(&e.b));
    assert!(sin_copias_de_conflicto(&e.a));
    assert_eq!(read(&e.a, "doc.txt").unwrap(), b"version NAS, mas reciente");
    assert!(all_contents(&e.a).contains(b"version MacBook".as_slice()), "la descartada queda en versiones");
    assert!(e.store.conflicts(&e.task.id).unwrap().is_empty());
}

#[test]
fn resolver_conflicto_quedandose_con_la_copia() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    let id = crear_conflicto(&mut e);
    hs_exec::resolve_conflict(&mut e.store, &e.task, id, hs_exec::Keep::ConflictCopy).unwrap();
    e.sync();
    assert_eq!(tree(&e.a), tree(&e.b));
    assert!(sin_copias_de_conflicto(&e.a) && sin_copias_de_conflicto(&e.b));
    assert_eq!(read(&e.b, "doc.txt").unwrap(), b"version MacBook");
    let todo: std::collections::BTreeSet<_> = all_contents(&e.a).union(&all_contents(&e.b)).cloned().collect();
    assert!(todo.contains(b"version NAS, mas reciente".as_slice()), "la descartada queda en versiones");
    assert!(e.plan().planned.is_empty());
}

#[test]
fn resolver_conflicto_conservando_ambas() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    let id = crear_conflicto(&mut e);
    let antes = tree(&e.a);
    hs_exec::resolve_conflict(&mut e.store, &e.task, id, hs_exec::Keep::Both).unwrap();
    assert_eq!(tree(&e.a), antes);
    assert!(e.store.conflicts(&e.task.id).unwrap().is_empty());
}

#[test]
fn restaurar_una_version() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    write(&e.a, "f.txt", b"valioso");
    write(&e.a, "g.txt", b"g");
    e.sync();
    fs::remove_file(e.a.join("f.txt")).unwrap();
    e.sync();
    assert!(read(&e.b, "f.txt").is_none());
    let v = e.store.versions(&e.task.id).unwrap();
    assert_eq!(v.len(), 1);
    let p = hs_exec::restore_version(&mut e.store, &e.task, v[0].id).unwrap();
    assert_eq!(p.as_str(), "f.txt");
    e.sync();
    assert_eq!(read(&e.a, "f.txt").unwrap(), b"valioso");
    assert_eq!(read(&e.b, "f.txt").unwrap(), b"valioso");
    assert!(e.store.versions(&e.task.id).unwrap().is_empty());
}

#[test]
fn retirar_una_tarea_no_toca_archivos() {
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    write(&e.a, "f.txt", b"f");
    e.sync();
    let (ta, tb) = (tree(&e.a), tree(&e.b));
    hs_exec::remove_task(&mut e.store, &e.task).unwrap();
    assert!(e.store.tasks().unwrap().is_empty());
    assert!(hs_volumes::read_marker(&e.a).unwrap().is_none());
    assert_eq!((tree(&e.a), tree(&e.b)), (ta, tb));
}

#[test]
fn guarda_confirmar_solo_lo_revisado_y_descartar() {
    // Confirmar vale para lo que se revisó: si hay más eliminaciones, se retiene otra vez.
    let mut e = Env::new(Mode::TwoWay, DeletePolicy::MoveToVersions);
    for i in 0..40 {
        write(&e.a, &format!("d/f{i:02}.txt"), format!("archivo {i}").as_bytes());
    }
    write(&e.a, "otro.txt", b"otro");
    e.sync();
    for i in 0..30 {
        fs::remove_file(e.b.join(format!("d/f{i:02}.txt"))).unwrap();
    }
    let r = e.sync_with(&CycleOptions { confirm_deletes: Some(29), ..Default::default() }).unwrap();
    assert!(matches!(r.outcome, Outcome::GuardTripped { deletes: 30, .. }), "{:?}", r.outcome);
    assert!(read(&e.a, "d/f00.txt").is_some());

    // Descartar en ambos sentidos: lo borrado vuelve al lado donde se borró.
    let r = e.sync_with(&CycleOptions { restore_deletes: true, ..Default::default() }).unwrap();
    assert_eq!(r.outcome, Outcome::Completed);
    assert_eq!(r.counts.deleted, 0);
    assert_eq!(read(&e.b, "d/f00.txt").unwrap(), b"archivo 0");
    assert!(e.plan().planned.is_empty(), "queda al día");

    // Borrar la carpeta entera y descartar: se recrea con su contenido.
    fs::remove_dir_all(e.b.join("d")).unwrap();
    let r = e.sync_with(&CycleOptions { restore_deletes: true, ..Default::default() }).unwrap();
    assert_eq!(r.outcome, Outcome::Completed);
    assert_eq!(read(&e.b, "d/f39.txt").unwrap(), b"archivo 39");

    // Confirmar con el recuento visto: se aplica (a versiones).
    for i in 0..30 {
        fs::remove_file(e.b.join(format!("d/f{i:02}.txt"))).unwrap();
    }
    let r = e.sync_with(&CycleOptions { confirm_deletes: Some(30), ..Default::default() }).unwrap();
    assert_eq!(r.counts.deleted, 30);
    assert!(read(&e.a, "d/f00.txt").is_none());
    assert!(read(&e.a, "d/f39.txt").is_some());
}

#[test]
fn guarda_descartar_en_un_sentido_conserva_el_destino() {
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    for i in 0..30 {
        write(&e.a, &format!("f{i:02}.txt"), format!("archivo {i}").as_bytes());
    }
    e.sync();
    for i in 0..25 {
        fs::remove_file(e.a.join(format!("f{i:02}.txt"))).unwrap();
    }
    assert!(matches!(e.sync().outcome, Outcome::GuardTripped { deletes: 25, .. }));
    let r = e.sync_with(&CycleOptions { restore_deletes: true, ..Default::default() }).unwrap();
    assert_eq!(r.outcome, Outcome::Completed);
    assert!(read(&e.a, "f00.txt").is_none(), "el origen no se toca");
    assert_eq!(read(&e.b, "f00.txt").unwrap(), b"archivo 0", "el destino los conserva");
    assert!(e.plan().planned.is_empty(), "y ya no se intenta borrarlos");
}

#[test]
fn copia_coherente_espera_calma_y_repite_si_cambia() {
    use std::time::Duration;
    let mut e = Env::new(Mode::OneWay, DeletePolicy::Permanent);
    e.task.quiet_secs = 2;
    // Fechas reales (ahora): el origen acaba de cambiar.
    fs::write(e.a.join("banda1"), b"uno").unwrap();
    let r = e.sync();
    assert!(matches!(r.outcome, Outcome::Waiting { .. }), "{:?}", r.outcome);
    assert!(read(&e.b, "banda1").is_none(), "no copia hasta que haya calma");
    assert_eq!(r.counts.copied, 0);

    std::thread::sleep(Duration::from_millis(2300));
    let r = e.sync();
    assert_eq!(r.outcome, Outcome::Completed);
    assert_eq!(read(&e.b, "banda1").unwrap(), b"uno");

    // Cambia algo mientras se copia: la pasada no vale y se repite.
    struct Escribe(std::path::PathBuf);
    impl Hooks for Escribe {
        fn before_execute(&self) {
            fs::write(self.0.join("banda2"), b"nueva durante la copia").unwrap();
        }
    }
    fs::write(e.a.join("banda1"), b"uno, cambiada").unwrap();
    std::thread::sleep(Duration::from_millis(2300));
    let hook = Escribe(e.a.clone());
    let r = e.sync_with(&CycleOptions { hooks: Some(&hook), ..Default::default() }).unwrap();
    assert!(matches!(r.outcome, Outcome::Waiting { .. }), "{:?}", r.outcome);
    assert_eq!(read(&e.b, "banda1").unwrap(), b"uno, cambiada", "lo planificado sí se copió");
    assert!(read(&e.b, "banda2").is_none());

    std::thread::sleep(Duration::from_millis(2300));
    let r = e.sync();
    assert_eq!(r.outcome, Outcome::Completed);
    assert_eq!(read(&e.b, "banda2").unwrap(), b"nueva durante la copia");

    // La simulación no espera: muestra lo que haría.
    fs::write(e.a.join("banda3"), b"tres").unwrap();
    let r = e.plan();
    assert_eq!(r.outcome, Outcome::DryRun);
}

#[test]
fn rutas_protegidas_solo_como_origen() {
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    write(&e.a, "f.txt", b"x");
    // El origen protegido: se copia sin problema (nunca se escribe en él).
    e.store.set_protected_roots(std::slice::from_ref(&e.a)).unwrap();
    assert_eq!(e.sync().outcome, Outcome::Completed);
    assert!(!e.a.join(".homesync").exists());
    // El destino protegido: el ciclo se niega.
    e.store.set_protected_roots(std::slice::from_ref(&e.b)).unwrap();
    let err = e.sync_with(&CycleOptions::default()).unwrap_err();
    assert!(err.to_string().contains("protegido"), "{err}");
    // Y no se puede dar de alta una tarea que escriba dentro.
    let otra = e.dir.path().join("otra");
    fs::create_dir_all(&otra).unwrap();
    let sub = e.b.join("sub");
    fs::create_dir_all(&sub).unwrap();
    let mut n = hs_exec::NewTask {
        name: "otra".into(),
        mode: Mode::OneWay,
        root_a: otra.clone(),
        root_b: sub,
        label_a: "A".into(),
        label_b: "B".into(),
        delete_policy: DeletePolicy::Permanent,
        retention_days: 30,
        guard: hs_core::MassDeleteGuard::default(),
        exclusions: vec![],
        verify_after_copy: true,
        quiet_secs: 0,
    };
    let err = hs_exec::create_task(&e.store, n.clone()).unwrap_err();
    assert!(err.to_string().contains("protegido"), "{err}");
    // En dos sentidos tampoco, aunque sea el lado A, y aunque la ruta
    // protegida llegue por un enlace (en macOS, /var → /private/var).
    #[cfg(unix)]
    let otra_enlace = {
        let l = e.dir.path().join("enlace-otra");
        std::os::unix::fs::symlink(&otra, &l).unwrap();
        l
    };
    #[cfg(not(unix))]
    let otra_enlace = otra.clone();
    e.store.set_protected_roots(std::slice::from_ref(&otra_enlace)).unwrap();
    n.mode = Mode::TwoWay;
    n.root_b = e.dir.path().join("tercera");
    fs::create_dir_all(&n.root_b).unwrap();
    assert!(hs_exec::create_task(&e.store, n).is_err());
}

#[test]
fn destino_lleno_por_otro_programa_se_adopta_sin_leer() {
    use std::time::{Duration, UNIX_EPOCH};
    let mut e = Env::new(Mode::OneWay, DeletePolicy::MoveToVersions);
    let set = |p: &std::path::Path, secs: u64, nanos: u32| {
        let f = fs::OpenOptions::new().write(true).open(p).unwrap();
        f.set_modified(UNIX_EPOCH + Duration::new(secs, nanos)).unwrap();
    };
    // Como lo deja FreeFileSync: mismo contenido y fecha (redondeada al segundo en HFS+).
    for (n, body) in [("igual.raw", b"datos".as_slice()), ("otra.raw", b"12345"), ("cambiado.raw", b"nuevo")] {
        fs::write(e.a.join(n), body).unwrap();
        set(&e.a.join(n), 1_700_000_000, 400_000_000);
    }
    fs::write(e.b.join("igual.raw"), b"datos").unwrap();
    set(&e.b.join("igual.raw"), 1_700_000_000, 0);
    // Mismo tamaño, fecha muy distinta y mismo contenido: se lee y se adopta.
    fs::write(e.b.join("otra.raw"), b"12345").unwrap();
    set(&e.b.join("otra.raw"), 1_600_000_000, 0);
    // Mismo tamaño, fecha muy distinta y otro contenido: se copia.
    fs::write(e.b.join("cambiado.raw"), b"viejo").unwrap();
    set(&e.b.join("cambiado.raw"), 1_600_000_000, 0);

    let p = e.plan();
    let copies: Vec<&str> = p
        .planned
        .iter()
        .filter(|a| matches!(a.decision, hs_reconcile::Decision::Copy { .. }))
        .map(|a| a.path.as_str())
        .collect();
    assert_eq!(copies, ["cambiado.raw"]);
    let r = e.sync();
    assert_eq!((r.counts.copied, r.counts.adopted >= 2), (1, true));
    assert_eq!(read(&e.b, "cambiado.raw").unwrap(), b"nuevo");
}
