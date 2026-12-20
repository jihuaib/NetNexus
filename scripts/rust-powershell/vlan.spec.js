const { test } = require('@playwright/test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const read = file => fs.readFileSync(path.resolve(__dirname, '../..', file), 'utf8');
const fixture = read('test/ci/vlan_windows.js').match(/const mocks = `([\s\S]+?)`;/)[1];
const query = read('rust/main-process/network-tools/src/windows_vlan.ps1');
const write = read('rust/main-process/network-tools/src/windows_vlan_write.ps1');
const parent = "外部 '[$(throw 1)]";
const existing = { parent, name: 'NetNexus-VLAN-20-12345678', vlanId: 20 };
const config = { parent, vlanId: 30, ipv4: '192.0.2.1/24', ipv6: '2001:db8::1/64' };

test('PowerShell VLAN queries, dual stack, ownership and rollback use the original mock switches', async () => {
    let events;
    let mocks = '';
    function invoke(input) {
        // Replace all platform calls with the same Hyper-V and NetTCPIP fakes
        // used in the original. The real Windows role check is verified by Rust.
        const body = (input.action ? query + write : query)
            .replace(/\b((?:Get|Set|Add|Remove)-VM\w+|Get-NetAdapter|(?:New|Get)-NetIPAddress)\b/g, 'Mock$1')
            .replace(/\$principal = .*\nif \(-not \$principal\.IsInRole.*\{/, 'if ($false) {');
        assert.doesNotMatch(body, /\b(?:Set|Add|Remove)-VM\w+|\bNew-NetIPAddress/);
        const data = Buffer.from(JSON.stringify(input)).toString('base64');
        const command = [
            "$ErrorActionPreference = 'Stop'",
            mocks,
            "$config = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('" + data + "')) | ConvertFrom-Json",
            'try {',
            body,
            '} catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }'
        ].join('\n');
        const cli =
            process.env.NETNEXUS_POWERSHELL_DOCKER === '1'
                ? [
                      'docker',
                      'run',
                      '--platform=linux/amd64',
                      '--rm',
                      '--network=none',
                      '--cap-drop=ALL',
                      '--entrypoint',
                      'pwsh',
                      'mcr.microsoft.com/powershell:lts-ubuntu-22.04'
                  ]
                : ['pwsh'];
        const result = spawnSync(cli.shift(), [...cli, '-NoProfile', '-NonInteractive', '-Command', command], {
            encoding: 'utf8'
        });
        if (result.error) throw result.error;
        events = result.stderr.trim().split(/\r?\n/);
        if (result.status !== 0) throw new Error(result.stderr);
        return result.stdout.trim();
    }
    const backend = {
        list: async () => JSON.parse(invoke({})),
        create: async data => invoke({ ...data, action: 'create' }),
        remove: async data => invoke({ ...data, action: 'delete' })
    };
    await assert.rejects(backend.list(), /Hyper-V/);
    mocks = fixture;
    const inventory = {
        parents: [parent],
        interfaces: [{ ...existing, isUp: true, addresses: ['192.0.2.2/24'] }]
    };
    const created = 'NetNexus-VLAN-30-12345678';
    assert.deepEqual(await backend.list(), inventory);
    assert.equal(await backend.create(config), created);
    assert.deepEqual(events, ['tag 30', '130 192.0.2.1/24', '130 2001:db8::1/64']);
    await assert.rejects(backend.create({ ...config, ipv4: '192.0.2.99/24' }), /IP conflict/);
    assert(events.includes('remove 30'));
    await assert.rejects(backend.create({ ...config, vlanId: 10 }), /相同 VLAN/);
    await assert.rejects(backend.create({ ...config, parent: 'Private' }), /外部虚拟交换机/);
    await assert.rejects(backend.remove({ ...existing, name: 'Other' }), /发生变化/);
    await assert.rejects(backend.remove({ ...existing, vlanId: 40, name: 'NetNexus-VLAN-40-12345678' }), /发生变化/);
    await backend.remove(existing);
    assert.deepEqual(events, ['remove 20']);
});
