PRAGMA foreign_keys=ON;
PRAGMA journal_mode=WAL;
PRAGMA synchronous=NORMAL;

CREATE TABLE IF NOT EXISTS clients (
    src TEXT PRIMARY KEY,
    connection TEXT NOT NULL,
    online INTEGER NOT NULL,
    data TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS owners (
    src TEXT NOT NULL REFERENCES clients(src) ON DELETE CASCADE,
    owner TEXT NOT NULL,
    instance INTEGER NOT NULL,
    data TEXT NOT NULL,
    PRIMARY KEY(src,owner)
);
CREATE TABLE IF NOT EXISTS scopes (
    id TEXT PRIMARY KEY,
    src TEXT NOT NULL,
    owner TEXT NOT NULL,
    afi INTEGER NOT NULL,
    safi INTEGER NOT NULL,
    af INTEGER NOT NULL,
    rib INTEGER NOT NULL,
    active INTEGER NOT NULL DEFAULT 0,
    stale INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY(src,owner) REFERENCES owners(src,owner) ON DELETE CASCADE,
    UNIQUE(src,owner,afi,safi,rib)
);
CREATE TABLE IF NOT EXISTS routes (
    id INTEGER PRIMARY KEY,
    scope TEXT NOT NULL REFERENCES scopes(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    prefix TEXT NOT NULL,
    data TEXT NOT NULL,
    staleAt TEXT,
    reason TEXT,
    UNIQUE(scope,key)
);
CREATE INDEX IF NOT EXISTS routes_scope ON routes(scope,id);
CREATE INDEX IF NOT EXISTS routes_prefix ON routes(prefix);
CREATE TABLE IF NOT EXISTS statistics (
    src TEXT NOT NULL REFERENCES clients(src) ON DELETE CASCADE,
    owner TEXT NOT NULL,
    rib INTEGER NOT NULL,
    data TEXT NOT NULL,
    PRIMARY KEY(src,owner,rib)
);

-- Keep summaries transactionally consistent without rescanning each RIB on a monitor refresh.
CREATE TRIGGER IF NOT EXISTS route_add AFTER INSERT ON routes BEGIN
    UPDATE scopes SET active=active+1 WHERE id=new.scope;
END;
CREATE TRIGGER IF NOT EXISTS route_change AFTER UPDATE OF staleAt ON routes
WHEN (new.staleAt IS NULL) <> (old.staleAt IS NULL) BEGIN
    UPDATE scopes SET active=active+(new.staleAt IS NULL)-(old.staleAt IS NULL),
                      stale=stale+(new.staleAt IS NOT NULL)-(old.staleAt IS NOT NULL)
      WHERE id=new.scope;
END;
CREATE TRIGGER IF NOT EXISTS route_drop AFTER DELETE ON routes BEGIN
    UPDATE scopes SET active=active-(old.staleAt IS NULL), stale=stale-(old.staleAt IS NOT NULL)
      WHERE id=old.scope;
END;

-- The deadline belongs to a specific source's refresh of a specific RIB.
-- Offline snapshots have no deadline until that source reconnects.
CREATE TABLE IF NOT EXISTS epochs (
    scope TEXT PRIMARY KEY REFERENCES scopes(id) ON DELETE CASCADE,
    epoch INTEGER NOT NULL DEFAULT 1,
    eor INTEGER,
    state TEXT NOT NULL DEFAULT 'syncing',
    reason TEXT,
    started INTEGER
);
CREATE INDEX IF NOT EXISTS epochs_started ON epochs(started) WHERE started IS NOT NULL;
CREATE TRIGGER IF NOT EXISTS scope_insert AFTER INSERT ON scopes BEGIN
    INSERT INTO epochs(scope,started) VALUES(new.id,CAST(unixepoch('subsec')*1000 AS INTEGER));
END;
INSERT OR IGNORE INTO epochs(scope,state) SELECT id,'down' FROM scopes;
