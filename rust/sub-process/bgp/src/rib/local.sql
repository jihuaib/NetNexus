CREATE TABLE families (
    family INTEGER PRIMARY KEY,
    n INTEGER NOT NULL DEFAULT 0 CHECK(n >= 0)
);
CREATE TABLE snapshots (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    family INTEGER NOT NULL REFERENCES families,
    created INTEGER NOT NULL,
    columns TEXT NOT NULL,
    n INTEGER NOT NULL DEFAULT 0 CHECK(n >= 0)
);
-- Full typed values preserve segment order, unknown attributes and absent fields.
CREATE TABLE attributes (
    id INTEGER PRIMARY KEY,
    data TEXT NOT NULL UNIQUE,
    refs INTEGER NOT NULL DEFAULT 0 CHECK(refs >= 0)
);
CREATE INDEX unused_attributes ON attributes(refs) WHERE refs=0;
