CREATE TABLE IF NOT EXISTS roots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    path TEXT NOT NULL,
    path_id TEXT NOT NULL UNIQUE
);

CREATE TABLE IF NOT EXISTS files (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    root_id INTEGER NOT NULL REFERENCES roots(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    path_id TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    name_key TEXT NOT NULL,
    path_key TEXT NOT NULL,
    extension TEXT NOT NULL,
    category TEXT NOT NULL,
    size INTEGER NOT NULL,
    modified INTEGER NOT NULL,
    status TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT ''
);

CREATE INDEX IF NOT EXISTS files_root ON files(root_id, status);
CREATE INDEX IF NOT EXISTS files_status ON files(status, id);
CREATE INDEX IF NOT EXISTS files_category ON files(category, modified DESC);
CREATE INDEX IF NOT EXISTS files_modified ON files(modified DESC, id DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS names_fts USING fts5(
    name_key, path_key, content='files', content_rowid='id', tokenize='trigram'
);

CREATE TRIGGER IF NOT EXISTS files_insert AFTER INSERT ON files BEGIN
    INSERT INTO names_fts(rowid, name_key, path_key) VALUES(new.id, new.name_key, new.path_key);
END;
CREATE TRIGGER IF NOT EXISTS files_delete AFTER DELETE ON files BEGIN
    INSERT INTO names_fts(names_fts, rowid, name_key, path_key)
    VALUES('delete', old.id, old.name_key, old.path_key);
END;
CREATE TRIGGER IF NOT EXISTS files_update AFTER UPDATE OF name_key, path_key ON files
WHEN old.name_key <> new.name_key OR old.path_key <> new.path_key BEGIN
    INSERT INTO names_fts(names_fts, rowid, name_key, path_key)
    VALUES('delete', old.id, old.name_key, old.path_key);
    INSERT INTO names_fts(rowid, name_key, path_key) VALUES(new.id, new.name_key, new.path_key);
END;

CREATE TABLE IF NOT EXISTS chunks (
    id INTEGER PRIMARY KEY,
    file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    location TEXT NOT NULL,
    body TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS chunks_file ON chunks(file_id, id);

CREATE VIRTUAL TABLE IF NOT EXISTS body_fts USING fts5(
    tokens, pairs, tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS chunks_delete AFTER DELETE ON chunks BEGIN
    DELETE FROM body_fts WHERE rowid = old.id;
END;
