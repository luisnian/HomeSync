-- v4: avisos para la app (conflictos, borrados retenidos, errores, volúmenes
-- ausentes y recuperaciones). Numerados para que la app no repita ninguno.
CREATE TABLE events (
    seq       INTEGER PRIMARY KEY AUTOINCREMENT,
    ts        TEXT NOT NULL,
    task_id   TEXT NOT NULL,
    task_name TEXT NOT NULL,
    kind      TEXT NOT NULL,
    message   TEXT NOT NULL,
    count     INTEGER NOT NULL DEFAULT 1
);
