-- Esquema v1 de HomeSync.
CREATE TABLE tasks (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL UNIQUE,
    mode            TEXT NOT NULL CHECK (mode IN ('one-way', 'two-way')),
    root_a          TEXT NOT NULL,
    root_b          TEXT NOT NULL,
    label_a         TEXT NOT NULL,
    label_b         TEXT NOT NULL,
    delete_policy   TEXT NOT NULL CHECK (delete_policy IN ('versions', 'keep', 'permanent')),
    retention_days  INTEGER NOT NULL,
    guard_percent   INTEGER NOT NULL,
    guard_min       INTEGER NOT NULL,
    guard_max       INTEGER NOT NULL,
    exclusions      TEXT NOT NULL,
    verify          INTEGER NOT NULL,
    paused          INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL
);

-- Último estado acordado por ruta (el «archivo» de Unison).
CREATE TABLE base_entries (
    task_id     TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    path        TEXT NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('file', 'dir')),
    size        INTEGER NOT NULL,
    hash        BLOB,
    a_mtime_ns  INTEGER NOT NULL,
    b_mtime_ns  INTEGER NOT NULL,
    synced_at   TEXT NOT NULL,
    PRIMARY KEY (task_id, path)
) WITHOUT ROWID;

CREATE TABLE cycles (
    id          INTEGER PRIMARY KEY,
    task_id     TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    started_at  TEXT NOT NULL,
    finished_at TEXT,
    dry_run     INTEGER NOT NULL,
    outcome     TEXT,
    summary     TEXT
);

-- Cola/diario de operaciones: permite recuperar un ciclo interrumpido.
CREATE TABLE operations (
    id           INTEGER PRIMARY KEY,
    task_id      TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    cycle_id     INTEGER NOT NULL REFERENCES cycles(id),
    kind         TEXT NOT NULL,
    path         TEXT NOT NULL,
    disk_path    TEXT NOT NULL,
    disk_path2   TEXT,
    side         TEXT NOT NULL CHECK (side IN ('A', 'B')),
    state        TEXT NOT NULL,
    phase        TEXT NOT NULL,
    tmp_path     TEXT,
    version_path TEXT,
    hash         BLOB,
    error        TEXT,
    started_at   TEXT NOT NULL,
    finished_at  TEXT
);
CREATE INDEX operations_running ON operations(task_id, state);

CREATE TABLE versions (
    id            INTEGER PRIMARY KEY,
    task_id       TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    side          TEXT NOT NULL CHECK (side IN ('A', 'B')),
    original_path TEXT NOT NULL,
    stored_path   TEXT NOT NULL,
    reason        TEXT NOT NULL,
    size          INTEGER,
    hash          BLOB,
    created_at    TEXT NOT NULL,
    expires_at    TEXT NOT NULL
);
CREATE INDEX versions_expiry ON versions(task_id, expires_at);

CREATE TABLE conflicts (
    id            INTEGER PRIMARY KEY,
    task_id       TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    path          TEXT NOT NULL,
    conflict_path TEXT NOT NULL,
    winner_side   TEXT NOT NULL,
    detected_at   TEXT NOT NULL,
    resolved_at   TEXT
);

-- Registro de solo añadir.
CREATE TABLE history (
    id       INTEGER PRIMARY KEY,
    ts       TEXT NOT NULL,
    task_id  TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    level    TEXT NOT NULL,
    kind     TEXT NOT NULL,
    path     TEXT,
    message  TEXT NOT NULL
);
CREATE INDEX history_task ON history(task_id, id);
