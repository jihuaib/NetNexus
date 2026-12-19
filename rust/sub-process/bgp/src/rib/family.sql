INSERT INTO families(family) VALUES({family});
CREATE TABLE routes_{family} (
    seq INTEGER PRIMARY KEY,
    id TEXT NOT NULL UNIQUE,
    owner TEXT NOT NULL,
    attr INTEGER NOT NULL REFERENCES attributes,
    nlri BLOB NOT NULL,
    flags INTEGER NOT NULL,
    extra TEXT,
    kind INTEGER
);
CREATE INDEX owner_{family} ON routes_{family}(owner);
CREATE INDEX kind_{family} ON routes_{family}(kind) WHERE kind IS NOT NULL;
CREATE INDEX attr_{family} ON routes_{family}(attr);

-- Inserts are accounted for once per batch by mutate. Deletes can span
-- different owners in a single statement, so debit the actual old rows.
CREATE TRIGGER removed_{family} AFTER DELETE ON routes_{family} BEGIN
    UPDATE families SET n=n-1 WHERE family={family};
    UPDATE snapshots SET n=n-1 WHERE OLD.owner<>'' AND id=OLD.owner;
    UPDATE attributes SET refs=refs-1 WHERE id=OLD.attr;
END;
CREATE TRIGGER replaced_{family} AFTER UPDATE OF attr ON routes_{family}
WHEN OLD.attr<>NEW.attr BEGIN
    UPDATE attributes SET refs=refs-1 WHERE id=OLD.attr;
    UPDATE attributes SET refs=refs+1 WHERE id=NEW.attr;
END;
