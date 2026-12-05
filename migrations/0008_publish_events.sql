CREATE TABLE publish_events (
    id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL,
    origin TEXT,
    rev INTEGER,
    created_at INTEGER NOT NULL,
    delivery TEXT NOT NULL DEFAULT 'none' CHECK (delivery IN ('none','pending','delivered','failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT
);
