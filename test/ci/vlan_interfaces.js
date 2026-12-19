const assert = require('assert').strict;
const { execFileSync } = require('child_process');
const { createVlanService } = require('../../electron/utils/vlan');

const inventory = `lo0: flags=8049<UP,LOOPBACK,RUNNING,MULTICAST> mtu 16384
en0: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500
en3: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500
en4: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500
vlan0: flags=8843<UP,BROADCAST,RUNNING,SIMPLEX,MULTICAST> mtu 1500
    inet 192.0.2.1 netmask 0xffffff80 broadcast 192.0.2.127
    inet6 fe80::1%vlan0 prefixlen 64 scopeid 0x20
    inet6 2001:db8::1 prefixlen 64
    vlan: 100 parent interface: en3
vlan1: flags=8803<UP,BROADCAST,SIMPLEX,MULTICAST> mtu 1500
    vlan: 4094 parent interface: en3
    status: inactive
vlan2: flags=8802<BROADCAST,SIMPLEX,MULTICAST> mtu 1500
    vlan: 0 parent interface: <none>
`;

async function main() {
    const writes = [];
    let cancel = false;
    const service = createVlanService('darwin', async (file, args) => {
        if (file === '/sbin/ifconfig') {
            assert.deepEqual(args, ['-a']);
            return inventory;
        }
        if (file === '/usr/sbin/networksetup') {
            assert.deepEqual(args, ['-listdevicesthatsupportVLAN']);
            return 'en3\nDevice: en4\n';
        }
        assert.equal(file, '/usr/bin/osascript');
        assert.match(args[1], /quoted form of/);
        assert.match(args[1], /with administrator privileges/);
        writes.push(args.slice(2));
        if (cancel) throw new Error('User canceled. (-128)');
        return 'vlan3\n';
    });
    const existing = { name: 'vlan0', parent: 'en3', vlanId: 100 };
    assert.deepEqual(await service.list(), {
        platform: 'darwin',
        parents: ['en3', 'en4'],
        interfaces: [
            { ...existing, isUp: true, addresses: ['192.0.2.1/25', '2001:db8::1/64'] },
            { name: 'vlan1', parent: 'en3', vlanId: 4094, isUp: false, addresses: [] }
        ]
    });

    const config = { parent: 'en4', vlanId: 100, ipv4: '192.0.2.1/24', ipv6: '2001:db8::1/64' };
    for (const vlanId of [0, -1, 4095, '10', 1.1, null, NaN]) {
        await assert.rejects(service.create({ ...config, vlanId }), /VLAN ID/);
    }
    for (const parent of ['en0', 'vlan1', '', 'en3\nexit', 'en3;true']) {
        await assert.rejects(service.create({ ...config, parent }), /父接口/);
    }
    for (const ipv4 of ['192.0.2.1/0', '192.0.2.1/33', '256.0.0.1/24', '192.0.2.1/24\nup', '::1/32', 1]) {
        await assert.rejects(service.create({ ...config, ipv4 }), /IPv4/);
    }
    for (const ipv6 of ['fe80::1%en4/64', '2001:db8::1/129', '::2', '::1/64/64', '192.0.2.1/24']) {
        await assert.rejects(service.create({ ...config, ipv6 }), /IPv6/);
    }
    await assert.rejects(service.create(existing), /已存在/);
    await assert.rejects(service.remove({ ...existing, name: 'en3' }), /配置已变化/);
    await assert.rejects(service.remove({ ...existing, parent: 'en4' }), /配置已变化/);
    await assert.rejects(service.remove({ ...existing, vlanId: 200 }), /配置已变化/);
    await assert.rejects(createVlanService('freebsd').list(), /不支持/);
    assert.equal(writes.length, 0);

    cancel = true;
    await assert.rejects(service.create(config), /已取消/);
    cancel = false;
    const pending = service.create({ ...config, name: 'en3', ipv6: ' 2001:db8::1/64 ' });
    await assert.rejects(service.remove(existing), /正在操作/);
    assert.deepEqual(await pending, { name: 'vlan3' });
    assert.deepEqual(writes[1].slice(1), ['vlan', 'en4', '100', '192.0.2.1/24', '2001:db8::1/64']);
    await service.create({ parent: 'en3', vlanId: 1 });
    assert.deepEqual(writes[2].slice(1), ['vlan', 'en3', '1', '', '']);
    await service.remove(existing);
    assert.deepEqual(writes[3].slice(1), ['vlan', 'vlan0', 'en3', '100']);

    if (process.platform !== 'win32') {
        // Exercise the exact transaction with a fake ifconfig, including the rollback trap.
        function simulate([script, ...args], failAt = '') {
            const mock = `fake_ifconfig() {
                echo "$@" >&2
                if [ "$*" = "vlan create" ]; then echo vlan3; fi
                if [ "$*" = "vlan0" ]; then printf '\\tvlan: 100 parent interface: en3\\n'; fi
                [ "$*" != "$FAIL_AT" ]
            }`;
            const body = script.replaceAll('/sbin/ifconfig', 'fake_ifconfig');
            return execFileSync('/bin/sh', ['-c', mock + '\n' + body, ...args], {
                stdio: 'pipe',
                env: { FAIL_AT: failAt },
                encoding: 'utf8'
            });
        }
        assert.equal(simulate(writes[1]), 'vlan3\n');
        assert.equal(simulate(writes[2]), 'vlan3\n');
        assert.throws(
            () => simulate(writes[1], 'vlan create'),
            err => !err.stderr.includes('destroy')
        );
        assert.throws(
            () => simulate(writes[1], 'vlan3 inet6 2001:db8::1/64 alias'),
            err => err.stderr.includes('vlan3 destroy')
        );
        assert.equal(simulate(writes[3]), '');
        assert.throws(
            () => simulate([...writes[3].slice(0, -1), '101']),
            err => err.stderr.includes('配置已变化') && !err.stderr.includes('destroy')
        );
    }
    console.log('VLAN interface validation and macOS transactions passed');
}

main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
