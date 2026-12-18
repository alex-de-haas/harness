-- Core derives a single opening identity from the user, principal and request.
-- Retain the receipt even after chat deletion so a retry never recreates it.
CREATE TABLE IF NOT EXISTS external_launches (
    job TEXT PRIMARY KEY, owner TEXT NOT NULL, fingerprint TEXT NOT NULL,
    profile TEXT NOT NULL, revision INTEGER NOT NULL, created INTEGER NOT NULL DEFAULT (unixepoch())
);

-- Durable service references only. Outlive chat deletion so that a crash or
-- failed release cannot lose the responsibility to retire the grant in Core.
CREATE TABLE IF NOT EXISTS external_launch_grants (
    job TEXT PRIMARY KEY REFERENCES external_launches(job), launch_ref TEXT NOT NULL UNIQUE,
    retry_at INTEGER NOT NULL DEFAULT 0, revoked INTEGER NOT NULL DEFAULT 0
);

-- A direct choice has no profile. Keep the approved revision independently
-- of current access, so revoking and re-enabling cannot revive a queued job.
CREATE TABLE IF NOT EXISTS external_direct_launches (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    connection_id TEXT NOT NULL, binding_revision TEXT NOT NULL
);

-- Only an explicitly authorized continuation may reuse an opening session.
CREATE TABLE IF NOT EXISTS external_continuations (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    revision INTEGER NOT NULL
);
