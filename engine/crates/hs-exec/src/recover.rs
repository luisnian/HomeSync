//! Recuperación de operaciones interrumpidas (corte de luz, cierre forzado).
//!
//! Cada operación deja constancia de su fase antes de cada paso irreversible.
//! Al arrancar, las que quedaron «en curso» se completan o se deshacen para
//! que ninguna ruta quede vacía por una sustitución a medias.

use crate::cycle::{ExecError, Exec};
use hs_store::{Effects, HistoryRecord, Level, OpRow, VersionRecord};
use std::fs;
use std::path::Path;

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

impl Exec<'_, '_> {
    pub(crate) fn recover(&mut self) -> Result<(), ExecError> {
        let ops = self.store.running_ops(&self.task.id)?;
        for op in ops {
            self.tick()?;
            let (state, msg, version) = self.recover_one(&op)?;
            let mut fx = Effects::default();
            fx.history.push(HistoryRecord { level: Level::Warn, kind: "recovery", path: Some(op.path.clone()), message: msg });
            fx.versions.extend(version);
            self.store.commit(self.task, Some((op.id, state, Some("interrumpida"))), fx)?;
            self.rep.counts.recovered += 1;
        }
        Ok(())
    }

    fn recover_one(&self, op: &OpRow) -> Result<(&'static str, String, Option<VersionRecord>), ExecError> {
        let root = self.task.root(op.side).to_path_buf();
        let dst = root.join(&op.disk_path);
        let tmp = op.tmp_path.clone();
        let ver_rel = op.version_path.clone();
        let ver = ver_rel.as_ref().map(|v| root.join(v));
        let remove_tmp = || {
            if let Some(t) = &tmp {
                let _ = fs::remove_file(t);
            }
        };
        let version_record = |reason: &'static str| {
            ver_rel.as_ref().map(|v| VersionRecord {
                side: op.side,
                original: op.path.clone(),
                stored: v.clone(),
                reason,
                size: fs::metadata(root.join(v)).ok().map(|m| m.len()),
                hash: None,
            })
        };

        Ok(match (op.kind.as_str(), op.phase.as_str()) {
            ("copy", "start" | "staging" | "staged") => {
                remove_tmp();
                ("interrupted", "copia interrumpida antes de tocar el destino; se repetirá".into(), None)
            }
            ("copy", "versioning" | "old_versioned") => {
                let ver = ver.expect("fase con versión");
                match (exists(&ver), exists(&dst)) {
                    // Se apartó el antiguo y se colocó el nuevo.
                    (true, true) => {
                        remove_tmp();
                        ("recovered", "copia completada antes de la interrupción".into(), version_record("sustituido"))
                    }
                    // Se apartó el antiguo pero el nuevo no llegó a su sitio.
                    (true, false) => {
                        let t = tmp.clone().filter(|t| exists(t));
                        if let Some(t) = t {
                            hs_fs::commit(&t, &dst, true)?;
                            ("recovered", "copia completada al recuperar".into(), version_record("sustituido"))
                        } else {
                            fs::rename(&ver, &dst)?;
                            hs_fs::sync_parent(&dst);
                            ("interrupted", "copia deshecha: se restauró el archivo anterior".into(), None)
                        }
                    }
                    // El antiguo no llegó a apartarse.
                    (false, _) => {
                        remove_tmp();
                        ("interrupted", "copia interrumpida antes de tocar el destino; se repetirá".into(), None)
                    }
                }
            }
            ("delete", "deleting") => {
                let moved = ver.as_ref().is_some_and(|v| exists(v)) && !exists(&dst);
                if moved {
                    ("recovered", "eliminación completada antes de la interrupción".into(), version_record("eliminado"))
                } else {
                    ("interrupted", "eliminación interrumpida; no se borró nada".into(), None)
                }
            }
            _ => {
                remove_tmp();
                ("interrupted", format!("operación {} interrumpida en la fase {}", op.kind, op.phase), None)
            }
        })
    }
}
