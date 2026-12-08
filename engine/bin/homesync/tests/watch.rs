//! `homesync watch` sincroniza sin intervención cuando algo cambia.

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn hs(db: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_homesync"));
    c.env("HOMESYNC_DB", db);
    c
}

fn wait_until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("no ocurrió: {what}");
}

#[test]
fn sincroniza_sola_al_cambiar() {
    let d = tempfile::tempdir().unwrap();
    let (a, b, db) = (d.path().join("A"), d.path().join("B"), d.path().join("hs.db"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    // Un cambio anterior a la vigilancia también debe llegar.
    fs::write(a.join("antes.txt"), b"antes").unwrap();
    let ok = hs(&db)
        .args(["task", "add", "--name", "w", "--mode", "two-way", "--a"])
        .arg(&a)
        .arg("--b")
        .arg(&b)
        .status()
        .unwrap();
    assert!(ok.success());
    let _child = Kill(
        hs(&db)
            .args(["watch", "w", "--debounce-ms", "300", "--rescan-secs", "1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    wait_until("lo cambiado antes de vigilar llega a B", || b.join("antes.txt").exists());

    fs::write(a.join("nuevo.txt"), b"desde A").unwrap();
    wait_until("A → B", || fs::read(b.join("nuevo.txt")).ok().as_deref() == Some(b"desde A".as_slice()));

    fs::create_dir(b.join("carpeta")).unwrap();
    fs::write(b.join("carpeta/desde-b.txt"), b"desde B").unwrap();
    wait_until("B → A", || fs::read(a.join("carpeta/desde-b.txt")).ok().as_deref() == Some(b"desde B".as_slice()));

    fs::rename(a.join("nuevo.txt"), a.join("carpeta/movido.txt")).unwrap();
    wait_until("renombrado en B", || b.join("carpeta/movido.txt").exists() && !b.join("nuevo.txt").exists());
}
