//! Puente de estado de solo lectura (opcional, apagado por defecto).
//!
//! Permite que un panel de la red local (p. ej. HomeDock) vea cómo van las
//! tareas sin acceso al socket del servicio. No es el protocolo completo:
//!
//! - Solo dos rutas fijas, `GET /status` y `GET /events?since=N&limit=N`.
//! - Solo llama a tres métodos del servicio de solo lectura (`system.status`,
//!   `system.config` y `events.since`); no reenvía ningún otro.
//! - Escucha únicamente en una dirección IPv4 privada (nunca `0.0.0.0`).
//! - Exige `Authorization: Bearer <token>` (comparación en tiempo constante).
//! - Quita las rutas de carpetas de los textos: solo salen nombres de tarea,
//!   estados y recuentos.

use crate::{Handler, RpcError};
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

/// Longitud mínima del token (caracteres).
pub const MIN_TOKEN: usize = 32;
const MAX_CONNECTIONS: usize = 8;
const MAX_HEAD: usize = 8 * 1024;

/// Valida la dirección de escucha: IPv4 privada (o local) con puerto.
pub fn parse_listen(s: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = s.parse().map_err(|_| format!("dirección no válida: {s} (usa IP:puerto)"))?;
    match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => Err("no se permite 0.0.0.0: indica la IP concreta de la red local".into()),
        IpAddr::V4(ip) if ip.is_private() || ip.is_loopback() || ip.is_link_local() => {
            if addr.port() == 0 { Err("falta el puerto".into()) } else { Ok(addr) }
        }
        _ => Err("solo se admiten direcciones IPv4 privadas de la red local".into()),
    }
}

/// Lee y comprueba el token de un fichero (permisos 0600, longitud mínima).
#[cfg(unix)]
pub fn read_token(path: &std::path::Path) -> Result<String, String> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(path).map_err(|e| format!("no se puede leer {}: {e}", path.display()))?;
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(format!("{} debe tener permisos 0600 (chmod 600)", path.display()));
    }
    let t = std::fs::read_to_string(path).map_err(|e| e.to_string())?.trim().to_string();
    if t.len() < MIN_TOKEN || !t.chars().all(|c| c.is_ascii_graphic()) {
        return Err(format!("el token debe tener al menos {MIN_TOKEN} caracteres visibles"));
    }
    Ok(t)
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut d = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        d |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0);
    }
    d == 0
}

/// Sustituye cada ruta absoluta de un texto por «…/último-componente».
pub fn redact_paths(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if word.is_empty() {
            return;
        }
        let w = std::mem::take(word);
        let trimmed = w.trim_matches(|c: char| "«»\"'`()[]:;,.".contains(c));
        if trimmed.starts_with('/') && trimmed.len() > 1 {
            let last = trimmed.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            let start = w.find(trimmed).unwrap_or(0);
            out.push_str(&w[..start]);
            out.push_str("…/");
            out.push_str(last);
            out.push_str(&w[start + trimmed.len()..]);
        } else {
            out.push_str(&w);
        }
    };
    for c in s.chars() {
        if c.is_whitespace() {
            flush(&mut word, &mut out);
            out.push(c);
        } else {
            word.push(c);
        }
    }
    flush(&mut word, &mut out);
    let mut t: String = out.chars().take(300).collect();
    if out.chars().count() > 300 {
        t.push('…');
    }
    t
}

fn text(v: Option<&Value>) -> Value {
    v.and_then(Value::as_str).map(|s| json!(redact_paths(s))).unwrap_or(Value::Null)
}

/// Segundos desde el último ciclo (calculado aquí para no depender del reloj del panel).
fn cycle_age(t: &Value) -> Value {
    t.get("last_cycle_at")
        .and_then(Value::as_str)
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| json!((chrono::Utc::now() - d.with_timezone(&chrono::Utc)).num_seconds().max(0)))
        .unwrap_or(Value::Null)
}

fn task_view(t: &Value) -> Value {
    let n = |k: &str| t.get(k).cloned().unwrap_or(Value::Null);
    let len = |k: &str| t.get(k).and_then(Value::as_array).map_or(0, Vec::len);
    json!({
        "id": n("id"), "name": n("name"), "mode": n("mode"), "paused": n("paused"),
        "state": n("state"), "message": text(t.get("message")),
        "last_cycle_at": n("last_cycle_at"), "last_cycle_age_secs": cycle_age(t), "last_counts": n("last_counts"),
        "files": n("files"), "progress_done": n("progress_done"), "progress_total": n("progress_total"),
        "guard_deletes": n("guard_deletes"), "guard_total": n("guard_total"),
        "blocked": len("blocked"), "errors": len("errors"),
    })
}

fn status_view(h: &Handler) -> Result<Value, RpcError> {
    let st = h("system.status", json!({}))?;
    let cfg = h("system.config", json!({}))?;
    let tasks: Vec<Value> = st.get("tasks").and_then(Value::as_array).map(|a| a.iter().map(task_view).collect()).unwrap_or_default();
    Ok(json!({
        "bridge": 1,
        "hostname": cfg.get("hostname").cloned().unwrap_or(Value::Null),
        "protocol": st.get("protocol").cloned().unwrap_or(Value::Null),
        "version": st.get("version").cloned().unwrap_or(Value::Null),
        "tasks": tasks,
    }))
}

fn events_view(h: &Handler, since: i64, limit: u64) -> Result<Value, RpcError> {
    let r = h("events.since", json!({"seq": since, "limit": limit.clamp(1, 200)}))?;
    let events: Vec<Value> = r
        .get("events")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|e| {
                    let n = |k: &str| e.get(k).cloned().unwrap_or(Value::Null);
                    json!({"seq": n("seq"), "ts": n("ts"), "task_name": n("task_name"), "kind": n("kind"),
                           "message": text(e.get("message")), "count": n("count")})
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({"last_seq": r.get("last_seq").cloned().unwrap_or(Value::Null), "events": events}))
}

fn query_param(q: &str, key: &str) -> Option<String> {
    q.split('&').find_map(|kv| kv.split_once('=').filter(|(k, _)| *k == key).map(|(_, v)| v.to_string()))
}

fn respond(w: &mut impl Write, code: u16, reason: &str, body: &Value) {
    let b = body.to_string();
    let _ = write!(
        w,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{b}",
        b.len()
    );
}

fn error(w: &mut impl Write, code: u16, reason: &str, msg: &str) {
    respond(w, code, reason, &json!({"error": msg}));
}

/// Atiende una conexión. Pública para poder probarla con un flujo en memoria.
pub fn handle(stream: impl Read + Write, handler: &Handler, token: &str, host: &str) {
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    // Cabecera: hasta la línea en blanco, con límite de tamaño.
    loop {
        let mut line = Vec::new();
        match reader.by_ref().take(MAX_HEAD as u64).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        head.extend_from_slice(&line);
        if head.len() > MAX_HEAD {
            return error(reader.get_mut(), 431, "Request Header Fields Too Large", "cabecera demasiado grande");
        }
        if line == b"\r\n" || line == b"\n" {
            break;
        }
    }
    let w = reader.get_mut();
    let Ok(head) = String::from_utf8(head) else { return error(w, 400, "Bad Request", "cabecera no válida") };
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or("").split(' ');
    let (method, target) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
    let mut auth = None;
    let mut host_h = None;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "authorization" if auth.replace(v.trim().to_string()).is_some() => {
                    return error(w, 400, "Bad Request", "cabecera repetida");
                }
                "host" if host_h.replace(v.trim().to_string()).is_some() => {
                    return error(w, 400, "Bad Request", "cabecera repetida");
                }
                _ => {}
            }
        }
    }
    if host_h.as_deref() != Some(host) {
        return error(w, 400, "Bad Request", "Host no válido");
    }
    let ok = auth.as_deref().and_then(|a| a.strip_prefix("Bearer ")).is_some_and(|t| ct_eq(t.as_bytes(), token.as_bytes()));
    if !ok {
        return error(w, 401, "Unauthorized", "token no válido");
    }
    if method != "GET" {
        return error(w, 405, "Method Not Allowed", "solo GET");
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let result = match path {
        "/status" => status_view(handler),
        "/events" => {
            let since = query_param(query, "since").and_then(|v| v.parse().ok()).unwrap_or(0);
            let limit = query_param(query, "limit").and_then(|v| v.parse().ok()).unwrap_or(50);
            events_view(handler, since, limit)
        }
        _ => return error(w, 404, "Not Found", "ruta desconocida"),
    };
    match result {
        Ok(v) => respond(w, 200, "OK", &v),
        Err(e) => error(w, 502, "Bad Gateway", &redact_paths(&e.message)),
    }
}

/// Abre el puente y lo atiende en segundo plano.
pub fn serve(addr: SocketAddr, token: String, handler: Handler) -> io::Result<(SocketAddr, JoinHandle<()>)> {
    let listener = TcpListener::bind(addr)?;
    let local = listener.local_addr()?;
    let host = local.to_string();
    let token = Arc::new(token);
    let active = Arc::new(AtomicUsize::new(0));
    let th = std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            // Solo pares de la red local: una IP pública no debería llegar nunca.
            let local_peer = match conn.peer_addr().map(|a| a.ip()) {
                Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip == Ipv4Addr::LOCALHOST,
                _ => false,
            };
            if !local_peer || active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                continue;
            }
            let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = conn.set_write_timeout(Some(Duration::from_secs(5)));
            let (h, t, host, a) = (handler.clone(), token.clone(), host.clone(), active.clone());
            a.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                let s: TcpStream = conn;
                handle(s, &h, &t, &host);
                a.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    Ok((local, th))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    struct Duplex(Cursor<Vec<u8>>, Vec<u8>);
    impl Read for Duplex {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.0.read(b)
        }
    }
    impl Write for Duplex {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.1.write(b)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn fake() -> Handler {
        Arc::new(|m, p| match m {
            "system.status" => Ok(json!({"protocol": 1, "version": "0.1.0", "exe": "/secreto/homesyncd", "tasks": [{
                "id": "t1", "name": "RawStudio", "mode": "one-way", "root_a": "/Users/luis/Pictures", "root_b": "/Volumes/SSD",
                "label_a": "A", "label_b": "B", "paused": false, "state": "error",
                "message": "no se puede escribir en /Volumes/SSD1TB/Fotos/a.raw", "last_cycle_at": "2026-12-10T10:00:00Z",
                "last_counts": null, "blocked": [["/x", "y"]], "errors": [["/x", "y"], ["/z", "w"]], "files": 12,
                "progress_done": null, "progress_total": null, "guard_deletes": null, "guard_total": null}]})),
            "system.config" => Ok(json!({"hostname": "DharmaServer", "home": "/Users/luis", "protected": ["/Volumes/TM"]})),
            "events.since" => Ok(json!({"last_seq": 3, "events": [{"seq": 3, "ts": "t", "task_id": "t1", "task_name": "RawStudio",
                "kind": "error", "message": "fallo en /Users/luis/Pictures/x.raw", "count": 1}], "echo": p})),
            _ => Err(RpcError::method_not_found(m)),
        })
    }

    fn get(req: &str, host: &str) -> String {
        let mut d = Duplex(Cursor::new(req.as_bytes().to_vec()), Vec::new());
        handle(&mut d, &fake(), TOKEN, host);
        String::from_utf8(d.1).unwrap()
    }

    fn req(method: &str, target: &str, extra: &str) -> String {
        format!("{method} {target} HTTP/1.1\r\nHost: 10.0.0.5:8082\r\n{extra}\r\n")
    }

    fn auth() -> String {
        format!("Authorization: Bearer {TOKEN}\r\n")
    }

    #[test]
    fn estado_sin_rutas() {
        let r = get(&req("GET", "/status", &auth()), "10.0.0.5:8082");
        assert!(r.starts_with("HTTP/1.1 200"), "{r}");
        assert!(r.contains("DharmaServer") && r.contains("RawStudio") && r.contains("\"errors\":2"));
        for secreto in ["/Users", "/secreto", "/Volumes/SSD", "root_a", "root_b", "\"home\"", "\"exe\"", "/Volumes/TM"] {
            assert!(!r.contains(secreto), "filtra {secreto}: {r}");
        }
        assert!(r.contains("…/a.raw"));
        assert!(r.contains("\"last_cycle_age_secs\":") && !r.contains("\"last_cycle_age_secs\":null"), "{r}");
    }

    #[test]
    fn avisos_sin_rutas() {
        let r = get(&req("GET", "/events?since=2&limit=999", &auth()), "10.0.0.5:8082");
        assert!(r.starts_with("HTTP/1.1 200") && r.contains("…/x.raw") && !r.contains("/Users"), "{r}");
    }

    #[test]
    fn exige_token_y_solo_get() {
        assert!(get(&req("GET", "/status", ""), "10.0.0.5:8082").starts_with("HTTP/1.1 401"));
        let mal = "Authorization: Bearer 0123456789abcdef0123456789abcdee\r\n";
        assert!(get(&req("GET", "/status", mal), "10.0.0.5:8082").starts_with("HTTP/1.1 401"));
        assert!(get(&req("POST", "/status", &auth()), "10.0.0.5:8082").starts_with("HTTP/1.1 405"));
        assert!(get(&req("DELETE", "/status", &auth()), "10.0.0.5:8082").starts_with("HTTP/1.1 405"));
    }

    #[test]
    fn solo_dos_rutas_y_host_exacto() {
        for p in ["/", "/rpc", "/task.list", "/status/../x", "/events2"] {
            assert!(get(&req("GET", p, &auth()), "10.0.0.5:8082").starts_with("HTTP/1.1 404"), "{p}");
        }
        assert!(get(&req("GET", "/status", &auth()), "10.0.0.9:8082").starts_with("HTTP/1.1 400"));
        let doble = format!("{}{}", auth(), auth());
        assert!(get(&req("GET", "/status", &doble), "10.0.0.5:8082").starts_with("HTTP/1.1 400"));
    }

    #[test]
    fn direccion_de_escucha() {
        assert!(parse_listen("192.168.1.114:8082").is_ok());
        assert!(parse_listen("127.0.0.1:8082").is_ok());
        for mal in ["0.0.0.0:8082", "8.8.8.8:8082", "192.168.1.114", "192.168.1.114:0", "[::]:8082", "[::1]:8082"] {
            assert!(parse_listen(mal).is_err(), "{mal}");
        }
    }

    #[test]
    fn tokens_y_rutas() {
        assert!(ct_eq(b"abc", b"abc") && !ct_eq(b"abc", b"abd") && !ct_eq(b"abc", b"abcd"));
        assert_eq!(redact_paths("falla «/a/b/c.raw»: denegado"), "falla «…/c.raw»: denegado");
        assert_eq!(redact_paths("sin rutas aquí"), "sin rutas aquí");
        assert_eq!(redact_paths("a / b"), "a / b");
    }

    #[cfg(unix)]
    #[test]
    fn token_en_fichero() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("t");
        std::fs::write(&f, format!("{TOKEN}\n")).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_token(&f).unwrap_err().contains("0600"));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_token(&f).unwrap(), TOKEN);
        std::fs::write(&f, "corto").unwrap();
        assert!(read_token(&f).unwrap_err().contains("al menos"));
    }

    #[test]
    fn de_extremo_a_extremo() {
        let (addr, _) = serve("127.0.0.1:0".parse().unwrap(), TOKEN.into(), fake()).unwrap();
        let mut s = TcpStream::connect(addr).unwrap();
        write!(s, "GET /status HTTP/1.1\r\nHost: {addr}\r\n{}\r\n", auth()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.1 200") && out.contains("RawStudio"), "{out}");
    }
}
