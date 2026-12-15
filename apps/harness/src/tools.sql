CREATE TABLE IF NOT EXISTS mcp_settings(
    owner TEXT PRIMARY KEY,
    revision TEXT NOT NULL,
    policy TEXT NOT NULL
);
