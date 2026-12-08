-- v5: copia coherente por tarea (segundos de calma del origen antes de copiar)
-- y ajustes del equipo (rutas protegidas).
ALTER TABLE tasks ADD COLUMN quiet_secs INTEGER NOT NULL DEFAULT 0;
CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
