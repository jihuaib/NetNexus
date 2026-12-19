'use strict';
// Same Peer UPDATE bytes in every trial, equally split between 1, 2 and 4
// independent TCP sources. Select source identities that exercise every lane.
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { run } = require('./bmp_rust_ingest_benchmark');

function sources(count) {
    const names = [];
    for (let i = 0; names.filter(Boolean).length < count; i++) {
        assert.ok(i < 1000, 'could not select independent source IDs');
        const name = 'netnexus-bmp-thread-' + i;
        const id = createHash('sha256')
            .update(JSON.stringify(['127.0.0.1', name, null]))
            .digest();
        names[id.readUInt32BE() % count] = name;
    }
    return names;
}

function verify(status, sourceIds) {
    const count = sourceIds.length;
    assert.equal(status.ingestWorkerCount, count);
    assert.equal(status.activeClientCount, count);
    assert.equal(status.clientLimit, count);
    assert.equal(status.acceptingClients, false);
    assert.equal(status.clientDatabaseCount, count);
    assert.equal(status.clientThreads.length, count);
    for (const ids of [status.ingestThreadIds, status.writerThreadIds]) {
        assert.equal(ids.length, count);
        assert.equal(new Set(ids).size, count);
        assert.ok(ids.every(id => Number.isInteger(id) && id > 0));
    }
    const slots = new Set();
    for (const [writer, sourceId] of sourceIds.entries()) {
        const client = status.clientThreads.find(c => c.persistentSourceId === sourceId);
        assert.ok(client, 'missing source in thread status');
        assert.equal(parseInt(sourceId.slice(0, 8), 16) % count, writer);
        assert.equal(client.writerIndex, writer);
        assert.equal(client.writerThreadId, status.writerThreadIds[writer]);
        assert.equal(client.threadId, status.ingestThreadIds[client.slot]);
        slots.add(client.slot);
    }
    assert.equal(slots.size, count);
}

run({
    cases: [1, 2, 4].map(count => ({ label: 'peer-' + count, kind: 'peer', names: sources(count) })),
    method: 'Equal shares of a fixed Peer workload, one client per parser and per writer. Measure concurrent TCP writes until every committed marker is visible via /bmp/routes/query (25 ms polling). Fresh server per trial.',
    verify
});
