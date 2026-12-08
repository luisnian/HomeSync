-- v2: inodo por lado para detectar renombrados.
ALTER TABLE base_entries ADD COLUMN a_file_id INTEGER;
ALTER TABLE base_entries ADD COLUMN b_file_id INTEGER;
