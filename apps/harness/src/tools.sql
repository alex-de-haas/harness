CREATE TABLE IF NOT EXISTS mcp_settings(
    owner TEXT PRIMARY KEY,
    revision TEXT NOT NULL,
    policy TEXT NOT NULL
);

-- Only the fingerprint of the reviewed source revisions at preparation.
-- Do not put mutable local metadata in the signed provider command.
CREATE TABLE IF NOT EXISTS mcp_admissions(
    job TEXT PRIMARY KEY REFERENCES jobs(id) ON UPDATE CASCADE ON DELETE CASCADE,
    digest TEXT NOT NULL
);
