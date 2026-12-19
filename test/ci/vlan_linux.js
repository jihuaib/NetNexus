const assert = require('node:assert/strict');
const { createLinuxBackend } = require('../../electron/utils/vlan/linux');

const ip = '/sbin/ip';
const pkexec = '/usr/bin/pkexec';
const parent = { ifname: 'eth0', link_type: 'ether', addr_info: [] };
const target = { parent: 'eth0', vlanId: 100, name: 'eth0.100' };
const vlan = {
    ifindex: 16,
    ifname: target.name,
    link: target.parent,
    link_type: 'ether',
    operstate: 'UP',
    linkinfo: { info_kind: 'vlan', info_data: { protocol: '802.1Q', id: target.vlanId } },
    addr_info: [
        { family: 'inet', local: '192.0.2.1', prefixlen: 24, scope: 'global' },
        { family: 'inet6', local: '2001:db8::1', prefixlen: 64, scope: 'global' },
        { family: 'inet6', local: 'fe80::1', prefixlen: 64, scope: 'link' }
    ]
};
const qinq = {
    ...vlan,
    ifname: 's-vlan',
    linkinfo: { info_kind: 'vlan', info_data: { protocol: '802.1ad', id: 200 } }
};

function fixture({ links = [parent], write, isRoot = false, paths = [ip, pkexec] } = {}) {
    const writes = [];
    const run = async (file, args, input) => {
        if (args[0] === '-json') {
            assert.equal(file, ip);
            assert.deepEqual(args, ['-json', '-details', 'address', 'show']);
            return JSON.stringify(links);
        }
        writes.push({ file, args, input });
        return write?.(writes.length, links);
    };
    const backend = createLinuxBackend(run, { exists: path => paths.includes(path), isRoot });
    return { ...backend, writes };
}

async function main() {
    const down = { ...vlan, ifname: 'lab', addr_info: [], operstate: 'DOWN', flags: ['UP'] };
    down.linkinfo = { info_kind: 'vlan', info_data: { protocol: '802.1q', id: 1 } };
    const existing = fixture({
        links: [
            { ifname: 'lo', link_type: 'loopback' },
            parent,
            vlan,
            down,
            qinq,
            { ...parent, ifname: 'bad#name' },
            { ...vlan, ifname: 'stacked', link: qinq.ifname },
            { ...vlan, ifname: 'unknown', linkinfo: { info_kind: 'vlan', info_data: { id: 300 } } }
        ]
    });
    assert.deepEqual(await existing.list(), {
        parents: ['eth0'],
        interfaces: [
            { ...target, isUp: true, addresses: ['192.0.2.1/24', '2001:db8::1/64'] },
            { name: 'lab', parent: 'eth0', vlanId: 1, isUp: false, addresses: [] }
        ]
    });
    for (const changed of [{ name: 'eth0' }, { parent: 'eth1' }, { vlanId: 200 }, { name: 's-vlan', vlanId: 200 }]) {
        await assert.rejects(existing.remove({ ...target, ...changed }), /已变更/);
    }
    await assert.rejects(existing.create({ parent: 'eth0.100', vlanId: 200 }), /父接口已变更/);
    assert.equal(existing.writes.length, 0);
    await existing.remove(target);
    const deletion = existing.writes[0].args;
    assert.deepEqual(deletion.slice(0, 3), ['--disable-internal-agent', '/bin/sh', '-c']);
    assert.match(deletion[3], /ifindex/);
    assert(!deletion[3].includes(target.name));
    assert.deepEqual(deletion.slice(4), ['vlan', ip, target.name, '16']);

    const user = fixture();
    for (const unsafe of [
        { parent: 'eth0\nlink' },
        { vlanId: '1\n' },
        { ipv4: '192.0.2.1/24\nlink' },
        { ipv6: '::1/64 #' }
    ]) {
        await assert.rejects(user.create({ ...target, ...unsafe }), /参数无效/);
    }
    const name = await user.create({ parent: 'eth0', vlanId: 100, ipv4: '192.0.2.1/24', ipv6: '2001:db8::1/64' });
    assert.equal(name, target.name);
    assert.deepEqual(user.writes, [
        {
            file: pkexec,
            args: ['--disable-internal-agent', ip, '-batch', '-'],
            input:
                'link add link eth0 name eth0.100 type vlan protocol 802.1Q id 100\n' +
                'address add 192.0.2.1/24 dev eth0.100\naddress add 2001:db8::1/64 dev eth0.100\nlink set dev eth0.100 up\n'
        }
    ]);

    const usbName = 'enx001122334455';
    const root = fixture({
        isRoot: true,
        paths: [ip],
        links: [
            { ...parent, ifname: usbName, altnames: ['nn0.4094'] },
            { ...parent, ifname: 'nn1.4094' }
        ]
    });
    assert.equal(await root.create({ parent: usbName, vlanId: 4094 }), 'nn2.4094');
    assert.equal(root.writes[0].file, ip);
    assert.doesNotMatch(root.writes[0].input, /address add/);

    await assert.rejects(fixture({ paths: [] }).list(), /iproute2/);
    await assert.rejects(fixture({ paths: [ip] }).create(target), /pkexec/);
    await assert.rejects(fixture({ links: {} }).list(), /格式错误/);
    for (const [code, message] of [
        [126, /取消/],
        [127, /polkit/]
    ]) {
        const denied = fixture({
            write() {
                throw Object.assign(new Error(), { code });
            }
        });
        await assert.rejects(denied.create(target), message);
        assert.equal(denied.writes.length, 1);
    }

    // 只有首条创建命令成功且接口仍然匹配，才可尝试回滚。
    for (const [line, current, count] of [
        [1, vlan, 1],
        [2, vlan, 2],
        [2, { ...vlan, link: 'other' }, 1]
    ]) {
        const failed = fixture({
            write(index, links) {
                if (index !== 1) return;
                links.push(current);
                throw Object.assign(new Error('failed'), { stderr: `Command failed -:${line}\n` });
            }
        });
        const expected = line === 1 ? /802\.1Q/ : current === vlan ? /已移除新建的/ : /未能回滚/;
        await assert.rejects(failed.create(target), expected);
        assert.equal(failed.writes.length, count);
        if (count === 2) assert.deepEqual(failed.writes[1].args, existing.writes[0].args);
    }
}

main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
