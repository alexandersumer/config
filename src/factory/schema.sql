CREATE TABLE installed (at INTEGER NOT NULL);
CREATE TABLE runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    lane TEXT NOT NULL,
    started INTEGER NOT NULL,
    ended INTEGER,
    outcome TEXT,
    scanned INTEGER,
    eligible INTEGER,
    detail TEXT
);
CREATE INDEX runs_by_lane ON runs(lane,id);
CREATE TABLE work (
    key TEXT PRIMARY KEY,
    repo TEXT NOT NULL,
    source TEXT NOT NULL,
    criterion TEXT NOT NULL,
    owner TEXT NOT NULL,
    next_action TEXT NOT NULL,
    capability TEXT NOT NULL,
    due INTEGER NOT NULL,
    state TEXT NOT NULL,
    evidence TEXT NOT NULL,
    admitted INTEGER NOT NULL,
    updated INTEGER NOT NULL,
    baseline TEXT,
    signal TEXT,
    decision TEXT,
    impact TEXT,
    corroboration TEXT
);
CREATE INDEX work_by_due ON work(state,due);
CREATE TABLE policy (repo TEXT PRIMARY KEY, mode TEXT NOT NULL, sources TEXT NOT NULL);
CREATE TABLE claims (resource TEXT PRIMARY KEY, worker TEXT NOT NULL, token TEXT UNIQUE NOT NULL, expires INTEGER NOT NULL);
CREATE TABLE receipts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    resource TEXT NOT NULL,
    token TEXT NOT NULL,
    action TEXT NOT NULL,
    expected TEXT NOT NULL,
    intent TEXT NOT NULL,
    prior TEXT,
    target TEXT,
    approval TEXT,
    deadline INTEGER,
    prepared INTEGER NOT NULL,
    resolved INTEGER,
    result TEXT NOT NULL,
    evidence TEXT
);
CREATE UNIQUE INDEX unresolved_receipts ON receipts(resource)
    WHERE result IN ('pending','unknown','observing','reverting');
CREATE TABLE watchdog (key TEXT PRIMARY KEY, value TEXT NOT NULL);
