-- Reserve a cancellation UUID in the same transaction as its accepted or
-- rejected revision check. The stop itself goes through the normal worker.
CREATE TABLE IF NOT EXISTS external_cancel (
    owner TEXT NOT NULL, principal TEXT NOT NULL, request TEXT NOT NULL,
    job TEXT NOT NULL REFERENCES jobs(id) ON UPDATE CASCADE ON DELETE CASCADE,
    expected TEXT NOT NULL, rejected INTEGER NOT NULL,
    PRIMARY KEY (owner, principal, request)
);
CREATE INDEX IF NOT EXISTS external_cancel_job ON external_cancel(job);
CREATE INDEX IF NOT EXISTS external_native_session ON jobs(session_id)
    WHERE session_id IS NOT NULL;
