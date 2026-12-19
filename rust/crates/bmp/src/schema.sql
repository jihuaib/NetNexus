PRAGMA foreign_keys=ON;
PRAGMA journal_mode=WAL;
PRAGMA synchronous=NORMAL;
PRAGMA wal_autocheckpoint=2000;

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
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    src TEXT NOT NULL,
    owner TEXT NOT NULL,
    afi INTEGER NOT NULL,
    safi INTEGER NOT NULL,
    af INTEGER NOT NULL,
    rib INTEGER NOT NULL,
    generation INTEGER NOT NULL DEFAULT 1,
    active INTEGER NOT NULL DEFAULT 0 CHECK(active>=0),
    stale INTEGER NOT NULL DEFAULT 0 CHECK(stale>=0),
    FOREIGN KEY(src,owner) REFERENCES owners(src,owner) ON DELETE CASCADE,
    UNIQUE(src,owner,afi,safi,rib)
);
-- A scope partitions routes by source, owner, AFI/SAFI and RIB. The public
-- text identity stays on the scope. A single row ID orders cross-scope pages.
CREATE TABLE IF NOT EXISTS attributes (
    id INTEGER PRIMARY KEY,
    data TEXT NOT NULL UNIQUE,
    refs INTEGER NOT NULL DEFAULT 0 CHECK(refs>=0)
);
CREATE INDEX IF NOT EXISTS unused_attributes ON attributes(refs) WHERE refs=0;
CREATE TABLE IF NOT EXISTS annotations (
    id INTEGER PRIMARY KEY,
    data TEXT NOT NULL UNIQUE,
    refs INTEGER NOT NULL DEFAULT 0 CHECK(refs>=0)
);
CREATE INDEX IF NOT EXISTS unused_annotations ON annotations(refs) WHERE refs=0;
-- The catalog reserves a non-overlapping range of positive integer IDs
-- per source. Inserts and EOR never coordinate with other source writers.
CREATE TABLE IF NOT EXISTS identity (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    src TEXT NOT NULL,
    ordinal INTEGER NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS routes (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK(id BETWEEN __FIRST__ AND __LAST__),
    scope INTEGER NOT NULL REFERENCES scopes(seq) ON DELETE CASCADE,
    key TEXT NOT NULL,
    generation INTEGER NOT NULL,
    seen INTEGER NOT NULL,
    attr INTEGER NOT NULL REFERENCES attributes(id),
    meta INTEGER NOT NULL REFERENCES annotations(id),
    nlri BLOB NOT NULL,
    flags INTEGER NOT NULL,
    prefix TEXT NOT NULL,
    ip TEXT,
    mask INTEGER,
    rd TEXT,
    UNIQUE(scope,key)
);
CREATE INDEX IF NOT EXISTS routes_scope ON routes(scope,generation,id);
CREATE INDEX IF NOT EXISTS routes_order ON routes(scope,id);
CREATE INDEX IF NOT EXISTS routes_prefix ON routes(prefix);
CREATE INDEX IF NOT EXISTS routes_attr ON routes(attr);
CREATE INDEX IF NOT EXISTS routes_meta ON routes(meta);

-- Only active records belong to the current generation. A disconnect moves
-- that generation into history in O(scopes), keeping exact per-row reasons.
CREATE TABLE IF NOT EXISTS history (
    scope INTEGER NOT NULL REFERENCES scopes(seq) ON DELETE CASCADE,
    generation INTEGER NOT NULL,
    staleAt TEXT NOT NULL,
    reason TEXT NOT NULL,
    remaining INTEGER NOT NULL CHECK(remaining>=0),
    PRIMARY KEY(scope,generation)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS statistics (
    src TEXT NOT NULL REFERENCES clients(src) ON DELETE CASCADE,
    owner TEXT NOT NULL,
    rib INTEGER NOT NULL,
    data TEXT NOT NULL,
    PRIMARY KEY(src,owner,rib)
);

-- Newly inserted rows are credited once per batch. Replacement and
-- withdrawal must debit the previous values, even on cascading deletes.
CREATE TRIGGER IF NOT EXISTS route_attribute AFTER UPDATE OF attr ON routes
WHEN old.attr<>new.attr BEGIN
    UPDATE attributes SET refs=refs-1 WHERE id=old.attr;
    UPDATE attributes SET refs=refs+1 WHERE id=new.attr;
END;
CREATE TRIGGER IF NOT EXISTS route_annotation AFTER UPDATE OF meta ON routes
WHEN old.meta<>new.meta BEGIN
    UPDATE annotations SET refs=refs-1 WHERE id=old.meta;
    UPDATE annotations SET refs=refs+1 WHERE id=new.meta;
END;
CREATE TRIGGER IF NOT EXISTS route_refresh AFTER UPDATE OF generation ON routes
WHEN old.generation<>new.generation BEGIN
    UPDATE scopes SET active=active+1, stale=stale-1 WHERE seq=new.scope;
    UPDATE history SET remaining=remaining-1 WHERE scope=old.scope AND generation=old.generation;
    DELETE FROM history WHERE scope=old.scope AND generation=old.generation AND remaining=0;
END;
CREATE TRIGGER IF NOT EXISTS route_drop AFTER DELETE ON routes BEGIN
    UPDATE attributes SET refs=refs-1 WHERE id=old.attr;
    UPDATE annotations SET refs=refs-1 WHERE id=old.meta;
    UPDATE scopes SET active=active-(generation=old.generation),
                      stale=stale-(generation<>old.generation) WHERE seq=old.scope;
    UPDATE history SET remaining=remaining-1 WHERE scope=old.scope AND generation=old.generation;
    DELETE FROM history WHERE scope=old.scope AND generation=old.generation AND remaining=0;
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
