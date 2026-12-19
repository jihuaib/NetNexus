const assert = require('assert').strict;
const { spawnSync } = require('child_process');
const { createWindowsBackend } = require('../../electron/utils/vlan/windows');

const parent = "外部 '[$(throw 1)]";
const existing = { parent, name: 'NetNexus-VLAN-20-12345678', vlanId: 20 };
const config = { parent, vlanId: 30, ipv4: '192.0.2.1/24', ipv6: '2001:db8::1/64' };
const created = 'NetNexus-VLAN-30-12345678';
const inventory = {
    parents: [parent],
    interfaces: [{ ...existing, isUp: true, addresses: ['192.0.2.2/24'] }]
};

async function testBridge() {
    const scripts = [];
    const responses = ['\uFEFF' + JSON.stringify(inventory), created + '\r\n', '', 'invalid'];
    const backend = createWindowsBackend(async (file, args) => {
        assert.match(file, /\\WindowsPowerShell\\v1\.0\\powershell\.exe$/i);
        assert.deepEqual(args.slice(0, -1), ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command']);
        scripts.push(args[args.length - 1]);
        return responses.shift();
    });
    assert.deepEqual(await backend.list(), inventory);
    assert.equal(await backend.create(config), created);
    await backend.remove(existing);
    await assert.rejects(backend.list(), /无法解析/);
    const [list, create, remove] = scripts;
    assert.match(list, /PSVersion\.Major -lt 3[\s\S]+Get-Command Get-VMSwitch[\s\S]+ConvertFrom-Json/);
    assert.doesNotMatch(list, / -notin /);
    assert.doesNotMatch(list, /Add-VMNetworkAdapter|Remove-VMNetworkAdapter|Set-VMNetworkAdapterVlan/);
    assert.match(create, /Add-VMNetworkAdapter -ManagementOS/);
    assert.match(create, /Set-VMNetworkAdapterVlan -VMNetworkAdapter \$created -Access/);
    assert.match(create, /Remove-VMNetworkAdapter -VMNetworkAdapter \$created/);
    assert.match(remove, /Remove-VMNetworkAdapter -VMNetworkAdapter \$matching\[0\]/);
    for (const script of [create, remove]) {
        assert(!script.includes(parent));
        assert.match(script, /WindowsBuiltInRole\]::Administrator/);
        assert.doesNotMatch(script, /New-VMSwitch|Set-VMSwitch|Set-NetAdapter|Remove-VMNetworkAdapter -Name/);
        const [, data] = script.match(/FromBase64String\('([^']+)'\)/);
        assert.deepEqual(JSON.parse(Buffer.from(data, 'base64').toString()), script === create ? config : existing);
    }
    const missing = createWindowsBackend(async () => {
        throw Object.assign(new Error(), { code: 'ENOENT' });
    });
    await assert.rejects(missing.list(), /Windows PowerShell/);
}

// No real Hyper-V or NetTCPIP commands are called. Bind the generated scripts to
// fixtures in a separate PowerShell process, including on Windows CI hosts.
const mocks = `
$external = [pscustomobject]@{ Name = '外部 ''[$(throw 1)]'; Id = [guid]'12345678-1234-1234-1234-123456789abc'; SwitchType = 'External' }
function MockGet-VMSwitch {
    $external
    [pscustomobject]@{ Name = 'Private'; Id = [guid]::Empty; SwitchType = 'Private' }
}
function MockGet-VMNetworkAdapter([switch]$ManagementOS) {
    if (-not $ManagementOS) { throw 'expected management OS' }
    foreach ($id in @(10, 20, 40)) {
        $label = if ($id -eq 10) { 'Other' } else { 'NetNexus-VLAN-{0}-12345678' -f $id }
        [pscustomobject]@{ Name = $label; SwitchName = $external.Name; SwitchId = $external.Id; DeviceId = $id }
    }
}
function MockGet-VMNetworkAdapterVlan($VMNetworkAdapter) {
    $mode = if ($VMNetworkAdapter.DeviceId -eq 40) { 'Trunk' } else { 'Access' }
    [pscustomobject]@{ OperationMode = $mode; AccessVlanId = $VMNetworkAdapter.DeviceId }
}
function MockGet-NetAdapter {
    foreach ($id in @(10, 20, 30)) {
        [pscustomobject]@{ DeviceID = $id; InterfaceIndex = (100 + $id); Status = 'Up' }
    }
}
function MockGet-NetIPAddress {
    [pscustomobject]@{ InterfaceIndex = 110; IPAddress = '192.0.2.3'; PrefixLength = 24 }
    [pscustomobject]@{ InterfaceIndex = 120; IPAddress = '192.0.2.2'; PrefixLength = 24 }
    [pscustomobject]@{ InterfaceIndex = 120; IPAddress = 'febf::1'; PrefixLength = 64 }
}
function MockAdd-VMNetworkAdapter([switch]$ManagementOS, $SwitchName, $Name, [switch]$Passthru) {
    if (-not $ManagementOS -or -not $Passthru -or $SwitchName -cne $external.Name) { throw 'wrong switch' }
    [pscustomobject]@{ DeviceId = 30; Name = $Name }
}
function MockSet-VMNetworkAdapterVlan($VMNetworkAdapter, [switch]$Access, $VlanId) {
    if (-not $Access -or $VMNetworkAdapter.DeviceId -ne $VlanId) { throw 'wrong tag' }
    [Console]::Error.WriteLine('tag ' + $VlanId)
}
function MockNew-NetIPAddress($InterfaceIndex, $IPAddress, $PrefixLength) {
    [Console]::Error.WriteLine(('{0} {1}/{2}' -f $InterfaceIndex, $IPAddress, $PrefixLength))
    if ($IPAddress -eq '192.0.2.99') { throw 'IP conflict' }
}
function MockRemove-VMNetworkAdapter($VMNetworkAdapter, [switch]$Confirm) {
    [Console]::Error.WriteLine('remove ' + $VMNetworkAdapter.DeviceId)
}
`;

async function testPowerShell() {
    const powershell = process.platform === 'win32' ? 'powershell.exe' : 'pwsh';
    let events;
    let fixtures = '';
    const backend = createWindowsBackend(async (_file, args) => {
        const body = args
            .pop()
            .replace(/\b((?:Get|Set|Add|Remove)-VM\w+|Get-NetAdapter|(?:New|Get)-NetIPAddress)\b/g, 'Mock$1')
            .replace(/\$principal = .*\nif \(-not \$principal\.IsInRole.*\{/, 'if ($false) {');
        const result = spawnSync(powershell, [...args, fixtures + body], { encoding: 'utf8', timeout: 15000 });
        if (result.error) throw result.error;
        events = result.stderr.trim().split(/\r?\n/);
        if (result.status !== 0) throw new Error(result.stderr);
        return result.stdout;
    });
    const probe = spawnSync(powershell, [
        '-NoProfile',
        '-NonInteractive',
        '-Command',
        'exit $PSVersionTable.PSVersion.Major'
    ]);
    if (probe.error?.code === 'ENOENT') return;
    await assert.rejects(backend.list(), /Hyper-V/);
    if (probe.status === 2) return;
    fixtures = mocks;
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
}

testBridge()
    .then(testPowerShell)
    .then(() => console.log('Windows VLAN tests passed'))
    .catch(error => {
        console.error(error);
        process.exitCode = 1;
    });
