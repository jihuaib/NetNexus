const assert = require('node:assert/strict');
const { encodeFrame } = require('../../electron/utils/lldp/codec');
const { createTransport } = require('../../electron/utils/lldp/transport');

const adapter = { id: 'eth0/02:00:00:00:00:01', name: '以太网', mac: '02:00:00:00:00:01', addresses: [] };
const config = { sourceMac: adapter.mac, chassisId: adapter.mac, portId: 'eth0', ttl: 120 };
const frame = encodeFrame(config);

function fixture(overrides = {}) {
    const calls = [];
    const handle = {};
    const pcap = {
        interfaces: () => [{ ...adapter, device: 'eth0' }],
        open(device, snaplen, promiscuous, timeout) {
            calls.push('open');
            assert.equal(device, 'eth0');
            assert(snaplen >= 1522 && snaplen <= 2048);
            assert.equal(promiscuous, 1);
            assert(timeout > 0);
            return handle;
        },
        datalink: () => 1,
        compile(h, program, filter) {
            calls.push('compile');
            assert.equal(h, handle);
            assert.equal(program.length, 16);
            for (const offset of [12, 16, 20]) assert(filter.includes('ether[' + offset + ':2] = 0x88cc'));
            return 0;
        },
        setFilter() {
            calls.push('filter');
            return 0;
        },
        freeCode: () => calls.push('free'),
        setNonblock(h, enabled) {
            assert.equal(h, handle);
            assert.equal(enabled, 1);
            calls.push('nonblock');
            return 0;
        },
        send(h, data, len) {
            assert.equal(h, handle);
            assert.equal(data.length, len);
            calls.push('send');
            return 0;
        },
        read: () => frame,
        close: () => calls.push('close'),
        error: () => 'test error',
        ...overrides
    };
    return { ...createTransport(() => pcap), pcap, calls };
}

const service = fixture();
assert.deepEqual(service.listInterfaces(), [adapter]);
assert.throws(() => service.openTransport('eth0'), /网卡不存在/);
assert.deepEqual(service.calls, []);
const link = service.openTransport(adapter.id);
assert.equal(link.mac, adapter.mac);
service.pcap.isLinkUp = selected => {
    assert.equal(selected.id, adapter.id);
    assert.equal(selected.device, 'eth0');
    return true;
};
assert.equal(link.isLinkUp(), true);
service.pcap.isLinkUp = () => false;
assert.equal(link.isLinkUp(), false);
assert.equal(link.read(), frame);
link.send(frame);
link.send(encodeFrame(config, 0));
for (const offset of [0, 6, 12, 14]) {
    const invalid = Buffer.from(frame);
    invalid[offset] ^= 0x80;
    assert.throws(() => link.send(invalid), /无效/);
}
assert.throws(() => link.send(Buffer.alloc(2)), /无效/);
assert.throws(() => link.send('abc'), /无效/);
service.pcap.send = () => -1;
assert.throws(() => link.send(frame), /发送 LLDP 报文失败/);
link.close();
link.close();
assert.equal(link.read(), null);
assert.throws(() => link.send(frame), /已关闭/);
assert.deepEqual(service.calls, ['open', 'compile', 'filter', 'free', 'nonblock', 'send', 'send', 'close']);

service.pcap.interfaces = () => [];
assert.throws(() => service.openTransport(adapter.id), /网卡不存在/);
for (const [op, reason, released] of [
    ['open', /权限/, []],
    ['datalink', /以太网/, ['open', 'close']],
    ['compile', /编译/, ['open', 'close']],
    ['setFilter', /设置/, ['open', 'compile', 'free', 'close']],
    ['setNonblock', /非阻塞/, ['open', 'compile', 'filter', 'free', 'close']]
]) {
    const failed = fixture({ [op]: () => (op === 'open' ? null : -1) });
    assert.throws(() => failed.openTransport(adapter.id), reason);
    assert.deepEqual(failed.calls, released);
}
console.log('LLDP transport tests passed');
