CREATE TABLE permission_decisions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_key TEXT NOT NULL,
    run_id TEXT NOT NULL,
    phase_id TEXT NOT NULL,
    phase_attempt INTEGER NOT NULL CHECK (phase_attempt >= 0),
    request_id TEXT NOT NULL,
    provider TEXT NOT NULL CHECK (provider IN ('claude', 'codex')),
    tool_name TEXT NOT NULL,
    input_redacted TEXT NOT NULL,
    outcome TEXT NOT NULL CHECK (outcome IN ('allowed', 'denied')),
    decided_by TEXT NOT NULL CHECK (decided_by IN ('policy', 'user')),
    reason_redacted TEXT NOT NULL,
    decided_at TEXT NOT NULL
);

CREATE INDEX permission_decisions_by_run ON permission_decisions (project_key, run_id, id);
