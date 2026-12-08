//! Persistencia de HomeSync en SQLite (modo WAL, `synchronous=FULL`).
//!
//! Todo cambio del estado base que acompaña a una operación se escribe en la
//! misma transacción que marca la operación como hecha.

use hs_core::{BaseEntry, DeletePolicy, Hash, Kind, MassDeleteGuard, Mode, RelPath, Side, TaskConfig};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const MIGRATIONS: &[&str] = &[include_str!("schema.sql"), include_str!("schema_v2.sql"), include_str!("schema_v3.sql"), include_str!("schema_v4.sql"), include_str!("schema_v5.sql")];

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("SQLite: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("dato corrupto en la base de datos: {0}")]
    Corrupt(String),
    #[error("E/S: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, StoreError>;

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn days_from_now(days: u32) -> String {
    (chrono::Utc::now() + chrono::Duration::days(days as i64)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub enum BaseChange {
    Upsert(RelPath, BaseEntry),
    Remove(RelPath),
}

#[derive(Clone, Debug)]
pub struct VersionRecord {
    pub side: Side,
    pub original: RelPath,
    /// Ruta relativa a la raíz del lado.
    pub stored: PathBuf,
    pub reason: &'static str,
    pub size: Option<u64>,
    pub hash: Option<Hash>,
}

#[derive(Clone, Debug)]
pub struct ConflictRecord {
    pub path: RelPath,
    pub conflict_path: RelPath,
    pub winner: Side,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

#[derive(Clone, Debug)]
pub struct HistoryRecord {
    pub level: Level,
    pub kind: &'static str,
    pub path: Option<RelPath>,
    pub message: String,
}

/// Efectos que se guardan juntos, en una transacción.
#[derive(Default)]
pub struct Effects {
    pub base: Vec<BaseChange>,
    pub versions: Vec<VersionRecord>,
    pub conflict: Option<ConflictRecord>,
    pub history: Vec<HistoryRecord>,
}

#[derive(Clone, Debug)]
pub struct NewOp<'a> {
    pub task_id: &'a str,
    pub cycle_id: i64,
    pub kind: &'static str,
    pub path: &'a RelPath,
    pub disk_path: &'a Path,
    pub disk_path2: Option<&'a Path>,
    pub side: Side,
    /// Fase inicial y temporal ya conocidos (ahorra una transacción).
    pub phase: &'static str,
    pub tmp: Option<&'a Path>,
}

#[derive(Clone, Debug)]
pub struct OpRow {
    pub id: i64,
    pub kind: String,
    pub path: RelPath,
    pub disk_path: PathBuf,
    pub disk_path2: Option<PathBuf>,
    pub side: Side,
    pub phase: String,
    pub tmp_path: Option<PathBuf>,
    pub version_path: Option<PathBuf>,
    pub hash: Option<Hash>,
}

#[derive(Clone, Debug)]
pub struct StoredVersion {
    pub id: i64,
    pub side: Side,
    pub original: String,
    pub stored: PathBuf,
    pub reason: String,
    pub created_at: String,
    pub expires_at: String,
}

#[derive(Clone, Debug)]
pub struct StoredConflict {
    pub id: i64,
    pub path: String,
    pub conflict_path: String,
    pub winner: String,
    pub detected_at: String,
}

#[derive(Clone, Debug)]
pub struct StoredEvent {
    pub seq: i64,
    pub ts: String,
    pub task_id: String,
    pub task_name: String,
    pub kind: String,
    pub message: String,
    pub count: u64,
}

#[derive(Clone, Debug)]
pub struct StoredHistory {
    pub ts: String,
    pub level: String,
    pub kind: String,
    pub path: Option<String>,
    pub message: String,
}

pub struct Store {
    conn: Connection,
    path: Option<PathBuf>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn, Some(path.to_path_buf()))
    }

    pub fn open_in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(conn: Connection, path: Option<PathBuf>) -> Result<Store> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        let mut s = Store { conn, path };
        s.migrate()?;
        Ok(s)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn migrate(&mut self) -> Result<()> {
        let version: i64 = self.conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            let tx = self.conn.transaction()?;
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (i + 1) as i64)?;
            tx.commit()?;
        }
        Ok(())
    }

    // ---- Tareas -------------------------------------------------------

    pub fn insert_task(&self, t: &TaskConfig) -> Result<()> {
        self.conn.execute(
            "INSERT INTO tasks (id, name, mode, root_a, root_b, label_a, label_b, delete_policy, retention_days,
                guard_percent, guard_min, guard_max, exclusions, verify, created_at, quiet_secs)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                t.id,
                t.name,
                t.mode.as_str(),
                path_str(&t.root_a)?,
                path_str(&t.root_b)?,
                t.label_a,
                t.label_b,
                t.delete_policy.as_str(),
                t.retention_days,
                t.guard.max_percent,
                t.guard.min_count as i64,
                t.guard.max_count as i64,
                serde_json::to_string(&t.exclusions).expect("serializable"),
                t.verify_after_copy,
                now(),
                t.quiet_secs as i64,
            ],
        )?;
        Ok(())
    }

    pub fn tasks(&self) -> Result<Vec<TaskConfig>> {
        let mut st = self.conn.prepare(&format!("{TASK_SELECT} ORDER BY name"))?;
        let rows = st.query_map([], task_row)?;
        rows.map(|r| r?.map_err(StoreError::Corrupt)).collect()
    }

    pub fn task_by_name(&self, name: &str) -> Result<Option<TaskConfig>> {
        let mut st = self.conn.prepare(&format!("{TASK_SELECT} WHERE name = ?1"))?;
        match st.query_row([name], task_row).optional()? {
            Some(r) => Ok(Some(r.map_err(StoreError::Corrupt)?)),
            None => Ok(None),
        }
    }

    pub fn is_paused(&self, task_id: &str) -> Result<bool> {
        Ok(self.conn.query_row("SELECT paused FROM tasks WHERE id = ?1", [task_id], |r| r.get(0))?)
    }

    /// Pausa o reanuda una tarea. Devuelve `false` si no existe.
    pub fn set_paused(&self, task_id: &str, paused: bool) -> Result<bool> {
        Ok(self.conn.execute("UPDATE tasks SET paused = ?2 WHERE id = ?1", params![task_id, paused])? > 0)
    }

    /// Fecha y resultado del último ciclo terminado (no simulado).
    pub fn last_cycle(&self, task_id: &str) -> Result<Option<(String, String)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT finished_at, outcome FROM cycles WHERE task_id = ?1 AND dry_run = 0 AND finished_at IS NOT NULL
                 ORDER BY id DESC LIMIT 1",
                [task_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    // ---- Estado base --------------------------------------------------

    pub fn load_base(&self, task_id: &str) -> Result<BTreeMap<RelPath, BaseEntry>> {
        let mut st = self
            .conn
            .prepare("SELECT path, kind, size, hash, a_mtime_ns, b_mtime_ns, a_file_id, b_file_id FROM base_entries WHERE task_id = ?1")?;
        let mut out = BTreeMap::new();
        let mut rows = st.query([task_id])?;
        while let Some(r) = rows.next()? {
            let p: String = r.get(0)?;
            let k: String = r.get(1)?;
            let path = RelPath::new(&p).map_err(|e| StoreError::Corrupt(format!("{p}: {e}")))?;
            let kind = Kind::parse(&k).ok_or_else(|| StoreError::Corrupt(format!("tipo {k}")))?;
            let hash: Option<Vec<u8>> = r.get(3)?;
            out.insert(
                path,
                BaseEntry {
                    kind,
                    size: r.get::<_, i64>(2)? as u64,
                    hash: hash.as_deref().and_then(Hash::from_slice),
                    a_mtime_ns: r.get(4)?,
                    b_mtime_ns: r.get(5)?,
                    a_file_id: r.get::<_, Option<i64>>(6)?.map(|v| v as u64),
                    b_file_id: r.get::<_, Option<i64>>(7)?.map(|v| v as u64),
                },
            );
        }
        Ok(out)
    }

    pub fn load_base_entry(&self, task_id: &str, path: &RelPath) -> Result<Option<BaseEntry>> {
        // Consulta puntual; reutiliza la carga completa por sencillez del mapeo.
        let mut st = self.conn.prepare(
            "SELECT kind, size, hash, a_mtime_ns, b_mtime_ns, a_file_id, b_file_id FROM base_entries
             WHERE task_id = ?1 AND path = ?2",
        )?;
        let r = st
            .query_row(params![task_id, path.as_str()], |r| {
                let k: String = r.get(0)?;
                let hash: Option<Vec<u8>> = r.get(2)?;
                Ok((k, r.get::<_, i64>(1)?, hash, r.get(3)?, r.get(4)?, r.get::<_, Option<i64>>(5)?, r.get::<_, Option<i64>>(6)?))
            })
            .optional()?;
        Ok(match r {
            None => None,
            Some((k, size, hash, am, bm, af, bf)) => Some(BaseEntry {
                kind: Kind::parse(&k).ok_or_else(|| StoreError::Corrupt(format!("tipo {k}")))?,
                size: size as u64,
                hash: hash.as_deref().and_then(Hash::from_slice),
                a_mtime_ns: am,
                b_mtime_ns: bm,
                a_file_id: af.map(|v| v as u64),
                b_file_id: bf.map(|v| v as u64),
            }),
        })
    }

    // ---- Ciclos -------------------------------------------------------

    pub fn begin_cycle(&self, task_id: &str, dry_run: bool) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO cycles (task_id, started_at, dry_run) VALUES (?1, ?2, ?3)",
            params![task_id, now(), dry_run],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn finish_cycle(&self, id: i64, outcome: &str, summary: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE cycles SET finished_at = ?2, outcome = ?3, summary = ?4 WHERE id = ?1",
            params![id, now(), outcome, summary],
        )?;
        Ok(())
    }

    // ---- Operaciones --------------------------------------------------

    pub fn begin_op(&self, op: &NewOp) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO operations (task_id, cycle_id, kind, path, disk_path, disk_path2, side, state, phase, tmp_path, started_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'running', ?9, ?10, ?8)",
            params![
                op.task_id,
                op.cycle_id,
                op.kind,
                op.path.as_str(),
                path_str(op.disk_path)?,
                op.disk_path2.map(path_str).transpose()?,
                op.side.as_str(),
                now(),
                op.phase,
                op.tmp.map(path_str).transpose()?
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn set_phase(&self, id: i64, phase: &str, tmp: Option<&Path>, version: Option<&Path>, hash: Option<Hash>) -> Result<()> {
        self.conn.execute(
            "UPDATE operations SET phase = ?2,
                tmp_path = COALESCE(?3, tmp_path),
                version_path = COALESCE(?4, version_path),
                hash = COALESCE(?5, hash)
             WHERE id = ?1",
            params![
                id,
                phase,
                tmp.map(path_str).transpose()?,
                version.map(path_str).transpose()?,
                hash.map(|h| h.0.to_vec())
            ],
        )?;
        Ok(())
    }

    pub fn running_ops(&self, task_id: &str) -> Result<Vec<OpRow>> {
        let mut st = self.conn.prepare(
            "SELECT id, kind, path, disk_path, disk_path2, side, phase, tmp_path, version_path, hash
             FROM operations WHERE task_id = ?1 AND state = 'running' ORDER BY id",
        )?;
        let mut out = Vec::new();
        let mut rows = st.query([task_id])?;
        while let Some(r) = rows.next()? {
            let p: String = r.get(2)?;
            let side: String = r.get(5)?;
            let hash: Option<Vec<u8>> = r.get(9)?;
            out.push(OpRow {
                id: r.get(0)?,
                kind: r.get(1)?,
                path: RelPath::new(&p).map_err(|e| StoreError::Corrupt(e.to_string()))?,
                disk_path: PathBuf::from(r.get::<_, String>(3)?),
                disk_path2: r.get::<_, Option<String>>(4)?.map(PathBuf::from),
                side: Side::parse(&side).ok_or_else(|| StoreError::Corrupt(side.clone()))?,
                phase: r.get(6)?,
                tmp_path: r.get::<_, Option<String>>(7)?.map(PathBuf::from),
                version_path: r.get::<_, Option<String>>(8)?.map(PathBuf::from),
                hash: hash.as_deref().and_then(Hash::from_slice),
            });
        }
        Ok(out)
    }

    /// Cierra una operación y guarda sus efectos en la misma transacción.
    /// Con `op_id = None` solo guarda los efectos.
    pub fn commit(&mut self, task: &TaskConfig, op: Option<(i64, &str, Option<&str>)>, fx: Effects) -> Result<()> {
        self.commit_ops(task, op.as_slice(), fx)
    }

    /// Registra en el diario varias operaciones de una vez (una sola transacción).
    pub fn begin_ops(&mut self, ops: &[NewOp]) -> Result<Vec<i64>> {
        let tx = self.conn.transaction()?;
        let mut ids = Vec::with_capacity(ops.len());
        {
            let mut st = tx.prepare(
                "INSERT INTO operations (task_id, cycle_id, kind, path, disk_path, disk_path2, side, state, phase, tmp_path, started_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'running', ?9, ?10, ?8)",
            )?;
            let ts = now();
            for op in ops {
                st.execute(params![
                    op.task_id,
                    op.cycle_id,
                    op.kind,
                    op.path.as_str(),
                    path_str(op.disk_path)?,
                    op.disk_path2.map(path_str).transpose()?,
                    op.side.as_str(),
                    ts,
                    op.phase,
                    op.tmp.map(path_str).transpose()?
                ])?;
                ids.push(tx.last_insert_rowid());
            }
        }
        tx.commit()?;
        Ok(ids)
    }

    /// Como `commit`, cerrando varias operaciones del diario en la misma transacción.
    pub fn commit_ops(&mut self, task: &TaskConfig, ops: &[(i64, &str, Option<&str>)], fx: Effects) -> Result<()> {
        let tx = self.conn.transaction()?;
        let ts = now();
        for (id, state, error) in ops {
            tx.execute(
                "UPDATE operations SET state = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
                params![id, state, error, ts],
            )?;
        }
        for c in &fx.base {
            match c {
                BaseChange::Upsert(p, e) => {
                    tx.execute(
                        "INSERT INTO base_entries (task_id, path, kind, size, hash, a_mtime_ns, b_mtime_ns, synced_at,
                            a_file_id, b_file_id)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                         ON CONFLICT (task_id, path) DO UPDATE SET kind = excluded.kind, size = excluded.size,
                            hash = excluded.hash, a_mtime_ns = excluded.a_mtime_ns, b_mtime_ns = excluded.b_mtime_ns,
                            synced_at = excluded.synced_at, a_file_id = excluded.a_file_id, b_file_id = excluded.b_file_id",
                        params![
                            task.id,
                            p.as_str(),
                            e.kind.as_str(),
                            e.size as i64,
                            e.hash.map(|h| h.0.to_vec()),
                            e.a_mtime_ns,
                            e.b_mtime_ns,
                            ts,
                            e.a_file_id.map(|v| v as i64),
                            e.b_file_id.map(|v| v as i64)
                        ],
                    )?;
                }
                BaseChange::Remove(p) => {
                    tx.execute("DELETE FROM base_entries WHERE task_id = ?1 AND path = ?2", params![task.id, p.as_str()])?;
                }
            }
        }
        for v in &fx.versions {
            tx.execute(
                "INSERT INTO versions (task_id, side, original_path, stored_path, reason, size, hash, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    task.id,
                    v.side.as_str(),
                    v.original.as_str(),
                    path_str(&v.stored)?,
                    v.reason,
                    v.size.map(|s| s as i64),
                    v.hash.map(|h| h.0.to_vec()),
                    ts,
                    days_from_now(task.retention_days)
                ],
            )?;
        }
        if let Some(c) = &fx.conflict {
            tx.execute(
                "INSERT INTO conflicts (task_id, path, conflict_path, winner_side, detected_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![task.id, c.path.as_str(), c.conflict_path.as_str(), c.winner.as_str(), ts],
            )?;
        }
        for h in &fx.history {
            tx.execute(
                "INSERT INTO history (ts, task_id, level, kind, path, message) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![ts, task.id, h.level.as_str(), h.kind, h.path.as_ref().map(|p| p.as_str()), h.message],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn log(&mut self, task: &TaskConfig, level: Level, kind: &'static str, path: Option<&RelPath>, message: String) -> Result<()> {
        self.commit(
            task,
            None,
            Effects { history: vec![HistoryRecord { level, kind, path: path.cloned(), message }], ..Default::default() },
        )
    }

    // ---- Versiones, conflictos, historial ------------------------------

    pub fn versions(&self, task_id: &str) -> Result<Vec<StoredVersion>> {
        self.query_versions(task_id, None)
    }

    pub fn expired_versions(&self, task_id: &str, at: &str) -> Result<Vec<StoredVersion>> {
        self.query_versions(task_id, Some(at))
    }

    fn query_versions(&self, task_id: &str, expired_at: Option<&str>) -> Result<Vec<StoredVersion>> {
        let sql = if expired_at.is_some() {
            "SELECT id, side, original_path, stored_path, reason, created_at, expires_at FROM versions
             WHERE task_id = ?1 AND expires_at < ?2 ORDER BY id"
        } else {
            "SELECT id, side, original_path, stored_path, reason, created_at, expires_at FROM versions
             WHERE task_id = ?1 AND ?2 IS NULL ORDER BY id DESC"
        };
        let mut st = self.conn.prepare(sql)?;
        let mut out = Vec::new();
        let mut rows = st.query(params![task_id, expired_at])?;
        while let Some(r) = rows.next()? {
            let side: String = r.get(1)?;
            out.push(StoredVersion {
                id: r.get(0)?,
                side: Side::parse(&side).ok_or_else(|| StoreError::Corrupt(side.clone()))?,
                original: r.get(2)?,
                stored: PathBuf::from(r.get::<_, String>(3)?),
                reason: r.get(4)?,
                created_at: r.get(5)?,
                expires_at: r.get(6)?,
            });
        }
        Ok(out)
    }

    pub fn delete_version(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM versions WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn conflicts(&self, task_id: &str) -> Result<Vec<StoredConflict>> {
        let mut st = self.conn.prepare(
            "SELECT id, path, conflict_path, winner_side, detected_at FROM conflicts
             WHERE task_id = ?1 AND resolved_at IS NULL ORDER BY id",
        )?;
        let rows = st.query_map([task_id], |r| {
            Ok(StoredConflict { id: r.get(0)?, path: r.get(1)?, conflict_path: r.get(2)?, winner: r.get(3)?, detected_at: r.get(4)? })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Un conflicto abierto de la tarea, por id.
    pub fn open_conflict(&self, task_id: &str, id: i64) -> Result<Option<StoredConflict>> {
        Ok(self.conflicts(task_id)?.into_iter().find(|c| c.id == id))
    }

    pub fn resolve_conflict(&self, id: i64, resolution: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE conflicts SET resolved_at = ?2, resolution = ?3 WHERE id = ?1",
            params![id, now(), resolution],
        )?;
        Ok(())
    }

    pub fn version(&self, task_id: &str, id: i64) -> Result<Option<StoredVersion>> {
        Ok(self.versions(task_id)?.into_iter().find(|v| v.id == id))
    }

    /// Archivos en el estado base (lo sincronizado).
    pub fn count_base_files(&self, task_id: &str) -> Result<u64> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM base_entries WHERE task_id = ?1 AND kind = 'file'",
            [task_id],
            |r| r.get(0),
        )?;
        Ok(n as u64)
    }

    // ---- Ajustes del equipo ---------------------------------------------

    /// Rutas protegidas: solo pueden ser origen de una tarea en un sentido.
    pub fn protected_roots(&self) -> Result<Vec<PathBuf>> {
        let v: Option<String> =
            self.conn.query_row("SELECT value FROM settings WHERE key = 'protected'", [], |r| r.get(0)).optional()?;
        match v {
            None => Ok(Vec::new()),
            Some(s) => {
                let list: Vec<String> = serde_json::from_str(&s).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                Ok(list.into_iter().map(PathBuf::from).collect())
            }
        }
    }

    /// Guarda cada ruta tal cual y, si se puede resolver, también resuelta
    /// (en macOS /var es /private/var): así las comprobaciones no tienen que
    /// tocar el disco, que en un volumen de red dormido puede tardar mucho.
    pub fn set_protected_roots(&self, roots: &[PathBuf]) -> Result<()> {
        let mut all: Vec<PathBuf> = Vec::new();
        for r in roots {
            for p in [Some(r.clone()), std::fs::canonicalize(r).ok()].into_iter().flatten() {
                if !all.contains(&p) {
                    all.push(p);
                }
            }
        }
        let list: Vec<String> = all.iter().map(|p| path_str(p)).collect::<Result<_>>()?;
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES ('protected', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [serde_json::to_string(&list).expect("serializable")],
        )?;
        Ok(())
    }

    /// Cambia los datos editables de una tarea (no sus carpetas ni su modo).
    pub fn update_task(&self, t: &TaskConfig) -> Result<()> {
        self.conn.execute(
            "UPDATE tasks SET name = ?2, label_a = ?3, label_b = ?4, delete_policy = ?5, retention_days = ?6,
                exclusions = ?7, quiet_secs = ?8, guard_percent = ?9, guard_max = ?10 WHERE id = ?1",
            params![
                t.id,
                t.name,
                t.label_a,
                t.label_b,
                t.delete_policy.as_str(),
                t.retention_days,
                serde_json::to_string(&t.exclusions).expect("serializable"),
                t.quiet_secs as i64,
                t.guard.max_percent,
                t.guard.max_count as i64
            ],
        )?;
        Ok(())
    }

    /// Borra la tarea y todo su registro (no toca ningún archivo).
    pub fn remove_task(&mut self, task_id: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        for table in ["operations", "versions", "conflicts", "history", "base_entries", "cycles"] {
            tx.execute(&format!("DELETE FROM {table} WHERE task_id = ?1"), [task_id])?;
        }
        tx.execute("DELETE FROM tasks WHERE id = ?1", [task_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn history(&self, task_id: &str, limit: u32) -> Result<Vec<StoredHistory>> {
        let mut st = self.conn.prepare(
            "SELECT ts, level, kind, path, message FROM history WHERE task_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = st.query_map(params![task_id, limit], |r| {
            Ok(StoredHistory { ts: r.get(0)?, level: r.get(1)?, kind: r.get(2)?, path: r.get(3)?, message: r.get(4)? })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Guarda un aviso para la app y devuelve su número.
    pub fn add_event(&self, task_id: &str, task_name: &str, kind: &str, message: &str, count: u64) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO events (ts, task_id, task_name, kind, message, count) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![now(), task_id, task_name, kind, message, count as i64],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Avisos posteriores a `seq`, en orden.
    pub fn events_since(&self, seq: i64, limit: u32) -> Result<Vec<StoredEvent>> {
        let mut st = self.conn.prepare(
            "SELECT seq, ts, task_id, task_name, kind, message, count FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let rows = st.query_map(params![seq, limit], |r| {
            Ok(StoredEvent {
                seq: r.get(0)?,
                ts: r.get(1)?,
                task_id: r.get(2)?,
                task_name: r.get(3)?,
                kind: r.get(4)?,
                message: r.get(5)?,
                count: r.get::<_, i64>(6)? as u64,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Número del último aviso (0 si no hay ninguno).
    pub fn last_event_seq(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM events", [], |r| r.get(0))?)
    }

    /// Cuenta operaciones por estado (para pruebas y diagnóstico).
    pub fn count_ops(&self, task_id: &str, state: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM operations WHERE task_id = ?1 AND state = ?2",
            params![task_id, state],
            |r| r.get(0),
        )?)
    }
}

fn path_str(p: &Path) -> Result<String> {
    p.to_str()
        .map(str::to_string)
        .ok_or_else(|| StoreError::Corrupt(format!("ruta no UTF-8: {}", p.display())))
}

const TASK_SELECT: &str = "SELECT id, name, mode, root_a, root_b, label_a, label_b, delete_policy, retention_days,
    guard_percent, guard_min, guard_max, exclusions, verify, quiet_secs FROM tasks";

fn task_row(r: &rusqlite::Row) -> rusqlite::Result<std::result::Result<TaskConfig, String>> {
    let mode: String = r.get(2)?;
    let policy: String = r.get(7)?;
    let excl: String = r.get(12)?;
    Ok((|| {
        Ok(TaskConfig {
            id: r.get(0).map_err(|e| e.to_string())?,
            name: r.get(1).map_err(|e| e.to_string())?,
            mode: Mode::parse(&mode).ok_or(format!("modo {mode}"))?,
            root_a: PathBuf::from(r.get::<_, String>(3).map_err(|e| e.to_string())?),
            root_b: PathBuf::from(r.get::<_, String>(4).map_err(|e| e.to_string())?),
            label_a: r.get(5).map_err(|e| e.to_string())?,
            label_b: r.get(6).map_err(|e| e.to_string())?,
            delete_policy: DeletePolicy::parse(&policy).ok_or(format!("política {policy}"))?,
            retention_days: r.get(8).map_err(|e| e.to_string())?,
            guard: MassDeleteGuard {
                max_percent: r.get(9).map_err(|e| e.to_string())?,
                min_count: r.get::<_, i64>(10).map_err(|e| e.to_string())? as u64,
                max_count: r.get::<_, i64>(11).map_err(|e| e.to_string())? as u64,
            },
            exclusions: serde_json::from_str(&excl).map_err(|e| e.to_string())?,
            verify_after_copy: r.get(13).map_err(|e| e.to_string())?,
            quiet_secs: r.get::<_, i64>(14).map_err(|e| e.to_string())? as u64,
        })
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task() -> TaskConfig {
        TaskConfig {
            id: "t1".into(),
            name: "Fotos".into(),
            mode: Mode::TwoWay,
            root_a: "/a".into(),
            root_b: "/b".into(),
            label_a: "MacBook".into(),
            label_b: "NAS".into(),
            delete_policy: DeletePolicy::MoveToVersions,
            retention_days: 30,
            guard: MassDeleteGuard::default(),
            exclusions: vec!["*.tmp".into()],
            verify_after_copy: true,
            quiet_secs: 0,
        }
    }

    #[test]
    fn protegidas_y_copia_coherente() {
        let d = tempfile::tempdir().unwrap();
        let s = Store::open(&d.path().join("hs.db")).unwrap();
        assert!(s.protected_roots().unwrap().is_empty());
        s.set_protected_roots(&["/Volumes/TM".into(), "/Volumes/Backup_LR".into()]).unwrap();
        assert_eq!(s.protected_roots().unwrap().len(), 2);
        let mut t = task();
        t.quiet_secs = 900;
        s.insert_task(&t).unwrap();
        assert_eq!(s.tasks().unwrap()[0].quiet_secs, 900);
    }

    #[test]
    fn tareas_base_y_operaciones() {
        let d = tempfile::tempdir().unwrap();
        let mut s = Store::open(&d.path().join("db/homesync.db")).unwrap();
        let t = task();
        s.insert_task(&t).unwrap();
        assert_eq!(s.task_by_name("Fotos").unwrap().unwrap(), t);
        assert!(s.insert_task(&t).is_err(), "nombre único");

        let p = RelPath::new("a/b.txt").unwrap();
        let cyc = s.begin_cycle(&t.id, false).unwrap();
        let op = s
            .begin_op(&NewOp {
                task_id: &t.id,
                cycle_id: cyc,
                kind: "copy",
                path: &p,
                disk_path: Path::new("a/b.txt"),
                disk_path2: None,
                side: Side::B,
                phase: "start",
                tmp: None,
            })
            .unwrap();
        s.set_phase(op, "staged", Some(Path::new("/b/.homesync/tmp/1.tmp")), None, Some(Hash([1; 32]))).unwrap();
        assert_eq!(s.running_ops(&t.id).unwrap().len(), 1);

        let e = BaseEntry { kind: Kind::File, size: 3, hash: Some(Hash([1; 32])), a_mtime_ns: 5, b_mtime_ns: 6, a_file_id: Some(7), b_file_id: None };
        s.commit(&t, Some((op, "done", None)), Effects { base: vec![BaseChange::Upsert(p.clone(), e.clone())], ..Default::default() })
            .unwrap();
        assert!(s.running_ops(&t.id).unwrap().is_empty());
        assert_eq!(s.load_base(&t.id).unwrap()[&p], e);

        s.commit(&t, None, Effects { base: vec![BaseChange::Remove(p.clone())], ..Default::default() }).unwrap();
        assert!(s.load_base(&t.id).unwrap().is_empty());

        // Reabrir no repite migraciones.
        drop(s);
        let s = Store::open(&d.path().join("db/homesync.db")).unwrap();
        assert_eq!(s.tasks().unwrap().len(), 1);
    }
}
