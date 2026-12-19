CREATE TEMP TABLE received_counts (
    family INTEGER NOT NULL,
    peer TEXT NOT NULL,
    n INTEGER NOT NULL CHECK(n >= 0),
    PRIMARY KEY(family, peer)
) WITHOUT ROWID;
CREATE TEMP TABLE received_attributes (
    id INTEGER PRIMARY KEY,
    data TEXT NOT NULL UNIQUE,
    refs INTEGER NOT NULL DEFAULT 0 CHECK(refs >= 0)
);
CREATE INDEX temp.unused_received_attributes ON received_attributes(refs) WHERE refs=0;
CREATE TEMP TABLE received (
    seq INTEGER PRIMARY KEY,
    family INTEGER NOT NULL,
    peer TEXT NOT NULL,
    id TEXT NOT NULL,
    attr INTEGER NOT NULL REFERENCES received_attributes,
    nlri BLOB NOT NULL,
    flags INTEGER NOT NULL,
    kind INTEGER,
    UNIQUE(peer, family, id)
);
CREATE INDEX temp.by_family ON received(family);
CREATE INDEX temp.by_peer ON received(family,peer);
CREATE INDEX temp.by_attr ON received(attr);
CREATE TEMP TRIGGER received_add AFTER INSERT ON received BEGIN
    INSERT INTO received_counts VALUES(NEW.family, NEW.peer, 1)
        ON CONFLICT(family,peer) DO UPDATE SET n=n+1;
    UPDATE received_attributes SET refs=refs+1 WHERE id=NEW.attr;
END;
CREATE TEMP TRIGGER received_remove AFTER DELETE ON received BEGIN
    UPDATE received_counts SET n=n-1 WHERE family=OLD.family AND peer=OLD.peer;
    DELETE FROM received_counts WHERE family=OLD.family AND peer=OLD.peer AND n=0;
    UPDATE received_attributes SET refs=refs-1 WHERE id=OLD.attr;
END;
CREATE TEMP TRIGGER received_replace AFTER UPDATE OF attr ON received
WHEN OLD.attr<>NEW.attr BEGIN
    UPDATE received_attributes SET refs=refs-1 WHERE id=OLD.attr;
    UPDATE received_attributes SET refs=refs+1 WHERE id=NEW.attr;
END;
