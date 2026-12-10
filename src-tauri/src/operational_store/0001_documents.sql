CREATE TABLE IF NOT EXISTS schema_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    version INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS operational_documents (
    project_key TEXT NOT NULL,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL,
    source_path TEXT,
    imported_at TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (project_key, kind)
);

INSERT OR IGNORE INTO schema_meta (id, version) VALUES (1, 0);
