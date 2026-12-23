const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const LldpSession = require('../../electron/utils/lldp/session');
const { encodeFrame } = require('../../electron/utils/lldp/codec');

// Use the real file transport and a simulated link. Do not write to the user's log directory.
process.env.NETNEXUS_PROTOCOL_SERVICE = 'netnexus.protocol.lldp';
const logger = require('../../electron/log/logger');
const file = logger.raw().transports.file;
assert.equal(file.fileName, 'protocol-lldp.log');
const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'netnexus-lldp-'));
const target = path.join(directory, file.fileName);
file.resolvePathFn = () => target;

function entries(event, level) {
    const marker = ' LLDP ' + event + ' ';
    return fs
        .readFileSync(target, 'utf8')
        .split(/\r?\n/u)
        .filter(line => line.includes(marker))
        .map(line => {
            assert.ok(line.includes('[' + level + ']'), line);
            return JSON.parse(line.slice(line.indexOf(marker) + marker.length));
        });
}

const local = '02:00:00:00:00:01';
const remote = {
    sourceMac: '02:00:00:00:00:02',
    chassisId: '02:00:00:00:00:aa',
    portId: 'GE0/0/1',
    systemName: 'SPINE1\r\n[error] name\u2028line',
    portDescription: '上联',
    systemDescription: 'test',
    deviceType: 'bridge',
    managementAddress: '192.0.2.1',
    ttl: 120
};
let now = 100000;
let up = true;
const queue = [];
const session = new LldpSession(
    () => ({
        mac: local,
        read: () => queue.shift() || null,
        send: frame => queue.push(frame), // A driver may also return the local advertisement.
        isLinkUp: () => up,
        close() {}
    }),
    () => now,
    logger
);
function poll(...frames) {
    queue.push(...frames);
    session.poll();
}

try {
    const standard = encodeFrame(remote);
    const shutdown = encodeFrame(remote, 0);
    const config = { interfaceId: 'lab', mode: 'listen' };
    session.start(config);
    poll(standard);
    assert.equal(fs.existsSync(target), false);

    logger.setLevel('debug');
    const tagged = Buffer.concat([
        standard.subarray(0, 12),
        Buffer.from('88a800018100600a', 'hex'),
        standard.subarray(12)
    ]);
    poll(tagged);
    const [rx] = entries('接收报文', 'debug');
    for (const key of Object.keys(remote).filter(key => key !== 'deviceType')) assert.equal(rx[key], remote[key]);
    assert.equal(rx.direction, 'RX');
    assert.equal(rx.interfaceId, 'lab');
    assert.equal(rx.length, tagged.length);
    assert.equal(rx.destinationMac, '01:80:c2:00:00:0e');
    assert.equal(rx.agent, 'nearest-bridge');
    assert.deepEqual(rx.vlanIds, [1, 10]);
    assert.deepEqual(rx.capabilities, ['Bridge']);
    assert.equal(rx.chassisSubtype, 4);
    assert.equal(rx.portSubtype, 5);
    assert.equal(rx.chassisType, 'MAC 地址');
    assert.equal(rx.portType, '接口名称');
    assert.equal(rx.nvidia, undefined);
    assert.equal(entries('邻居 TTL 刷新', 'debug').length, 1);
    assert.doesNotMatch(fs.readFileSync(target, 'utf8'), /[\u2028\u2029]|\n\[error\] name/u);

    const header = '0180c200000e02000000000288cc0207040200000000aa0402053106020078fe0548b02d00';
    const prefix = 'fe0b48b02d010800000a000000';
    const restored = 'fe0b48b02d01180080c0a80100';
    const v6 = 'fe1748b02d0220000020010db8000000000000000000000000';
    const fragment = Buffer.from(header + 'c1' + prefix + restored + v6 + '0000', 'hex');
    poll(fragment);
    const detail = entries('接收报文', 'debug').at(-1).nvidia;
    assert.deepEqual(detail, {
        type: '周期更新',
        S: 1,
        M: 1,
        prefixCount: 3,
        prefixes: [
            { prefix: '10.0.0.0/8', W: 0 },
            { prefix: '192.168.1.0/24', W: 1 },
            { prefix: '2001:db8::/32', W: 0 }
        ]
    });
    assert.equal(entries('邻居创建', 'info')[0].portId, '1');
    now += 30000;
    poll();
    assert.match(entries('NVIDIA 前缀更新已丢弃', 'warn')[0].reason, /重组超时/u);
    assert.equal(entries('NVIDIA 前缀重组定时器停止', 'debug')[0].elapsedMs, 30000);

    logger.setLevel('info');
    poll(shutdown, Buffer.from(header + '80' + prefix + '0000', 'hex'));
    assert.equal(entries('收到 TTL=0 关闭通告', 'info')[0].portId, remote.portId);
    assert.equal(entries('接收报文', 'debug').length, 2);
    now += 120000;
    poll();
    const [expired] = entries('邻居 TTL 到期', 'info');
    assert.equal(expired.portId, '1');
    assert.equal(expired.prefixes, 1);
    assert.equal(entries('NVIDIA 邻居前缀已清理', 'info')[0].removed, 1);
    poll(standard);
    now += 120000;
    poll();
    assert.equal(entries('邻居 TTL 到期', 'info')[1].prefixes, 0);

    poll(standard);
    up = false;
    now += 1000;
    poll();
    now += 1000;
    poll();
    assert.equal(entries('链路断开，清除邻居和前缀', 'warn').length, 1);
    up = true;
    now += 1000;
    poll();
    assert.equal(entries('链路恢复，重新监听', 'info').length, 1);

    logger.setLevel('error');
    poll(Buffer.from(header + '80' + prefix.replace('01080000', '01210000') + '0000', 'hex'));
    assert.equal(entries('LLDP 前缀 TLV 长度或掩码长度无效，已丢弃整帧', 'error')[0].portId, '1');
    session.stop('capture failed');
    assert.equal(entries('网卡收发异常，停止监听', 'error')[0].error, 'capture failed');

    logger.setLevel('debug');
    session.start({ ...config, ...remote, mode: 'both', interval: 30 });
    poll();
    session.stop();
    assert.deepEqual(
        entries('发送报文', 'debug').map(tx => [tx.direction, tx.ttl]),
        [
            ['TX', 120],
            ['TX', 0]
        ]
    );
    assert.equal(entries('接收报文', 'debug').length, 2, 'local echo must not be logged as RX');
    const before = fs.statSync(target).size;
    logger.setLevel('off');
    session.start(config);
    poll(standard, shutdown, fragment);
    session.stop('capture failed');
    assert.equal(fs.statSync(target).size, before);
    console.log('LLDP decoded frames, aging, link events and live log-level changes passed');
} finally {
    logger.setLevel('off');
    if (fs.existsSync(target)) fs.unlinkSync(target);
    fs.rmdirSync(directory);
}
