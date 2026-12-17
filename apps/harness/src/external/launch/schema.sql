-- Core derives a single opening identity from the user, principal and request.
-- Retain the receipt even after chat deletion so a retry never recreates it.
CREATE TABLE IF NOT EXISTS external_launches (
    job TEXT PRIMARY KEY, owner TEXT NOT NULL, fingerprint TEXT NOT NULL,
    profile TEXT NOT NULL, revision INTEGER NOT NULL, created INTEGER NOT NULL DEFAULT (unixepoch())
);
