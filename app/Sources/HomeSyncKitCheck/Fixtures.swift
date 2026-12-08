// Respuestas reales de homesyncd (capturadas con `homesync rpc`), para
// comprobar que la app las entiende sin necesidad de servicio.

enum Fixture {
    static let status = """
    {"protocol": 1, "version": "0.1.0", "exe": "/Applications/HomeSync.app/Contents/MacOS/homesyncd",
     "exe_mtime_ms": 1796680000123, "pid": 812, "tasks": [
      {"blocked": [["Fotos/a.lrcat-wal", "en uso"]], "errors": [], "files": 2,
       "id": "1516aeba", "label_a": "Mac", "label_b": "NAS",
       "last_counts": {"adopted": 0, "conflicts": 0, "copied": 2, "deleted": 0, "renamed": 0},
       "last_cycle_at": "2026-12-07T21:43:50.509Z", "message": null, "mode": "two-way",
       "name": "prueba", "paused": false, "progress_done": 30, "progress_total": 120,
       "root_a": "/tmp/A", "root_b": "/tmp/B", "state": "sincronizando"},
      {"blocked": [], "errors": [], "files": 0, "id": "nueva", "label_a": "A", "label_b": "B",
       "last_counts": null, "last_cycle_at": null, "message": "en pausa", "mode": "one-way",
       "name": "nueva", "paused": true, "progress_done": null, "progress_total": null,
       "root_a": "/tmp/C", "root_b": "/tmp/D", "state": "pausada",
       "guard_deletes": 25, "guard_total": 30}
    ]}
    """

    static let taskList = """
    [{"delete_policy": "versions", "exclusions": [".DS_Store", "*.tmp"], "id": "1516aeba",
      "label_a": "Mac", "label_b": "NAS", "mode": "two-way", "name": "prueba",
      "retention_days": 30, "root_a": "/tmp/A", "root_b": "/tmp/B"}]
    """

    static let plan = """
    {"actions": [
      {"action": "copiar Mac → NAS", "kind": "copy", "path": "a.txt", "size": 4, "to": "B"},
      {"action": "crear carpeta en NAS", "kind": "mkdir", "path": "Fotos", "size": null, "to": "B"},
      {"action": "conflicto", "kind": "conflict", "path": "b.txt", "size": 7, "to": null}],
     "already_equal": 3, "blocked": [{"path": "x.lrcat", "reason": "en uso"}], "outcome": "DryRun"}
    """

    static let conflicts = """
    [{"conflict_path": "b (conflicto Mac 2026-12-07 22.43.55).txt",
      "copy_a": "/tmp/A/b (conflicto Mac 2026-12-07 22.43.55).txt",
      "detected_at": "2026-12-07T21:43:55.728Z", "id": 1, "label_a": "Mac", "label_b": "NAS",
      "path": "b.txt", "path_a": "/tmp/A/b.txt", "task": "prueba", "winner": "B"}]
    """

    static let versions = """
    [{"created_at": "2026-12-07T21:43:55.732Z", "expires_at": "2027-01-06T21:43:55.732Z",
      "id": 1, "original": "a.txt", "reason": "eliminado", "side": "A",
      "stored": "/tmp/A/.homesync/versions/2026-12-07/224355-6/a.txt"}]
    """

    static let events = """
    {"last_seq": 6, "events": [
      {"seq": 2, "ts": "2026-12-07T22:01:00.000Z", "task_id": "t1", "task_name": "Fotos", "kind": "conflict", "message": "un archivo cambió en los dos lados", "count": 1},
      {"seq": 3, "ts": "2026-12-07T22:01:01.000Z", "task_id": "t1", "task_name": "Fotos", "kind": "conflict", "message": "2 archivos cambiaron en los dos lados", "count": 2},
      {"seq": 4, "ts": "2026-12-07T22:02:00.000Z", "task_id": "t2", "task_name": "Docs", "kind": "guard", "message": "se eliminarían 25 de 30 archivos; HomeSync espera tu confirmación", "count": 25},
      {"seq": 5, "ts": "2026-12-07T22:03:00.000Z", "task_id": "t1", "task_name": "Fotos", "kind": "nuevo-tipo", "message": "algo que la app aún no conoce", "count": 1},
      {"seq": 6, "ts": "2026-12-07T22:04:00.000Z", "task_id": "t2", "task_name": "Docs", "kind": "recovered", "message": "vuelve a estar al día", "count": 1}]}
    """

    static let history = """
    [{"kind": "delete", "level": "info", "message": "eliminado en Mac (guardado en versiones)",
      "path": "a.txt", "ts": "2026-12-07T21:43:55.732Z"},
     {"kind": "cycle", "level": "info", "message": "ciclo completo", "path": null,
      "ts": "2026-12-07T21:43:55.700Z"}]
    """
}
