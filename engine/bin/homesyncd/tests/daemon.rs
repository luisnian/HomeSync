//! El servicio real, de extremo a extremo, a través de su API local.

use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(db: &Path, sock: &Path) -> Child {
    start_with(db, sock, &[])
}

fn start_with(db: &Path, sock: &Path, extra: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_homesyncd"))
        .args(["--debounce-ms", "300", "--rescan-secs", "1", "--stall-secs", "10"])
        .args(extra)
        .arg("--db")
        .arg(db)
        .arg("--socket")
        .arg(sock)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("no ocurrió: {what}");
}

fn rpc(sock: &Path, m: &str, p: Value) -> Value {
    hs_ipc::call(sock, m, p).unwrap_or_else(|e| panic!("{m}: {e}"))
}

fn task_state(sock: &Path) -> Value {
    rpc(sock, "system.status", json!({}))["tasks"][0].clone()
}

#[test]
fn servicio_completo() {
    let d = tempfile::tempdir().unwrap();
    let (a, b): (PathBuf, PathBuf) = (d.path().join("MacBook"), d.path().join("NAS"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    let (db, sock) = (d.path().join("hs.db"), d.path().join("hs.sock"));
    let _d = Daemon(start(&db, &sock));
    until("el servicio responde", || hs_ipc::call(&sock, "system.status", json!({})).is_ok());
    assert_eq!(rpc(&sock, "system.status", json!({}))["protocol"], 1);

    // Un segundo servicio con la misma base de datos sale enseguida sin tocar
    // nada (ni siquiera abre su socket), y el primero sigue respondiendo.
    let other_sock = d.path().join("otro.sock");
    let st = Command::new(env!("CARGO_BIN_EXE_homesyncd"))
        .arg("--db")
        .arg(&db)
        .arg("--socket")
        .arg(&other_sock)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success());
    assert!(!other_sock.exists());
    assert_eq!(rpc(&sock, "system.status", json!({}))["protocol"], 1);

    // Alta por la API: empieza en pausa.
    fs::write(a.join("foto.jpg"), b"pixeles").unwrap();
    let t = rpc(
        &sock,
        "task.create",
        json!({"name": "Fotos", "mode": "two-way", "a": a, "b": b, "label_a": "MacBook", "label_b": "NAS",
               "exclusions": ["*.tmp", "*.psb"]}),
    );
    assert_eq!(t["name"], "Fotos");
    // Las exclusiones que ya vienen por defecto no se duplican.
    let ex: Vec<&str> = t["exclusions"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(ex.iter().filter(|e| **e == "*.tmp").count(), 1);
    assert!(ex.contains(&"*.psb"));
    until("la tarea aparece en pausa", || task_state(&sock)["state"] == "pausada");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!b.join("foto.jpg").exists(), "en pausa no sincroniza");

    // Simulación.
    let plan = rpc(&sock, "task.plan", json!({"task": "Fotos"}));
    assert_eq!(plan["actions"][0]["path"], "foto.jpg");
    assert!(plan["actions"][0]["action"].as_str().unwrap().starts_with("copiar MacBook"));

    // Activar.
    rpc(&sock, "task.resume", json!({"task": "Fotos"}));
    until("A → B", || b.join("foto.jpg").exists());
    until("al día", || task_state(&sock)["state"] == "al-dia");
    fs::write(b.join("desde-nas.txt"), b"hola").unwrap();
    until("B → A", || a.join("desde-nas.txt").exists());

    // Pausar de nuevo.
    rpc(&sock, "task.pause", json!({"task": "Fotos"}));
    until("pausada", || task_state(&sock)["state"] == "pausada");
    fs::write(a.join("en-pausa.txt"), b"x").unwrap();
    std::thread::sleep(Duration::from_millis(2000));
    assert!(!b.join("en-pausa.txt").exists());
    rpc(&sock, "task.resume", json!({"task": "Fotos"}));
    until("se reanuda", || b.join("en-pausa.txt").exists());

    // Consultas.
    let h = rpc(&sock, "history.list", json!({"task": "Fotos", "limit": 10}));
    assert!(!h.as_array().unwrap().is_empty());
    assert!(rpc(&sock, "conflict.list", json!({"task": "Fotos"})).as_array().unwrap().is_empty());
    assert!(rpc(&sock, "version.list", json!({"task": "Fotos"})).is_array());
    let e = hs_ipc::call(&sock, "task.plan", json!({"task": "no-existe"})).unwrap_err();
    assert!(e.to_string().contains("no existe"));
    let e = hs_ipc::call(&sock, "metodo.raro", json!({})).unwrap_err();
    assert!(e.to_string().contains("desconocido"));
}

#[test]
fn api_de_gestion() {
    let d = tempfile::tempdir().unwrap();
    let (a, b): (PathBuf, PathBuf) = (d.path().join("A"), d.path().join("B"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    let (db, sock) = (d.path().join("hs.db"), d.path().join("hs.sock"));
    let _d = Daemon(start(&db, &sock));
    until("el servicio responde", || hs_ipc::call(&sock, "system.status", json!({})).is_ok());
    fs::write(a.join("doc.txt"), b"base").unwrap();
    fs::write(a.join("otro.txt"), b"otro").unwrap();
    rpc(&sock, "task.create", json!({"name": "T", "mode": "two-way", "a": a, "b": b}));
    let plan = rpc(&sock, "task.plan", json!({"task": "T"}));
    let copy = plan["actions"].as_array().unwrap().iter().find(|x| x["path"] == "doc.txt").unwrap().clone();
    assert_eq!((copy["kind"].as_str(), copy["to"].as_str(), copy["size"].as_u64()), (Some("copy"), Some("B"), Some(4)));
    rpc(&sock, "task.resume", json!({"task": "T"}));
    until("sincronizado", || b.join("doc.txt").exists() && b.join("otro.txt").exists());
    until("cuenta archivos", || task_state(&sock)["files"] == 2);

    // Conflicto y resolución desde la API.
    rpc(&sock, "task.pause", json!({"task": "T"}));
    until("pausada", || task_state(&sock)["state"] == "pausada");
    fs::write(a.join("doc.txt"), b"de A").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    fs::write(b.join("doc.txt"), b"de B, mas reciente").unwrap();
    rpc(&sock, "task.resume", json!({"task": "T"}));
    until("conflicto registrado", || !rpc(&sock, "conflict.list", json!({"task": "T"})).as_array().unwrap().is_empty());
    let c = rpc(&sock, "conflict.list", json!({"task": "T"}))[0].clone();
    assert!(c["copy_a"].as_str().unwrap().contains("conflicto"));
    rpc(&sock, "conflict.resolve", json!({"task": "T", "id": c["id"], "keep": "original"}));
    until("copia de conflicto retirada en ambos lados", || {
        fs::read_dir(&b).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains("conflicto"))
    });
    assert_eq!(fs::read(a.join("doc.txt")).unwrap(), b"de B, mas reciente");

    // Restaurar una versión.
    let v = rpc(&sock, "version.list", json!({"task": "T"}));
    let descartada = v.as_array().unwrap().iter().find(|x| x["reason"] == "conflicto descartado").unwrap().clone();
    rpc(&sock, "version.restore", json!({"task": "T", "id": descartada["id"]}));
    until("restaurada", || a.read_dir().unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("conflicto")));

    // Editar y retirar.
    let t = rpc(&sock, "task.update", json!({"task": "T", "name": "Fotos", "retention_days": 7}));
    assert_eq!((t["name"].as_str(), t["retention_days"].as_u64()), (Some("Fotos"), Some(7)));
    rpc(&sock, "task.remove", json!({"task": "Fotos"}));
    until("sin tareas", || rpc(&sock, "system.status", json!({}))["tasks"].as_array().unwrap().is_empty());
    assert!(a.join("doc.txt").exists() && b.join("doc.txt").exists(), "retirar no borra archivos");
}

fn events(sock: &Path, since: i64) -> Vec<Value> {
    rpc(sock, "events.since", json!({"seq": since}))["events"].as_array().unwrap().clone()
}

fn kinds(sock: &Path, since: i64) -> Vec<String> {
    events(sock, since).iter().map(|e| e["kind"].as_str().unwrap().to_string()).collect()
}

fn last_seq(sock: &Path) -> i64 {
    rpc(sock, "events.since", json!({"seq": 0}))["last_seq"].as_i64().unwrap()
}

/// Avisos para la app, borrado masivo retenido (descartar y confirmar),
/// carpeta ausente, reinicio y cierre ordenado.
#[test]
fn avisos_guarda_y_cierre() {
    let d = tempfile::tempdir().unwrap();
    let (a, b): (PathBuf, PathBuf) = (d.path().join("Mac"), d.path().join("NAS"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    for i in 0..30 {
        fs::write(a.join(format!("f{i:02}.txt")), format!("archivo {i}")).unwrap();
    }
    let (db, sock) = (d.path().join("hs.db"), d.path().join("hs.sock"));
    let mut daemon = Daemon(start_with(&db, &sock, &["--unavailable-alert-secs", "2"]));
    until("el servicio responde", || hs_ipc::call(&sock, "system.status", json!({})).is_ok());
    let st = rpc(&sock, "system.status", json!({}));
    assert!(st["exe"].as_str().unwrap().ends_with("homesyncd"));
    assert!(st["exe_mtime_ms"].as_i64().unwrap() > 0);

    rpc(&sock, "task.create", json!({"name": "T", "mode": "two-way", "a": a, "b": b}));
    rpc(&sock, "task.resume", json!({"task": "T"}));
    until("primera sincronización", || b.join("f29.txt").exists() && task_state(&sock)["state"] == "al-dia");
    assert!(events(&sock, 0).is_empty(), "una sincronización normal no avisa");

    // Borrado masivo con la tarea en pausa: al reanudar, se retiene.
    rpc(&sock, "task.pause", json!({"task": "T"}));
    until("pausa", || task_state(&sock)["paused"] == true);
    for i in 0..25 {
        fs::remove_file(b.join(format!("f{i:02}.txt"))).unwrap();
    }
    rpc(&sock, "task.resume", json!({"task": "T"}));
    until("borrado retenido", || task_state(&sock)["guard_deletes"] == 25);
    assert_eq!(task_state(&sock)["state"], "requiere-accion");
    assert!(a.join("f00.txt").exists(), "nada se borra sin confirmar");
    assert_eq!(kinds(&sock, 0), ["guard"]);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(kinds(&sock, 0), ["guard"], "el mismo borrado retenido no se avisa dos veces");

    // Descartar: lo borrado vuelve.
    let e = hs_ipc::call(&sock, "guard.confirm", json!({"task": "nadie"}));
    assert!(e.is_err());
    rpc(&sock, "guard.discard", json!({"task": "T"}));
    until("recuperado", || b.join("f00.txt").exists() && task_state(&sock)["state"] == "al-dia");
    assert_eq!(fs::read_to_string(b.join("f24.txt")).unwrap(), "archivo 24");
    assert!(task_state(&sock)["guard_deletes"].is_null());
    assert_eq!(kinds(&sock, 0), ["guard", "recovered"]);
    let err = hs_ipc::call(&sock, "guard.discard", json!({"task": "T"})).unwrap_err();
    assert!(err.to_string().contains("no tiene un borrado"));

    // Confirmar: se aplica, a versiones.
    rpc(&sock, "task.pause", json!({"task": "T"}));
    until("pausa", || task_state(&sock)["paused"] == true);
    for i in 0..25 {
        fs::remove_file(b.join(format!("f{i:02}.txt"))).unwrap();
    }
    rpc(&sock, "task.resume", json!({"task": "T"}));
    until("borrado retenido otra vez", || task_state(&sock)["guard_deletes"] == 25);
    rpc(&sock, "guard.confirm", json!({"task": "T"}));
    until("borrado confirmado", || !a.join("f00.txt").exists() && task_state(&sock)["state"] == "al-dia");
    assert!(a.join("f29.txt").exists());
    let versions = rpc(&sock, "version.list", json!({"task": "T"}));
    assert_eq!(versions.as_array().unwrap().len(), 25);
    assert_eq!(kinds(&sock, 0), ["guard", "recovered", "guard", "recovered"]);

    // Conflicto: un aviso con el recuento.
    let seq = last_seq(&sock);
    rpc(&sock, "task.pause", json!({"task": "T"}));
    until("pausa", || task_state(&sock)["paused"] == true);
    fs::write(a.join("f29.txt"), "Mac").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    fs::write(b.join("f29.txt"), "NAS NAS").unwrap();
    rpc(&sock, "task.resume", json!({"task": "T"}));
    until("aviso de conflicto", || kinds(&sock, seq).contains(&"conflict".to_string()));
    assert_eq!(events(&sock, seq)[0]["count"], 1);
    assert_eq!(events(&sock, seq)[0]["task_name"], "T");

    // Carpeta ausente más de lo permitido (2 s aquí): un aviso, y otro al volver.
    let seq = last_seq(&sock);
    let away = d.path().join("NAS-fuera");
    fs::rename(&b, &away).unwrap();
    until("aviso de carpeta ausente", || kinds(&sock, seq) == ["unavailable"]);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(kinds(&sock, seq), ["unavailable"], "no se repite mientras siga ausente");
    fs::rename(&away, &b).unwrap();
    until("aviso de recuperación", || kinds(&sock, seq) == ["unavailable", "recovered"]);

    // Los avisos sobreviven a un reinicio, con la misma numeración.
    let all = events(&sock, 0);
    rpc(&sock, "system.shutdown", json!({}));
    let t0 = Instant::now();
    loop {
        if let Some(st) = daemon.0.try_wait().unwrap() {
            assert!(st.success());
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "system.shutdown no cerró el servicio");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!sock.exists(), "al cerrar se retira el socket");
    let mut daemon = Daemon(start(&db, &sock));
    until("el servicio vuelve", || hs_ipc::call(&sock, "system.status", json!({})).is_ok());
    assert_eq!(events(&sock, 0), all);

    // SIGTERM (lo que envía macOS al cerrar sesión o al desactivar el servicio): sale bien.
    #[cfg(unix)]
    {
        let pid = daemon.0.id().to_string();
        assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
        let t0 = Instant::now();
        loop {
            if let Some(st) = daemon.0.try_wait().unwrap() {
                assert!(st.success(), "salida tras SIGTERM: {st:?}");
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(20), "SIGTERM no cerró el servicio");
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!sock.exists());
    }
}

#[test]
fn explorar_carpetas_y_protegidas() {
    let d = tempfile::tempdir().unwrap();
    let (db, sock) = (d.path().join("hs.db"), d.path().join("hs.sock"));
    let tm = d.path().join("TimeMachine");
    fs::create_dir_all(tm.join("Backups.backupdb")).unwrap();
    fs::create_dir_all(d.path().join("Fotos/2026")).unwrap();
    fs::create_dir_all(d.path().join(".oculta")).unwrap();
    fs::write(d.path().join("suelto.txt"), b"x").unwrap();
    {
        let s = hs_store::Store::open(&db).unwrap();
        s.set_protected_roots(&[fs::canonicalize(&tm).unwrap()]).unwrap();
    }
    let _d = Daemon(start(&db, &sock));
    until("socket", || hs_ipc::call(&sock, "system.status", json!({})).is_ok());

    let cfg = rpc(&sock, "system.config", json!({}));
    assert!(!cfg["hostname"].as_str().unwrap().is_empty());
    assert_eq!(cfg["protected"].as_array().unwrap().len(), 1);

    let vols = rpc(&sock, "fs.volumes", json!({}));
    assert_eq!(vols[0]["path"], "/");
    assert!(vols[0]["total"].as_u64().unwrap() > 0);

    let l = rpc(&sock, "fs.list", json!({"path": d.path()}));
    let names: Vec<&str> = l["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Fotos", "TimeMachine"], "solo carpetas, sin ocultas, en orden");
    assert_eq!(l["entries"][1]["protected"], true);
    assert_eq!(l["entries"][0]["protected"], false);
    assert_eq!(l["protected"], true, "la carpeta contiene una protegida");
    let l = rpc(&sock, "fs.list", json!({"path": tm}));
    assert_eq!(l["protected"], true);
    assert!(hs_ipc::call(&sock, "fs.list", json!({"path": "relativa"})).is_err());

    // Carpetas nuevas: sí fuera de lo protegido, nunca dentro.
    let nueva = rpc(&sock, "fs.mkdir", json!({"path": d.path().join("Fotos/Copia TM")}));
    assert_eq!(nueva["name"], "Copia TM");
    assert!(d.path().join("Fotos/Copia TM").is_dir());
    assert!(hs_ipc::call(&sock, "fs.mkdir", json!({"path": tm.join("nada")})).is_err());
    assert!(!tm.join("nada").exists());
    assert!(hs_ipc::call(&sock, "fs.mkdir", json!({"path": d.path().join("no/existe")})).is_err());

    // Una tarea que escribiría en la protegida se rechaza por la API.
    let err = hs_ipc::call(
        &sock,
        "task.create",
        json!({"name": "mal", "mode": "two-way", "a": d.path().join("Fotos"), "b": tm.join("Backups.backupdb"),
               "label_a": "A", "label_b": "B"}),
    );
    assert!(err.is_err());
}

fn http_get(addr: &str, target: &str, token: Option<&str>) -> String {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
    write!(s, "GET {target} HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn puente_de_estado_de_solo_lectura() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let (a, b) = (d.path().join("Origen"), d.path().join("Destino"));
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    let (db, sock) = (d.path().join("hs.db"), d.path().join("hs.sock"));
    let token = "tok-0123456789abcdef0123456789abcdef";
    let tf = d.path().join("token");
    fs::write(&tf, token).unwrap();
    fs::set_permissions(&tf, fs::Permissions::from_mode(0o600)).unwrap();
    // Puerto libre local.
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let addr = format!("127.0.0.1:{port}");
    let _d = Daemon(start_with(&db, &sock, &["--status-listen", &addr, "--status-token-file", tf.to_str().unwrap()]));
    until("el servicio responde", || hs_ipc::call(&sock, "system.status", json!({})).is_ok());
    rpc(&sock, "task.create", json!({"name": "Prueba", "a": a, "b": b, "mode": "one-way"}));
    until("el puente responde", || std::net::TcpStream::connect(&addr).is_ok());

    until("la tarea sale en el puente", || http_get(&addr, "/status", Some(token)).contains("\"Prueba\""));
    let r = http_get(&addr, "/status", Some(token));
    assert!(r.starts_with("HTTP/1.1 200"), "{r}");
    assert!(!r.contains(a.to_str().unwrap()) && !r.contains("root_a"), "filtra rutas: {r}");
    assert!(http_get(&addr, "/status", None).starts_with("HTTP/1.1 401"));
    assert!(http_get(&addr, "/events?since=0", Some(token)).starts_with("HTTP/1.1 200"));
    // El puente no ofrece nada de gestión.
    assert!(http_get(&addr, "/task.list", Some(token)).starts_with("HTTP/1.1 404"));
}

#[test]
fn puente_rechaza_configuracion_insegura() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let tf = d.path().join("token");
    fs::write(&tf, "tok-0123456789abcdef0123456789abcdef").unwrap();
    fs::set_permissions(&tf, fs::Permissions::from_mode(0o600)).unwrap();
    let run = |listen: &str, token: Option<&Path>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_homesyncd"));
        c.args(["--status-listen", listen]).arg("--db").arg(d.path().join("x.db")).arg("--socket").arg(d.path().join("x.sock"));
        if let Some(t) = token {
            c.arg("--status-token-file").arg(t);
        }
        c.stdout(Stdio::null()).stderr(Stdio::null()).status().unwrap().success()
    };
    assert!(!run("0.0.0.0:8082", Some(&tf)), "0.0.0.0 debe rechazarse");
    assert!(!run("127.0.0.1:8082", None), "sin token debe rechazarse");
    fs::set_permissions(&tf, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!run("127.0.0.1:8082", Some(&tf)), "token legible por otros debe rechazarse");
}
