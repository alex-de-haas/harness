-- Only the reviewed workflow ceiling is retained. The app and user tokens
-- used to authorize the dispatch never enter the database.
CREATE TABLE IF NOT EXISTS workflow_admissions (
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE,
    workflow TEXT NOT NULL
);

-- Bind results to the originally assigned turn. Deleting a queued assignment
-- or starting a subsequent private conversation must not swap in a new result.
CREATE TABLE IF NOT EXISTS delegated_chats (
    child TEXT PRIMARY KEY REFERENCES chats(id) ON DELETE CASCADE,
    job TEXT UNIQUE REFERENCES jobs(id) ON DELETE SET NULL,
    parent_job TEXT NOT NULL,
    profile TEXT NOT NULL,
    revision INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS delegation_parent ON delegated_chats(parent_job);

-- A response can resume the assigned turn several times. Only traverse
-- explicit decision edges. Ordinary messages in that chat stay private.
CREATE VIEW IF NOT EXISTS assignment_turns AS
WITH RECURSIVE chain(child,job) AS (
    SELECT child,job FROM delegated_chats WHERE job IS NOT NULL
    UNION
    SELECT chain.child,r.job FROM chain JOIN decision_replies r ON r.source=chain.job
        JOIN jobs j ON j.id=r.job AND j.chat=chain.child
)
SELECT child,job FROM chain;
