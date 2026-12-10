//! API local entre la app (o la CLI) y el servicio `homesyncd`.
//!
//! JSON-RPC 2.0, un mensaje por línea, sobre un socket Unix con permisos
//! 0600 dentro de la carpeta de la aplicación: solo el usuario puede usarlo.
//! El mismo protocolo servirá en Windows sobre una named pipe.

pub mod bridge;

use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};

/// Versión del protocolo; la app rechaza servicios incompatibles.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    pub fn method_not_found(m: &str) -> Self {
        RpcError { code: -32601, message: format!("método desconocido: {m}") }
    }
    pub fn invalid_params(msg: impl Into<String>) -> Self {
        RpcError { code: -32602, message: msg.into() }
    }
    pub fn failed(msg: impl Into<String>) -> Self {
        RpcError { code: -32000, message: msg.into() }
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (código {})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

pub type Handler = Arc<dyn Fn(&str, Value) -> Result<Value, RpcError> + Send + Sync>;

/// Carpeta de datos de la aplicación.
pub fn app_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    Some(if cfg!(target_os = "macos") {
        home.join("Library/Application Support/HomeSync")
    } else {
        home.join(".local/share/homesync")
    })
}

pub fn default_db() -> Option<PathBuf> {
    app_dir().map(|d| d.join("homesync.db"))
}

pub fn default_socket() -> Option<PathBuf> {
    app_dir().map(|d| d.join("homesyncd.sock"))
}

/// Abre el socket del servicio. Falla si ya hay otro servicio escuchando.
#[cfg(unix)]
pub fn bind(socket: &Path) -> io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    if socket.exists() {
        if UnixStream::connect(socket).is_ok() {
            return Err(io::Error::new(io::ErrorKind::AddrInUse, "ya hay un servicio HomeSync en marcha"));
        }
        std::fs::remove_file(socket)?;
    }
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let l = UnixListener::bind(socket)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    Ok(l)
}

fn handle_line(line: &str, handler: &Handler) -> Value {
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}}),
    };
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32600, "message": "falta el método"}});
    };
    let params = req.get("params").cloned().unwrap_or(json!({}));
    match handler(method, params) {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": e.code, "message": e.message}}),
    }
}

/// Atiende conexiones en segundo plano.
#[cfg(unix)]
pub fn serve(listener: UnixListener, handler: Handler) -> JoinHandle<()> {
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            let h = handler.clone();
            std::thread::spawn(move || {
                let Ok(mut w) = conn.try_clone() else { return };
                for line in BufReader::new(conn).lines() {
                    let Ok(line) = line else { break };
                    if line.trim().is_empty() {
                        continue;
                    }
                    let resp = handle_line(&line, &h);
                    if writeln!(w, "{resp}").is_err() {
                        break;
                    }
                }
            });
        }
    })
}

#[derive(Debug)]
pub enum ClientError {
    /// No hay servicio escuchando.
    NotRunning(io::Error),
    Io(io::Error),
    Rpc(RpcError),
    Protocol(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::NotRunning(e) => write!(f, "el servicio HomeSync no está en marcha ({e})"),
            ClientError::Io(e) => write!(f, "E/S: {e}"),
            ClientError::Rpc(e) => write!(f, "{e}"),
            ClientError::Protocol(m) => write!(f, "respuesta no válida: {m}"),
        }
    }
}

impl std::error::Error for ClientError {}

/// Llama a un método del servicio y espera la respuesta.
#[cfg(unix)]
pub fn call(socket: &Path, method: &str, params: Value) -> Result<Value, ClientError> {
    let mut s = UnixStream::connect(socket).map_err(ClientError::NotRunning)?;
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    writeln!(s, "{req}").map_err(ClientError::Io)?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).map_err(ClientError::Io)?;
    let v: Value = serde_json::from_str(&line).map_err(|e| ClientError::Protocol(e.to_string()))?;
    if let Some(e) = v.get("error") {
        return Err(ClientError::Rpc(RpcError {
            code: e.get("code").and_then(Value::as_i64).unwrap_or(-32000),
            message: e.get("message").and_then(Value::as_str).unwrap_or("").to_string(),
        }));
    }
    v.get("result").cloned().ok_or_else(|| ClientError::Protocol("sin resultado".into()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn ida_y_vuelta() {
        let d = tempfile::tempdir().unwrap();
        let sock = d.path().join("s.sock");
        let l = bind(&sock).unwrap();
        let h: Handler = Arc::new(|m, p| match m {
            "eco" => Ok(p),
            "falla" => Err(RpcError::failed("a propósito")),
            m => Err(RpcError::method_not_found(m)),
        });
        serve(l, h);
        assert_eq!(call(&sock, "eco", json!({"a": 1})).unwrap(), json!({"a": 1}));
        assert!(matches!(call(&sock, "falla", json!({})), Err(ClientError::Rpc(e)) if e.code == -32000));
        assert!(matches!(call(&sock, "otro", json!({})), Err(ClientError::Rpc(e)) if e.code == -32601));
        // Un segundo servicio no puede ocupar el mismo socket.
        assert_eq!(bind(&sock).unwrap_err().kind(), io::ErrorKind::AddrInUse);
        // Permisos solo para el usuario.
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn sin_servicio() {
        let d = tempfile::tempdir().unwrap();
        assert!(matches!(call(&d.path().join("no"), "x", json!({})), Err(ClientError::NotRunning(_))));
    }
}
