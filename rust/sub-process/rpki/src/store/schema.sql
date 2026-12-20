CREATE TABLE rpki_state (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    cache_serial INTEGER NOT NULL CHECK(cache_serial BETWEEN 0 AND 4294967295),
    roa_count INTEGER NOT NULL CHECK(roa_count >= 0),
    aspa_count INTEGER NOT NULL CHECK(aspa_count >= 0)
);
INSERT INTO rpki_state VALUES(1, 1, 0, 0);

CREATE TABLE rpki_roas (
    id INTEGER PRIMARY KEY,
    ip_type INTEGER NOT NULL CHECK(ip_type IN (1, 2)),
    prefix TEXT NOT NULL,
    prefix_length INTEGER NOT NULL CHECK(prefix_length BETWEEN 0 AND 128),
    max_length INTEGER NOT NULL CHECK(max_length BETWEEN prefix_length AND 128),
    asn INTEGER NOT NULL CHECK(asn BETWEEN 0 AND 4294967295),
    UNIQUE(prefix, prefix_length, asn, max_length)
);
CREATE INDEX roas_ip_type ON rpki_roas(ip_type, id);
CREATE INDEX roas_asn ON rpki_roas(asn, id);
CREATE INDEX roas_family_asn ON rpki_roas(ip_type, asn, id);
CREATE INDEX roas_prefix ON rpki_roas(prefix, prefix_length, id);
CREATE INDEX roas_max_length ON rpki_roas(max_length, id);

CREATE TABLE rpki_aspas (
    id INTEGER PRIMARY KEY,
    customer_asn INTEGER NOT NULL UNIQUE CHECK(customer_asn BETWEEN 0 AND 4294967295),
    providers TEXT NOT NULL,
    afi_flags INTEGER NOT NULL CHECK(afi_flags IN (1, 2, 3))
);

CREATE TABLE rpki_router_keys (
    id INTEGER PRIMARY KEY,
    ski TEXT COLLATE NOCASE NOT NULL,
    asn INTEGER NOT NULL CHECK(asn BETWEEN 0 AND 4294967295),
    spki TEXT NOT NULL,
    UNIQUE(ski, asn)
);
