const assert = require('node:assert/strict');
const LldpSession = require('../../electron/utils/lldp/session');
const { decodePacketHeader } = require('../../electron/utils/lldp/pcap');

// Independent wire fixtures. The local port only reads its in-memory queue.
const chassis = '0200000000aa';
const secondChassis = '0200000000bb';
const addA = 'fe0b 48b02d 01 18 00 00 c0000200';
const addB = 'fe0b 48b02d 01 18 00 00 c6336400';
const addV6 = 'fe17 48b02d 02 20 00 00 20010db8 00000000 00000000 00000000';
const restoreA = 'fe0b 48b02d 01 18 00 80 c0000200';
const A = '192.0.2.0/24';
const B = '198.51.100.0/24';
const V6 = '2001:db8::/32';
const update = (flags, ...prefixes) => 'fe05 48b02d 00 ' + flags + prefixes.join('');

function fixture(logger = {}) {
    let now = 100000;
    const queue = [];
    const warnings = [];
    const errors = [];
    const transport = { mac: '02:00:00:00:00:01', read: () => queue.shift()?.() ?? null, close() {} };
    const session = new LldpSession(
        () => transport,
        () => now,
        { warn: message => warnings.push(message), error: message => errors.push(message), ...logger }
    );
    session.start({ interfaceId: 'test', mode: 'listen' });
    const state = () => session.getState().receiver;
    function enqueue(tlvs, { id = chassis, port = '31', portType = '05', ttl = '0078', receivedAt = now } = {}) {
        const frame = `0180c200000e 020000000002 88cc 0207 04 ${id} 0402 ${portType} ${port} 0602 ${ttl} ${tlvs} 0000`;
        queue.push(() => ({ frame: Buffer.from(frame.replace(/\s/gu, ''), 'hex'), receivedAt }));
    }
    function receive(tlvs, options) {
        enqueue(tlvs, options);
        session.poll();
        return state();
    }
    function advance(ms) {
        now += ms;
        session.poll();
    }
    function expectExceptions(...expected) {
        assert.deepEqual([...state().exceptions].sort(), expected.sort());
    }
    return { session, queue, enqueue, receive, advance, state, expectExceptions, warnings, errors };
}

function events(lines, name) {
    const prefix = 'LLDP NVIDIA ' + name + ' ';
    return lines.filter(line => line.startsWith(prefix)).map(line => JSON.parse(line.slice(prefix.length)));
}

{
    const info = [];
    const debug = [];
    let level = 'info';
    const { receive, advance, expectExceptions } = fixture({
        shouldLog: severity => level !== 'off' && (severity !== 'debug' || level === 'debug'),
        info: message => info.push(message),
        debug: message => debug.push(message)
    });
    receive(update('81', addA));
    receive(update('81', addA), { id: secondChassis });
    receive(update('81', addA), { id: secondChassis });
    expectExceptions(A);
    // Only the first advertisement per peer changes that peer's table.
    const completed = events(info, '前缀更新完成');
    assert.equal(completed.length, 2);
    assert.deepEqual(completed[1], {
        chassisId: '02:00:00:00:00:bb',
        portId: '1',
        sourceMac: '02:00:00:00:00:02',
        type: '周期',
        frames: 1,
        prefixes: 1,
        added: 1,
        removed: 0,
        total: 1
    });
    assert.deepEqual(debug, []);
    level = 'debug';
    receive(update('81', addA));
    assert.equal(events(debug, '前缀更新完成')[0].added, 0);
    receive(update('c0', restoreA));
    advance(12);
    receive(update('00', addV6));
    expectExceptions(A, V6);
    const [reassembled] = events(info, '前缀重组完成');
    assert.equal(reassembled.type, '即时');
    assert.equal(reassembled.frames, 2);
    assert.equal(reassembled.prefixes, 2);
    assert.equal(reassembled.added, 1);
    assert.equal(reassembled.removed, 1);
    assert.equal(reassembled.total, 1);
    const [changes] = events(debug, '前缀变化明细');
    assert.deepEqual(changes.added, [V6]);
    assert.deepEqual(changes.removed, [A]);
    assert.equal(events(debug, '前缀重组定时器启动')[0].timeoutMs, 30000);
    assert.deepEqual(
        events(debug, '前缀分片已接收').map(row => [row.frame, row.more]),
        [
            [1, true],
            [2, false]
        ]
    );
    assert.equal(events(debug, '前缀重组定时器停止')[0].elapsedMs, 12);

    receive(update('c1', addB));
    receive('', { ttl: '0000' });
    expectExceptions(A);
    const [cleared] = events(info, '邻居前缀已清理');
    assert.match(cleared.reason, /TTL=0/u);
    assert.equal(cleared.removed, 1);
    assert.equal(cleared.total, 0);
    assert.match(events(debug, '前缀重组定时器停止')[1].reason, /TTL=0/u);
    assert.ok(info.every(line => !line.includes(A) && !line.includes(V6)));
    level = 'off';
    info.length = debug.length = 0;
    receive(update('80', restoreA), { id: secondChassis });
    expectExceptions();
    assert.deepEqual(info, []);
    assert.deepEqual(debug, []);
}

{
    const debug = [];
    const { receive, advance, warnings, errors } = fixture({ debug: message => debug.push(message) });
    receive(update('c1', addA));
    receive(update('c1', addB));
    advance(30000);
    receive(update('c1', addB));
    receive(update('41', 'fe04 48b02d 01'));
    const stopped = events(debug, '前缀重组定时器停止');
    assert.equal(stopped.length, 3);
    assert.match(stopped[0].reason, /新的起始帧/u);
    assert.match(stopped[1].reason, /重组超时/u);
    assert.equal(stopped[1].elapsedMs, 30000);
    assert.match(stopped[2].reason, /前缀 TLV/u);
    assert.equal(events(warnings, '前缀更新已丢弃').length, 2);
    assert.equal(errors.length, 1, 'The decoder already reports the malformed TLV');
    receive(update('c1', addA));
    receive('0602 0078'); // Duplicate mandatory TLV, before any prefix TLVs.
    assert.equal(errors.length, 2);
    assert.match(events(debug, '前缀重组定时器停止').at(-1).reason, /格式错误/u);
}

{
    const { receive, state, expectExceptions } = fixture();
    expectExceptions();
    receive(update('80', restoreA));
    expectExceptions();
    receive(update('81', addA, addV6));
    receive(update('80', addB));
    receive(update('80', addB));
    expectExceptions(A, B, V6);
    receive(update('80', restoreA));
    receive(update('80', restoreA));
    expectExceptions(B, V6);
    assert.deepEqual(state().lastUpdate.prefixes, [{ prefix: A, withdraw: true }]);
    receive(update('81', addA));
    expectExceptions(A, V6);
    receive(update('81', restoreA));
    expectExceptions(V6);
    for (const type of ['80', '81']) {
        receive(update('81', addA, addV6));
        receive(''); // Ordinary LLDP is not an empty prefix update.
        expectExceptions(A, V6);
        receive(update(type));
        expectExceptions();
        assert.equal(state().lastUpdate.periodic, type === '81');
    }
}

{
    const { receive, expectExceptions } = fixture();
    // Keep adjacent and overlapping advertisements as separate CIDRs.
    const separate = [
        'fe0b 48b02d 01 10 00 00 c0000000',
        addA,
        'fe0b 48b02d 01 18 00 00 c0000300',
        'fe0b 48b02d 01 20 00 00 c0000201'
    ];
    receive(update('81', ...separate));
    expectExceptions('192.0.0.0/16', A, '192.0.3.0/24', '192.0.2.1/32');
    receive(update('80', restoreA));
    expectExceptions('192.0.0.0/16', '192.0.3.0/24', '192.0.2.1/32');
}

{
    const { receive, state, expectExceptions, warnings } = fixture();
    const committed = receive(update('81', addA, addV6)).lastUpdate;
    receive(update('c0'));
    receive(update('00'));
    expectExceptions(A, V6);
    assert.deepEqual(state().lastUpdate, committed);
    assert.equal(state().history[0].outcome, 'discarded');
    assert.match(warnings.at(-1), /单帧/u);
    receive(update('c1'));
    receive(update('01'));
    expectExceptions();
    assert.equal(state().lastUpdate.frames, 2);
}

{
    const { session, enqueue, receive, advance, state, expectExceptions, warnings } = fixture();
    receive(update('c1', addA));
    // The tail arrived on time but is behind a full poll batch when the worker runs late.
    for (let i = 0; i < 32; i++) enqueue('', { receivedAt: 129998 });
    enqueue(update('01', addB), { receivedAt: 129999 });
    advance(30001);
    assert.equal(state().pendingFrames, 1);
    session.poll();
    expectExceptions(A, B);
    assert.equal(state().lastUpdate.receivedAt, 129999);
    assert.deepEqual(warnings, []);

    // A tail captured at the deadline is too late, even if both frames are read together.
    enqueue(update('c1', addA));
    enqueue(update('01', addA), { receivedAt: 160001 });
    advance(30000);
    expectExceptions(A, B);
    assert.equal(state().history[1].outcome, 'timeout');
}

{
    const { queue, enqueue, receive, advance, state, expectExceptions, errors } = fixture();
    const timestamp = { seconds: 100, micros: 123999 };
    assert.deepEqual(decodePacketHeader({ timestamp, caplen: 96, len: 96 }, 1526), { caplen: 96, receivedAt: 100123 });
    for (const [caplen, len, code] of [
        [60, 96, 'LLDP_TRUNCATED'],
        [13, 13, 'LLDP_TRUNCATED'],
        [1526, 1527, 'LLDP_OVERSIZE']
    ]) {
        assert.throws(() => decodePacketHeader({ timestamp, caplen, len }, 1526), { code, receivedAt: 100123 });
    }
    receive(update('81', addA, addV6));
    receive(update('c1', addB));
    queue.push(() => decodePacketHeader({ timestamp, caplen: 60, len: 96 }, 1526));
    enqueue(update('01', addB), { receivedAt: 100124 });
    advance(200);
    expectExceptions(A, V6);
    assert.equal(state().pendingFrames, 0);
    assert.match(errors.at(-1), /不完整/u);
    assert.equal(state().history[1].receivedAt, 100123);
    assert.match(state().history[0].detail, /缺少起始帧/u);
    receive(update('81', addB));
    expectExceptions(B, V6);
}

{
    const { receive, advance, state, expectExceptions } = fixture();
    receive(update('81', addA, addV6));
    assert.equal(receive(update('c1', addB)).pendingFrames, 1);
    expectExceptions(A, V6);
    assert.equal(receive(update('41', addB)).pendingFrames, 2);
    expectExceptions(A, V6);
    advance(100);
    assert.equal(receive(update('01', addA)).pendingFrames, 0);
    expectExceptions(A, B, V6);
    assert.equal(state().lastUpdate.frames, 3);
    assert.equal(state().lastUpdate.receivedAt, 100100);
    assert.equal(state().lastUpdate.prefixes.length, 2);
    receive(update('c0', restoreA));
    expectExceptions(A, B, V6);
    receive(update('00', addB));
    expectExceptions(B, V6);
    assert.equal(state().lastUpdate.periodic, false);

    // A new start supersedes the old open update without reconciling it.
    receive(update('c1', addB));
    receive(update('c1', addA));
    assert.equal(state().pendingFrames, 1);
    receive(update('01', addA));
    expectExceptions(A, V6);
}

{
    const { receive, advance, state, expectExceptions, warnings } = fixture();
    receive(update('81', addA, addV6));
    const committed = state().lastUpdate;
    receive(update('01', addB));
    assert.ok(warnings.length);
    expectExceptions(A, V6);
    receive(update('c1', addB));
    advance(29999);
    receive(update('41', addB));
    assert.equal(state().pendingFrames, 2);
    advance(1); // The timeout starts at S=1 and is not extended by later fragments.
    assert.equal(state().pendingFrames, 0);
    assert.ok(state().warning);
    assert.match(warnings.at(-1), /02:00:00:00:00:aa/u);
    assert.match(warnings.at(-1), /2\s*帧/u);
    receive(update('01', addB));
    assert.deepEqual(state().lastUpdate, committed);
    expectExceptions(A, V6);
    receive(update('81', addB));
    expectExceptions(B, V6);
}

{
    const { receive, state, expectExceptions, errors } = fixture();
    receive(update('81', addA, addV6));
    for (const invalid of [
        update('41', 'fe04 48b02d 01'),
        update('41', addA) + update('01', addB),
        addB,
        update('00', addB)
    ]) {
        receive(update('c1', addB));
        receive(invalid);
        assert.equal(state().pendingFrames, 0);
        receive(update('01', addB));
        expectExceptions(A, V6);
    }
    assert.ok(errors.length);
    receive(update('c1', addA));
    receive(update('01', restoreA)); // Conflicting W on different fragments.
    expectExceptions(A, V6);

    receive(update('c1', addB));
    for (let i = 0; i < 4; i++) receive(update('41', addB));
    receive(update('01', addB));
    expectExceptions(A, V6);
    receive(update('c1', addB));
    for (let i = 0; i < 3; i++) receive(update('41', addB));
    receive(update('01', addB));
    assert.equal(state().lastUpdate.frames, 5);
    expectExceptions(B, V6);
}

{
    const { session, receive, advance, state, expectExceptions } = fixture();
    const applied = receive(update('81', addA, addV6)).history[0];
    advance(119999);
    expectExceptions(A, V6);
    assert.equal(session.getState().neighbors.length, 1);
    advance(1);
    assert.equal(session.getState().neighbors.length, 0);
    expectExceptions();
    assert.equal(state().lastUpdate, null);
    const [reset, previous] = state().history;
    assert.equal(reset.outcome, 'reset');
    assert.match(reset.detail, /TTL 到期/u);
    assert.equal(reset.portId, '1');
    assert.deepEqual([...reset.removed].sort(), [A, V6]);
    assert.deepEqual(previous, applied);
}

{
    const { session, enqueue, receive, advance, state, expectExceptions } = fixture();
    receive(update('81', addA), { ttl: '0001' });
    // A renewal captured just before the deadline can still be behind a full poll batch.
    for (let i = 0; i < 32; i++) enqueue('', { port: '32', receivedAt: 100998 });
    enqueue('', { ttl: '0002', receivedAt: 100999 });
    advance(1010);
    expectExceptions(A);
    assert.equal(state().history.length, 1);
    assert.equal(session.getState().neighbors.find(peer => peer.portId === '1').lastSeen, 100999);
    advance(1989);
    expectExceptions();
    assert.equal(state().history[0].receivedAt, 102999);

    // A later ordinary advertisement re-creates the neighbor, without reviving the expired prefix.
    receive(update('81', addA), { ttl: '0001' });
    enqueue('', { receivedAt: 104000 });
    advance(1010);
    expectExceptions();
    assert.equal(session.getState().neighbors.length, 2);
}

{
    const { session, receive, advance, state, expectExceptions } = fixture();
    // An ordinary LLDP advertisement renews this port even without a prefix TLV.
    receive(update('81', addA), { ttl: '0001' });
    advance(900);
    receive('', { ttl: '0002' });
    session.clearNeighbors();
    assert.equal(session.getState().neighbors.length, 0);
    advance(1999);
    expectExceptions(A);
    advance(1);
    expectExceptions();
    assert.match(state().history[0].detail, /TTL 到期/u);

    // Neither a different port nor a malformed update may renew port 1.
    receive(update('81', addA), { ttl: '0001' });
    advance(900);
    receive('', { port: '32' });
    receive(update('81', 'fe04 48b02d 01'));
    expectExceptions(A);
    advance(100);
    expectExceptions();
    assert.equal(state().history[0].portId, '1');
}

for (const shutdown of [false, true]) {
    const { session, receive, advance, state, expectExceptions } = fixture();
    // TTL can expire before the 30-second reassembly deadline.
    receive(update('81', addA, addV6));
    receive(update('c1', addB), { ttl: '0001' });
    advance(999);
    expectExceptions(A, V6);
    assert.equal(state().pendingFrames, 1);
    if (shutdown) receive('', { ttl: '0000' });
    else advance(1);
    assert.equal(session.getState().neighbors.length, 0);
    expectExceptions();
    assert.equal(state().pendingFrames, 0);
    assert.equal(state().lastUpdate, null);
    const reset = state().history[0];
    assert.equal(reset.outcome, 'reset');
    assert.equal(reset.portId, '1');
    assert.deepEqual([...reset.removed].sort(), [A, V6]);
    assert.match(reset.detail, shutdown ? /TTL=0/u : /TTL 到期/u);
    if (shutdown) {
        assert.equal(reset.rawHex, '0180c200000e02000000000288cc0207040200000000aa04020531060200000000');
    }
    receive(update('01', addB));
    expectExceptions();
    assert.equal(state().history[0].outcome, 'discarded');
}

{
    const { receive, advance, state, expectExceptions } = fixture();
    // Shared prefixes remain active until the last advertising port is gone.
    receive(update('81', addA, addV6), { ttl: '0001' });
    const other = receive(update('81', addA, addB), { port: '32' }).lastUpdate;
    expectExceptions(A, B, V6);
    receive('', { ttl: '0000', id: secondChassis });
    expectExceptions(A, B, V6);
    advance(1000);
    expectExceptions(A, B);
    assert.equal(state().history[0].portId, '1');
    assert.deepEqual(state().history[0].removed, [V6]);
    assert.deepEqual(state().lastUpdate, other);
    receive(update('80', addA));
    receive('', { ttl: '0000', port: '32' });
    expectExceptions(A);
    assert.equal(state().history[0].portId, '2');
    assert.deepEqual(state().history[0].removed, [B]);
}

{
    const { receive, advance, state, expectExceptions } = fixture();
    // Losing port 1 must not discard the pending update on port 2.
    receive(update('c1', addA), { ttl: '0001' });
    receive(update('c1', addB), { port: '32' });
    advance(1000);
    assert.equal(state().pendingFrames, 1);
    receive(update('01', addV6), { port: '32' });
    expectExceptions(B, V6);
    assert.equal(state().lastUpdate.frames, 2);
}

{
    const { session, receive, advance, state, expectExceptions } = fixture();
    const name = '0a02 5357'; // Both chassis announce "SW" on port "1" using the same Ethernet source.
    receive(name + update('81', addA, addV6), { ttl: '0001' });
    receive(name + update('81', addA, addB), { id: secondChassis });
    const main = session.getState();
    assert.equal('neighborSnapshots' in main, false);
    const [first, second] = main.neighbors;
    assert.notEqual(first.id, second.id);
    assert.equal(first.prefixCount, 2);
    assert.equal(second.prefixCount, 2);
    assert.equal('exceptions' in first, false);
    expectExceptions(A, B, V6);
    const view = id => session.getNeighborPrefixes(id);
    const one = view(first.id);
    const two = view(second.id);
    assert.equal(one.running, true);
    assert.deepEqual(one.neighbor, {
        id: first.id,
        systemName: 'SW',
        chassisId: '02:00:00:00:00:aa',
        portId: '1',
        sourceMac: '02:00:00:00:00:02'
    });
    assert.deepEqual(one.receiver.exceptions, [A, V6]);
    assert.deepEqual(two.receiver.exceptions, [A, B]);
    assert.deepEqual(two.receiver.lastUpdate, main.receiver.lastUpdate);
    assert.equal(main.receiver.lastUpdate.chassisId, second.chassisId);
    assert.equal(main.receiver.lastUpdate.portId, second.portId);
    assert.equal(main.receiver.lastUpdate.sourceMac, second.sourceMac);
    assert.deepEqual(main.receiver.history[0].added, [B]);
    assert.deepEqual(two.receiver.history[0].added, [A, B]);
    assert.equal(one.receiver.history.length, 1);
    assert.equal(one.receiver.history[0].neighborId, first.id);
    assert.equal(two.receiver.history.length, 1);
    assert.equal(two.receiver.history[0].neighborId, second.id);

    // A distinct port subtype has the same displayed name but no extensions.
    receive(name, { portType: '07' });
    const ordinary = session.getState().neighbors[2];
    assert.equal(ordinary.prefixCount, 0);
    assert.equal(ordinary.portId, first.portId);
    assert.notEqual(ordinary.id, first.id);
    assert.equal(view(ordinary.id).neighbor.id, ordinary.id);
    const empty = { exceptions: [], lastUpdate: null, pendingFrames: 0, warning: '', history: [] };
    assert.deepEqual(view(ordinary.id).receiver, empty);
    for (const missing of ['', undefined, 'SW', first.chassisId]) {
        assert.equal(view(missing).neighbor, null);
        assert.deepEqual(view(missing).receiver, empty);
    }

    session.clearNeighbors();
    assert.deepEqual(session.getState().neighbors, []);
    assert.deepEqual(view(first.id), one);
    advance(1000);
    expectExceptions(A, B);
    const expired = view(first.id);
    assert.equal(expired.neighbor, null);
    assert.equal(expired.receiver.lastUpdate, null);
    assert.deepEqual(expired.receiver.exceptions, []);
    assert.equal(expired.receiver.history[0].outcome, 'reset');
    assert.match(expired.receiver.history[0].detail, /TTL 到期/u);
    assert.deepEqual(expired.receiver.history[0].removed, [A, V6]);
    assert.deepEqual(state().history[0].removed, [V6]);
    assert.deepEqual(view(second.id), two);
    receive('', { ttl: '0000', id: secondChassis });
    expectExceptions();
    assert.equal(view(second.id).neighbor, null);
    assert.match(view(second.id).receiver.history[0].detail, /TTL=0/u);
}

{
    const { session, receive, state, expectExceptions } = fixture();
    receive(update('c1', addA));
    receive(update('c1', addB), { id: secondChassis });
    const [first, second] = session.getState().neighbors;
    const view = peer => session.getNeighborPrefixes(peer.id).receiver;
    assert.equal(state().pendingFrames, 2);
    assert.equal(view(first).pendingFrames, 1);
    assert.equal(view(second).pendingFrames, 1);
    receive(update('41', 'fe04 48b02d 01'), { id: secondChassis });
    assert.equal(view(second).pendingFrames, 0);
    assert.equal(view(second).history[0].outcome, 'discarded');
    assert.ok(view(second).warning);
    assert.equal(view(first).pendingFrames, 1);
    assert.equal(view(first).warning, '');
    receive(update('01', addV6));
    expectExceptions(A, V6);
    assert.deepEqual(view(first).exceptions, [A, V6]);
    assert.deepEqual(view(second).exceptions, []);
    assert.ok(view(second).warning);
    receive(update('80', addB), { id: secondChassis });
    assert.equal(view(second).warning, '');
    expectExceptions(A, B, V6);
    receive(update('80'));
    assert.deepEqual(view(first).exceptions, []);
    expectExceptions(B);
}

{
    const { session, receive, advance } = fixture();
    receive(update('81', addA, addV6));
    receive(update('81', addA, addB), { id: secondChassis });
    receive('', { port: '32' });
    const [first, second, ordinary] = session.getState().neighbors;
    receive(update('c1', addB));
    session.clearNeighbors();
    const stopped = session.stop();
    assert.deepEqual(stopped.neighbors, []);
    assert.equal(stopped.neighborSnapshots.length, 3);
    assert.equal('neighborSnapshots' in session.getState(), false);
    advance(120000);
    const saved = new Map(stopped.neighborSnapshots.map(snapshot => [snapshot.neighbor.id, snapshot]));
    for (const [id, snapshot] of saved) {
        assert.equal(snapshot.running, false);
        assert.equal(snapshot.receiver.pendingFrames, 0);
        assert.ok(snapshot.receiver.history.every(entry => entry.neighborId === id));
        assert.deepEqual(session.getNeighborPrefixes(id), snapshot);
    }
    assert.equal(saved.get(first.id).receiver.history[0].outcome, 'discarded');
    assert.deepEqual(saved.get(first.id).receiver.exceptions, [A, V6]);
    assert.deepEqual(saved.get(second.id).receiver.exceptions, [A, B]);
    assert.deepEqual(saved.get(ordinary.id).receiver.exceptions, []);
    session.start({ interfaceId: 'test', mode: 'listen' });
    assert.deepEqual(session.getState().neighbors, []);
    assert.equal(session.getNeighborPrefixes(first.id).neighbor, null);
    assert.deepEqual(session.getNeighborPrefixes(first.id).receiver.history, []);
    assert.deepEqual(saved.get(first.id).receiver.exceptions, [A, V6]);
}

{
    const { receive, expectExceptions, warnings } = fixture();
    const malformed = receive('fe04 48b02d 00');
    assert.match(malformed.history[0].detail, /已忽略/u);
    const masked = receive(update('80', addA.replace('c0000200', 'c00002ff')));
    assert.match(masked.history[0].detail, /主机位非零/u);
    assert.match(warnings.at(-1), /192\.0\.2\.0\/24/u);
    expectExceptions(A);
}

{
    const { receive, state } = fixture();
    // Each batch fits in a single 1500-byte LLDPDU. The committed table spans many more
    // updates than the bounded frame history and must not be truncated with it.
    for (let i = 0; i < 4096; i += 100) {
        const entries = Array.from(
            { length: Math.min(100, 4096 - i) },
            (_, n) => 'fe0b 48b02d 01 20 00 00 0a00' + (i + n).toString(16).padStart(4, '0')
        );
        receive(update('80', ...entries));
    }
    const complete = state();
    assert.equal(complete.exceptions.length, 4096);
    assert.equal(complete.exceptions[0], '10.0.0.0/32');
    assert.equal(complete.exceptions.at(-1), '10.0.15.255/32');
    const rejected = receive(update('80', addB));
    assert.match(rejected.warning, /容量/u);
    assert.deepEqual(rejected.exceptions, complete.exceptions);
    assert.deepEqual(receive(update('81', addA)).exceptions, [A]);
}

console.log('LLDP prefix exception session receive tests passed');
