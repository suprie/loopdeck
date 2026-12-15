CREATE TABLE projects (
    id TEXT NOT NULL PRIMARY KEY,
    locator TEXT NOT NULL UNIQUE
);

CREATE TABLE runs (
    id TEXT NOT NULL PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects (id),
    kind TEXT NOT NULL CHECK (kind IN ('interactive', 'queued', 'multi-agent')),
    status TEXT NOT NULL CHECK (status IN (
        'unknown', 'queued', 'running', 'waiting', 'parked', 'cancelled',
        'killed', 'interrupted', 'delivered', 'completed', 'failed'
    )),
    revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at TEXT NOT NULL
);

CREATE INDEX runs_by_project ON runs (project_id);

CREATE TABLE phases (
    run_id TEXT NOT NULL REFERENCES runs (id),
    phase_id TEXT NOT NULL,
    attempt INTEGER NOT NULL CHECK (attempt >= 0),
    status TEXT NOT NULL CHECK (status IN (
        'unknown', 'queued', 'running', 'waiting', 'parked', 'cancelled',
        'killed', 'interrupted', 'delivered', 'completed', 'failed'
    )),
    updated_at TEXT NOT NULL,
    PRIMARY KEY (run_id, phase_id, attempt)
);

CREATE TABLE sessions (
    run_id TEXT NOT NULL REFERENCES runs (id),
    session_key TEXT NOT NULL,
    session_id TEXT,
    phase_id TEXT,
    phase_attempt INTEGER,
    transcript_path TEXT,
    archived_at TEXT,
    PRIMARY KEY (run_id, session_key),
    CHECK ((phase_id IS NULL) = (phase_attempt IS NULL)),
    FOREIGN KEY (run_id, phase_id, phase_attempt)
        REFERENCES phases (run_id, phase_id, attempt)
);

CREATE TABLE decisions (
    run_id TEXT NOT NULL REFERENCES runs (id),
    id TEXT NOT NULL,
    phase_id TEXT,
    phase_attempt INTEGER,
    request_id TEXT,
    status TEXT NOT NULL CHECK (status IN (
        'pending', 'answered', 'rejected', 'cancelled', 'expired'
    )),
    payload_json TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (run_id, id),
    CHECK ((phase_id IS NULL) = (phase_attempt IS NULL)),
    FOREIGN KEY (run_id, phase_id, phase_attempt)
        REFERENCES phases (run_id, phase_id, attempt)
);

CREATE TABLE delivery_evidence (
    run_id TEXT NOT NULL REFERENCES runs (id),
    id TEXT NOT NULL,
    phase_id TEXT,
    phase_attempt INTEGER,
    status TEXT NOT NULL CHECK (status IN ('pending', 'verified', 'failed')),
    evidence_json TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (run_id, id),
    CHECK ((phase_id IS NULL) = (phase_attempt IS NULL)),
    FOREIGN KEY (run_id, phase_id, phase_attempt)
        REFERENCES phases (run_id, phase_id, attempt)
);

CREATE TABLE applied_commands (
    run_id TEXT NOT NULL REFERENCES runs (id),
    command_key TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK (revision >= 0),
    PRIMARY KEY (run_id, command_key)
);

CREATE TABLE import_provenance (
    project_id TEXT NOT NULL REFERENCES projects (id),
    source_path TEXT NOT NULL,
    source_sha256 TEXT NOT NULL,
    mapping_version INTEGER NOT NULL CHECK (mapping_version > 0),
    imported_at TEXT NOT NULL,
    PRIMARY KEY (project_id, source_path, source_sha256, mapping_version)
);
