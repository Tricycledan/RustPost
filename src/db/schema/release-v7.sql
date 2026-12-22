CREATE TABLE recovery_phrases (
    user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    issue_id TEXT NOT NULL,
    verifier TEXT NOT NULL,
    created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
