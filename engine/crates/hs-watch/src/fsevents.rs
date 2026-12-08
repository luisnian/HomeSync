//! Enlace mínimo con FSEvents (CoreServices) usando una cola de dispatch.

use crate::{Batch, Event, Flags};
use std::ffi::{c_char, c_void, CStr, CString, OsStr};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;
use std::sync::mpsc::Sender;
use std::time::Duration;

type CFRef = *const c_void;
type CFIndex = isize;
type StreamRef = *mut c_void;
type Queue = *mut c_void;
type Callback = extern "C" fn(StreamRef, *mut c_void, usize, *mut c_void, *const u32, *const u64);

const UTF8: u32 = 0x0800_0100;
const SINCE_NOW: u64 = u64::MAX;
const FLAG_WATCH_ROOT: u32 = 0x04;
const FLAG_IGNORE_SELF: u32 = 0x08;
const FLAG_FILE_EVENTS: u32 = 0x10;

#[repr(C)]
struct Context {
    version: CFIndex,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
}

#[repr(C)]
struct ArrayCallBacks {
    _opaque: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: ArrayCallBacks;
    fn CFStringCreateWithCString(alloc: CFRef, s: *const c_char, enc: u32) -> CFRef;
    fn CFArrayCreate(alloc: CFRef, values: *const CFRef, n: CFIndex, cb: *const ArrayCallBacks) -> CFRef;
    fn CFRelease(r: CFRef);
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(alloc: CFRef, cb: Callback, ctx: *const Context, paths: CFRef, since: u64, latency: f64, flags: u32) -> StreamRef;
    fn FSEventStreamSetDispatchQueue(s: StreamRef, q: Queue);
    fn FSEventStreamStart(s: StreamRef) -> u8;
    fn FSEventStreamFlushSync(s: StreamRef);
    fn FSEventStreamStop(s: StreamRef);
    fn FSEventStreamInvalidate(s: StreamRef);
    fn FSEventStreamRelease(s: StreamRef);
    fn FSEventsGetCurrentEventId() -> u64;
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> Queue;
    fn dispatch_sync_f(q: Queue, ctx: *mut c_void, work: extern "C" fn(*mut c_void));
    fn dispatch_release(o: *mut c_void);
}

struct State {
    tx: Sender<Batch>,
}

extern "C" fn noop(_: *mut c_void) {}

extern "C" fn callback(_s: StreamRef, info: *mut c_void, n: usize, paths: *mut c_void, flags: *const u32, ids: *const u64) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: FSEvents entrega `n` rutas C, `n` banderas y `n` identificadores
        // (sin kFSEventStreamCreateFlagUseCFTypes); `info` es nuestro `State`.
        unsafe {
            let st = &*(info as *const State);
            let paths = std::slice::from_raw_parts(paths as *const *const c_char, n);
            let flags = std::slice::from_raw_parts(flags, n);
            let ids = std::slice::from_raw_parts(ids, n);
            let mut events = Vec::with_capacity(n);
            for i in 0..n {
                let bytes = CStr::from_ptr(paths[i]).to_bytes();
                events.push(Event { path: PathBuf::from(OsStr::from_bytes(bytes)), flags: Flags(flags[i]), id: ids[i] });
            }
            let _ = st.tx.send(Batch { events });
        }
    }));
}

pub struct Stream {
    stream: StreamRef,
    queue: Queue,
    state: *mut State,
}

// SAFETY: el flujo y la cola son objetos de CoreServices/libdispatch seguros
// entre hilos; el estado solo se usa desde la cola serie.
unsafe impl Send for Stream {}

impl Stream {
    pub fn start(paths: &[PathBuf], since: Option<u64>, latency: Duration, tx: Sender<Batch>) -> io::Result<Stream> {
        let cpaths: Vec<CString> = paths
            .iter()
            .map(|p| CString::new(p.as_os_str().as_bytes()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e)))
            .collect::<io::Result<_>>()?;
        let state = Box::into_raw(Box::new(State { tx }));
        // SAFETY: llamadas FFI con argumentos válidos; cada objeto creado se libera.
        unsafe {
            let strs: Vec<CFRef> = cpaths.iter().map(|c| CFStringCreateWithCString(ptr::null(), c.as_ptr(), UTF8)).collect();
            if strs.iter().any(|s| s.is_null()) {
                strs.iter().filter(|s| !s.is_null()).for_each(|s| CFRelease(*s));
                drop(Box::from_raw(state));
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "ruta no válida para FSEvents"));
            }
            let arr = CFArrayCreate(ptr::null(), strs.as_ptr(), strs.len() as CFIndex, &kCFTypeArrayCallBacks);
            for s in &strs {
                CFRelease(*s);
            }
            let ctx = Context {
                version: 0,
                info: state as *mut c_void,
                retain: ptr::null(),
                release: ptr::null(),
                copy_description: ptr::null(),
            };
            let flags = FLAG_FILE_EVENTS | FLAG_WATCH_ROOT | FLAG_IGNORE_SELF;
            let stream = FSEventStreamCreate(ptr::null(), callback, &ctx, arr, since.unwrap_or(SINCE_NOW), latency.as_secs_f64(), flags);
            CFRelease(arr);
            if stream.is_null() {
                drop(Box::from_raw(state));
                return Err(io::Error::other("FSEventStreamCreate falló"));
            }
            let queue = dispatch_queue_create(c"homesync.fsevents".as_ptr(), ptr::null());
            FSEventStreamSetDispatchQueue(stream, queue);
            if FSEventStreamStart(stream) == 0 {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                dispatch_release(queue);
                drop(Box::from_raw(state));
                return Err(io::Error::other("FSEventStreamStart falló"));
            }
            Ok(Stream { stream, queue, state })
        }
    }

    pub fn flush(&self) {
        // SAFETY: el flujo está vivo mientras exista `self`.
        unsafe { FSEventStreamFlushSync(self.stream) }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: orden documentado: parar, invalidar, liberar; después se
        // vacía la cola para que ninguna llamada en curso use el estado.
        unsafe {
            FSEventStreamStop(self.stream);
            FSEventStreamInvalidate(self.stream);
            FSEventStreamRelease(self.stream);
            dispatch_sync_f(self.queue, ptr::null_mut(), noop);
            dispatch_release(self.queue);
            drop(Box::from_raw(self.state));
        }
    }
}

pub fn current_event_id() -> u64 {
    // SAFETY: función sin argumentos.
    unsafe { FSEventsGetCurrentEventId() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc::channel;
    use std::time::Instant;

    fn wait_for(rx: &std::sync::mpsc::Receiver<Batch>, pred: impl Fn(&Event) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if let Ok(b) = rx.recv_timeout(Duration::from_millis(200))
                && b.events.iter().any(&pred)
            {
                return true;
            }
        }
        false
    }

    #[test]
    fn detecta_creacion_y_renombrado() {
        let d = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(d.path()).unwrap();
        let (tx, rx) = channel();
        let w = Stream::start(std::slice::from_ref(&root), None, Duration::from_millis(50), tx).unwrap();
        // Los cambios de este proceso se ignoran (IgnoreSelf): se escribe desde otro.
        std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("echo hola > nuevo.txt && mkdir sub && mv nuevo.txt sub/movido.txt")
            .current_dir(&root)
            .status()
            .unwrap();
        w.flush();
        assert!(wait_for(&rx, |e| e.path == root.join("sub/movido.txt") && e.flags.has(Flags::RENAMED)));
    }

    #[test]
    fn ignora_escrituras_propias() {
        let d = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(d.path()).unwrap();
        let (tx, rx) = channel();
        let w = Stream::start(std::slice::from_ref(&root), None, Duration::from_millis(50), tx).unwrap();
        fs::write(root.join("propio.txt"), b"x").unwrap();
        std::process::Command::new("/usr/bin/touch").arg(root.join("ajeno.txt")).status().unwrap();
        w.flush();
        assert!(wait_for(&rx, |e| e.path == root.join("ajeno.txt")));
        // Lo propio no aparece en ningún lote posterior.
        w.flush();
        while let Ok(b) = rx.recv_timeout(Duration::from_millis(300)) {
            assert!(b.events.iter().all(|e| e.path != root.join("propio.txt")));
        }
    }

    #[test]
    fn reanuda_desde_un_identificador() {
        let d = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(d.path()).unwrap();
        let since = current_event_id();
        // Cambio hecho "con la app cerrada".
        std::process::Command::new("/usr/bin/touch").arg(root.join("mientras-cerrada.txt")).status().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let (tx, rx) = channel();
        let _w = Stream::start(std::slice::from_ref(&root), Some(since), Duration::from_millis(50), tx).unwrap();
        let (mut seen, mut done) = (false, false);
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end && !(seen && done) {
            if let Ok(b) = rx.recv_timeout(Duration::from_millis(200)) {
                seen |= b.events.iter().any(|e| e.path == root.join("mientras-cerrada.txt"));
                done |= b.events.iter().any(|e| e.flags.has(Flags::HISTORY_DONE));
            }
        }
        assert!(seen, "no llegó el cambio hecho antes de empezar a vigilar");
        assert!(done, "no llegó el fin del historial");
    }
}
