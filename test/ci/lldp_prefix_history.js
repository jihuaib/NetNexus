const assert = require('node:assert/strict');
const LldpSession = require('../../electron/utils/lldp/session');

const config = { interfaceId: 'test', mode: 'listen' };
const addA = 'fe0b 48b02d 01 18 00 00 c0000200';
const addB = 'fe0b 48b02d 01 18 00 00 c6336400';
const restoreA = 'fe0b 48b02d 01 18 00 80 c0000200';
const A = '192.0.2.0/24';
const B = '198.51.100.0/24';

function packet(receivedAt, flags, ...prefixes) {
    const header = '0180c200000e 020000000002 88cc 0207 04 0200000000aa 0402 05 31 0602 0078';
    const tlvs = flags ? 'fe05 48b02d 00 ' + flags + prefixes.join('') : '';
    const frame = Buffer.from((header + tlvs + '0000').replace(/\s/gu, ''), 'hex');
    return { frame, receivedAt };
}

function fixture() {
    let now = 100000;
    const queue = [];
    const link = { up: true, opens: 0, closes: 0 };
    function openTransport(id) {
        assert.equal(id, config.interfaceId);
        link.opens++;
        let closed = false;
        return {
            mac: '02:00:00:00:00:01',
            isLinkUp: () => link.up,
            read() {
                assert.ok(!closed && link.up);
                const entry = queue.shift();
                if (entry instanceof Error) throw entry;
                return entry || null;
            },
            close() {
                closed = true;
                link.closes++;
            }
        };
    }
    const session = new LldpSession(openTransport, () => now);
    session.start(config);
    function poll(...entries) {
        queue.push(...entries);
        session.poll();
        return session.getState().receiver;
    }
    function checkLink(up) {
        link.up = up;
        now += 1000;
        return poll();
    }
    return { session, poll, link, checkLink };
}

{
    const { session, poll } = fixture();
    assert.deepEqual(poll(packet(99910)).history, []);
    const duplicate = packet(99920, '81', addA, addA);
    const initial = poll(duplicate);
    const entry = initial.history[0];
    assert.equal(entry.rawHex, duplicate.frame.toString('hex'));
    assert.equal(entry.receivedAt, duplicate.receivedAt);
    assert.equal(entry.chassisId, '02:00:00:00:00:aa');
    assert.equal(entry.sourceMac, '02:00:00:00:00:02');
    assert.equal(entry.portId, '1');
    assert.equal(entry.periodic, true);
    assert.equal(entry.outcome, 'applied');
    const change = { prefix: A, withdraw: false };
    assert.deepEqual(entry.prefixes, [change, change]);
    assert.deepEqual(initial.lastUpdate.prefixes, [change]);
    assert.deepEqual(initial.exceptions, [A]);
    assert.deepEqual(entry.added, [A]);
    assert.deepEqual(entry.removed, []);

    // Distinguish two frames captured in one poll. Only the final frame commits the union.
    const first = packet(99930, 'c0', restoreA);
    const last = packet(99940, '00', addB);
    const complete = poll(first, last, packet(99950));
    const [applied, pending] = complete.history;
    assert.equal(complete.history.length, 3);
    assert.equal(pending.outcome, 'pending');
    assert.ok(pending.start && pending.more);
    assert.equal(pending.receivedAt, first.receivedAt);
    assert.equal(pending.rawHex, first.frame.toString('hex'));
    assert.deepEqual(pending.prefixes, [{ prefix: A, withdraw: true }]);
    assert.deepEqual(pending.removed, []);
    assert.equal(applied.outcome, 'applied');
    assert.equal(applied.receivedAt, last.receivedAt);
    assert.equal(complete.lastUpdate.receivedAt, last.receivedAt);
    assert.equal(applied.rawHex, last.frame.toString('hex'));
    assert.deepEqual(applied.prefixes, [{ prefix: B, withdraw: false }]);
    assert.deepEqual(applied.added, [B]);
    assert.deepEqual(applied.removed, [A]);
    assert.deepEqual(complete.exceptions, [B]);

    const stopped = session.stop();
    assert.equal(stopped.running, false);
    assert.deepEqual(stopped.receiver, complete);
    const restarted = session.start(config).receiver;
    assert.deepEqual(restarted.history, []);
    assert.deepEqual(restarted.exceptions, []);
    assert.equal(restarted.lastUpdate, null);
    assert.deepEqual(stopped.receiver, complete);
}

{
    const { poll } = fixture();
    for (let i = 0; i < 35; i++) poll(packet(99000 + i, '80', addA));
    const { history } = poll(packet(99035));
    assert.deepEqual(
        history.map(entry => entry.receivedAt),
        Array.from({ length: 32 }, (_, i) => 99034 - i)
    );
    assert.equal(new Set(history.map(entry => entry.id)).size, 32);
    assert.deepEqual(history[0].added, []);
}

{
    const { session, poll, link, checkLink } = fixture();
    poll(packet(99900, '81', addA), packet(99950, 'c1', addB));
    const down = checkLink(false);
    assert.ok(session.getState().linkWarning);
    assert.deepEqual(session.getState().neighbors, []);
    assert.equal(down.pendingFrames, 0);
    assert.deepEqual(down.exceptions, []);
    assert.equal(down.lastUpdate, null);
    assert.equal(down.history[0].outcome, 'reset');
    assert.deepEqual(down.history[0].removed, [A]);
    assert.deepEqual(checkLink(false).history, down.history);
    assert.equal(link.closes, 1);
    checkLink(true);
    assert.equal(link.opens, 2);
    assert.equal(session.getState().linkWarning, '');
    const recovered = poll(packet(103000, '80', addB));
    assert.deepEqual(recovered.exceptions, [B]);
    assert.deepEqual(recovered.history[0].added, [B]);
    assert.equal(recovered.history[1].outcome, 'reset');
}

{
    const { session, poll, checkLink } = fixture();
    const second = packet(99950, '81', addA, addB);
    second.frame[22] = 0xbb; // Last byte of the remote chassis ID.
    poll(packet(99900, '81', addA), second);
    const [firstId, secondId] = session.getState().neighbors.map(peer => peer.id);
    checkLink(false);
    for (const [id, removed] of [
        [firstId, [A]],
        [secondId, [A, B]]
    ]) {
        const { neighbor, receiver, linkWarning } = session.getNeighborPrefixes(id);
        assert.ok(linkWarning);
        assert.equal(neighbor, null);
        assert.deepEqual(receiver.exceptions, []);
        assert.equal(receiver.history.length, 2);
        assert.ok(receiver.history.every(entry => entry.neighborId === id));
        assert.equal(receiver.history[0].outcome, 'reset');
        assert.deepEqual(receiver.history[0].removed, removed);
    }
}

{
    const { poll } = fixture();
    const oversize = Object.assign(new Error('LLDPDU exceeds 1500 bytes'), { code: 'LLDP_OVERSIZE' });
    const committed = poll(packet(99900, '81', addA));
    const interrupted = poll(packet(99910, 'c1', addB), oversize);
    assert.equal(interrupted.pendingFrames, 0);
    assert.equal(interrupted.history[0].outcome, 'discarded');
    assert.ok(interrupted.history[0].detail.includes(oversize.message));
    assert.equal(interrupted.history[0].rawHex, '');
    const orphan = poll(packet(100000, '01', addB));
    assert.equal(orphan.history[0].outcome, 'discarded');
    assert.deepEqual(orphan.exceptions, [A]);
    assert.deepEqual(orphan.lastUpdate, committed.lastUpdate);
}

console.log('LLDP prefix history and link tests passed');
