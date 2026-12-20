CREATE TABLE pending_media_cleanup (
    path TEXT PRIMARY KEY NOT NULL,
    fingerprint TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts >= 0),
    last_error TEXT NOT NULL DEFAULT ''
);
