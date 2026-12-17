CREATE TABLE IF NOT EXISTS sessions(
 id TEXT PRIMARY KEY, owner TEXT NOT NULL, digest TEXT NOT NULL, configuration TEXT NOT NULL,
 skills TEXT NOT NULL, thread TEXT, revision INTEGER NOT NULL DEFAULT 1
);
CREATE TABLE IF NOT EXISTS runs(
 id TEXT PRIMARY KEY, owner TEXT NOT NULL, session TEXT NOT NULL REFERENCES sessions(id),
 account TEXT NOT NULL, admission TEXT NOT NULL, digest TEXT NOT NULL, terminal INTEGER NOT NULL DEFAULT 0,
 snapshot TEXT NOT NULL, discarded INTEGER NOT NULL DEFAULT 0, created INTEGER NOT NULL DEFAULT (unixepoch()),
 process_id INTEGER, workspace INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS active_session ON runs(session) WHERE terminal=0;
CREATE INDEX IF NOT EXISTS sessions_owner ON sessions(owner,id);
CREATE TABLE IF NOT EXISTS events(
 run TEXT NOT NULL REFERENCES runs(id), seq INTEGER NOT NULL, event TEXT NOT NULL,
 PRIMARY KEY(run,seq)
);
CREATE TABLE IF NOT EXISTS controls(
 run TEXT NOT NULL REFERENCES runs(id), id TEXT NOT NULL, digest TEXT NOT NULL, receipt TEXT NOT NULL,
 continuation TEXT UNIQUE, answer TEXT, PRIMARY KEY(run,id)
);
CREATE TABLE IF NOT EXISTS uploads(
 owner TEXT NOT NULL, id TEXT NOT NULL, metadata TEXT NOT NULL, part INTEGER NOT NULL, payload BLOB NOT NULL,
 created INTEGER NOT NULL DEFAULT (unixepoch()), PRIMARY KEY(owner,id,part)
);
CREATE TABLE IF NOT EXISTS outputs(
 run TEXT NOT NULL REFERENCES runs(id), id TEXT NOT NULL, payload BLOB NOT NULL, created INTEGER NOT NULL DEFAULT (unixepoch()),PRIMARY KEY(run,id)
);
