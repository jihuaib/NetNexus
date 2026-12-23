const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const plugin = path.resolve(__dirname, '../../electron/resources/wireshark/netnexus-lldp-nvidia.lua');
const configured = process.env.WIRESHARK_TSHARK_PATH;
function findTshark() {
    if (configured !== undefined) {
        assert.ok(configured && fs.existsSync(configured), 'Invalid WIRESHARK_TSHARK_PATH: ' + configured);
        return path.resolve(configured);
    }
    const windows = process.platform === 'win32';
    const dirs = (process.env.PATH || '').split(path.delimiter).filter(Boolean);
    if (windows) {
        for (const key of ['ProgramW6432', 'ProgramFiles', 'ProgramFiles(x86)']) {
            if (process.env[key]) dirs.push(path.join(process.env[key], 'Wireshark'));
        }
    } else if (process.platform === 'darwin') {
        dirs.push('/Applications/Wireshark.app/Contents/MacOS', '/opt/homebrew/bin', '/usr/local/bin');
    }
    return dirs.map(dir => path.join(dir, windows ? 'tshark.exe' : 'tshark')).find(file => fs.existsSync(file));
}

const tshark = findTshark();
if (!tshark) {
    console.log('SKIP Wireshark LLDP plugin tests: TShark not found. Set WIRESHARK_TSHARK_PATH to run them.');
    process.exit(0);
}
assert.ok(fs.existsSync(plugin), 'Missing Wireshark plugin: ' + plugin);

// Independent wire vectors from Appendix A. The MAC address is both the chassis and port ID.
const mac = '00:1a:2b:3c:4d:5e';
const v4 = 'fe0b 48b02d 01 08 00 00 0a000000';
const restored = 'fe0b 48b02d 01 18 00 80 c0a80100';
const v6 = 'fe17 48b02d 02 20 00 00 20010db8 00000000 00000000 00000000';
const pdu = flags => 'fe05 48b02d 00 ' + flags;
const immediate = pdu('80');
const periodic = pdu('81');
function frame(tlvs, tags = '', ttl = '0078') {
    const bytes = `0180c200000e 001a2b3c4d5e ${tags} 88cc 0207 04 001a2b3c4d5e 0407 03 001a2b3c4d5e 0602 ${ttl}`;
    return Buffer.from((bytes + tlvs + '0000').replace(/\s/gu, ''), 'hex');
}
const mixed = frame(immediate + v4 + 'fe0b 48b02d 01 0c 00 00 ac100000' + v6);
const flush = frame(immediate);
assert.equal(mixed.length, 96);
assert.equal(flush.length, 45);
const cases = [
    ['A.1', frame(immediate + v4), { subtype: '0,1', ipv4: '10.0.0.0', prefix: '10.0.0.0/8', w: '0' }],
    ['A.2', frame(immediate + restored), { w: '1', prefix_length: '24', prefix: '192.168.1.0/24' }],
    ['A.3', frame(immediate + v6), { subtype: '0,2', ipv6: '2001:db8::', prefix: '2001:db8::/32' }],
    [
        'A.4',
        mixed,
        { pdu_type: '0', s: '1', m: '0', prefix_count: '3', prefix: '10.0.0.0/8,172.16.0.0/12,2001:db8::/32' }
    ],
    ['A.5', flush, { flush: '1', prefix_count: '0' }],
    ['Padded flush', Buffer.concat([flush, Buffer.alloc(15)]), { flush: '1' }],
    ['Periodic empty', frame(periodic), { pdu_type: '1', flush: '1' }],
    ['Missing end', flush.subarray(0, -2), { prefix_count: '0' }],
    ['Shutdown', frame(immediate, '', '0000'), { ttl: '0', prefix_count: '0' }],
    ['VLAN', frame(periodic + v4, '8100 0064'), { vlan: '100', prefix: '10.0.0.0/8' }],
    ['QinQ', frame(immediate + v6, '88a8 000a 8100 0014'), { prefix: '2001:db8::/32' }],
    ['Start', frame(pdu('c1') + v4), { s: '1', m: '1', prefix_count: '1' }],
    ['Middle', frame(pdu('41') + v6), { s: '0', m: '1', prefix_count: '1' }],
    ['Empty tail', frame(pdu('01')), { s: '0', m: '0', prefix_count: '0' }],
    ['Empty start', frame(pdu('c0')), { s: '1', m: '1' }],
    ['Ordinary LLDP', frame('0a02 5357')],
    ['Unknown vendor', frame('fe05 123456 00 80')],
    ['Unknown subtype', frame('fe04 48b02d ff')],
    ['Short PDU', frame('fe04 48b02d 00'), { invalid: true }],
    ['Unsupported PDU', frame(pdu('82')), { invalid: true }],
    ['Short IPv4 TLV', frame(immediate + 'fe04 48b02d 01'), { invalid: true }],
    ['IPv4 /33', frame(immediate + v4.replace('01 08', '01 21')), { invalid: true }],
    ['IPv6 /129', frame(periodic + v6.replace('02 20', '02 81')), { invalid: true }],
    [
        'Host bits',
        frame(immediate + 'fe0b 48b02d 01 19 00 00 c00002ff'),
        { noncanonical: true, prefix: '192.0.2.128/25' }
    ],
    ['IPv6 host bits', frame(periodic + v6.replace(/00$/u, '01')), { noncanonical: true, prefix: '2001:db8::/32' }],
    ['Duplicate prefix', frame(immediate + v4 + v4), { prefix_count: '2', w: '0,0' }],
    ['Conflicting W', frame(immediate + v4 + v4.replace('00 00 0a', '00 80 0a')), { invalid: true }],
    ['Missing PDU', frame(v4), { invalid: true }],
    ['Duplicate PDU', frame(immediate + periodic), { invalid: true }]
];

function writeCapture(file) {
    // Little-endian pcap 2.4, Ethernet link type, no FCS.
    const buffers = [Buffer.from('d4c3b2a1020004000000000000000000ffff000001000000', 'hex')];
    cases.forEach(([, bytes], index) => {
        const record = Buffer.alloc(16);
        record.writeUInt32LE(index, 0);
        record.writeUInt32LE(bytes.length, 8);
        record.writeUInt32LE(bytes.length, 12);
        buffers.push(record, bytes);
    });
    fs.writeFileSync(file, Buffer.concat(buffers));
}

function check(dir) {
    const file = path.join(dir, 'lldp.pcap');
    writeCapture(file);
    const env = { ...process.env, WIRESHARK_CONFIG_DIR: dir, APPDATA: dir, XDG_CONFIG_HOME: dir, HOME: dir };
    function run(...args) {
        const result = spawnSync(tshark, ['-n', '-X', 'lua_script:' + plugin, '-r', file, '-T', 'fields', ...args], {
            env,
            encoding: 'utf8',
            windowsHide: true,
            timeout: 30000
        });
        if (result.error) throw result.error;
        assert.equal(result.status, 0, result.stderr);
        assert.doesNotMatch(result.stderr + result.stdout, /Lua (?:Error|Exception)/iu);
        return result.stdout.replace(/\r?\n$/u, '').split(/\r?\n/u);
    }
    const fields = [
        'oui',
        'subtype',
        'pdu_type',
        's',
        'm',
        'w',
        'prefix_length',
        'ipv4',
        'ipv6',
        'prefix',
        'prefix_count',
        'flush',
        'invalid',
        'noncanonical'
    ];
    const columns = [
        'lldp.chassis.id.mac',
        'lldp.port.id.mac',
        'lldp.time_to_live',
        '_ws.lua.error',
        'vlan.id',
        ...fields.map(name => 'netnexus_lldp.' + name)
    ];
    const rows = run(...columns.flatMap(field => ['-e', field]));
    assert.equal(rows.length, cases.length);
    const matching = [];
    cases.forEach(([name, , expected], index) => {
        const [chassis, port, ttl, luaError, vlan, ...values] = rows[index].split('\t');
        assert.deepEqual([chassis, port, ttl, luaError], [mac, mac, expected?.ttl || '120', ''], name);
        if (!expected) return;
        matching.push(String(index + 1));
        const row = Object.fromEntries(fields.map((field, i) => [field, values[i]]));
        row.vlan = vlan;
        row.ttl = ttl;
        assert.ok(
            row.oui.split(',').every(value => Number(value) === 0x48b02d),
            name + ' OUI'
        );
        // TShark emits True/False or 1/0 depending on its version.
        for (const field of ['s', 'm', 'w', 'flush'])
            row[field] = row[field].replace(/True/giu, '1').replace(/False/giu, '0');
        for (const field of ['invalid', 'noncanonical']) row[field] = Boolean(row[field]);
        assert.equal(row.flush === '1', expected.flush === '1', name + ' flush');
        for (const [key, value] of Object.entries({ invalid: false, noncanonical: false, ...expected })) {
            assert.equal(row[key], value, name + ' ' + key + ': ' + row[key]);
        }
    });
    assert.deepEqual(run('-Y', 'netnexus_lldp', '-e', 'frame.number'), matching);
}

const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'netnexus-lldp-'));
try {
    check(dir);
    console.log('Wireshark LLDP plugin passed ' + cases.length + ' offline test cases');
} finally {
    fs.rmSync(dir, { recursive: true, force: true });
}
