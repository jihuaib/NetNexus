const path = require('path');

const powershell = path.win32.join(
    process.env.SystemRoot || 'C:\\Windows',
    'System32',
    'WindowsPowerShell',
    'v1.0',
    'powershell.exe'
);

// Use the switch ID so the same VLAN can exist on several switches. Only expose
// management adapters whose current switch, access tag and generated name agree.
const inventory = `
function Get-NetNexusName($switchId, $tag) {
    'NetNexus-VLAN-{0}-{1}' -f $tag, ([guid]$switchId).ToString('N').Substring(0, 8)
}
if ($PSVersionTable.PSVersion.Major -lt 3) {
    throw 'VLAN 子接口需要支持 Hyper-V 的 Windows 系统和 PowerShell 3.0 或更高版本'
}
if (-not (Get-Command Get-VMSwitch -ErrorAction SilentlyContinue)) {
    throw '请先启用 Hyper-V 及其 PowerShell 管理模块，并准备外部虚拟交换机'
}
try {
    $switches = @(Get-VMSwitch)
    $adapters = @(Get-VMNetworkAdapter -ManagementOS)
} catch {
    throw ('无法读取 Hyper-V，请检查服务状态和管理员权限。' + $_.Exception.Message)
}
`;

const list = `
$external = @($switches | Where-Object { $_.SwitchType -eq 'External' })
$links = @(Get-NetAdapter)
$addresses = @(Get-NetIPAddress | Where-Object { -not ([ipaddress]$_.IPAddress).IsIPv6LinkLocal })
$rows = @(foreach ($adapter in $adapters) {
    if ($adapter.Name -cnotlike 'NetNexus-VLAN-*' -or $external.Id -notcontains $adapter.SwitchId) { continue }
    $vlan = Get-VMNetworkAdapterVlan -VMNetworkAdapter $adapter
    $tag = [int]$vlan.AccessVlanId
    if ($vlan.OperationMode -ne 'Access' -or $tag -lt 1 -or $tag -gt 4094) { continue }
    if ($adapter.Name -cne (Get-NetNexusName $adapter.SwitchId $tag)) { continue }

    $link = $links | Where-Object { $adapter.DeviceId -and $_.DeviceID -eq $adapter.DeviceId }
    @{
        name = $adapter.Name
        parent = $adapter.SwitchName
        vlanId = $tag
        isUp = ($link.Status -eq 'Up')
        addresses = @($addresses | Where-Object { $_.InterfaceIndex -eq $link.InterfaceIndex } |
            ForEach-Object { '{0}/{1}' -f $_.IPAddress, $_.PrefixLength })
    }
})
@{ parents = @($external | ForEach-Object { $_.Name }); interfaces = $rows } | ConvertTo-Json -Depth 5 -Compress
`;

const selectTarget = `
$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw '请以管理员身份运行 NetNexus 以管理 VLAN 子接口'
}
$targets = @($switches | Where-Object { $_.Name -eq $config.parent })
if ($targets.Count -ne 1 -or $targets[0].SwitchType -ne 'External') {
    throw '未找到唯一匹配的 Hyper-V 外部虚拟交换机，请刷新后重试'
}
$target = $targets[0]
$name = Get-NetNexusName $target.Id $config.vlanId
$access = @(foreach ($adapter in $adapters) {
    if ($adapter.SwitchId -ne $target.Id) { continue }
    $vlan = Get-VMNetworkAdapterVlan -VMNetworkAdapter $adapter
    if ($vlan.OperationMode -eq 'Access' -and $vlan.AccessVlanId -eq $config.vlanId) { $adapter }
})
`;

// Select the new host interface by device ID, never by a configurable alias.
const create = `${selectTarget}
if ($access.Count -or $adapters.Name -contains $name) {
    throw '该外部虚拟交换机已有相同 VLAN 的主机网卡，或网卡名称已被占用'
}
$created = Add-VMNetworkAdapter -ManagementOS -SwitchName $target.Name -Name $name -Passthru
try {
    Set-VMNetworkAdapterVlan -VMNetworkAdapter $created -Access -VlanId $config.vlanId
    if ($config.ipv4 -or $config.ipv6) {
        for ($i = 0; $i -lt 20; $i++) {
            $links = @(Get-NetAdapter | Where-Object { $created.DeviceId -and $_.DeviceID -eq $created.DeviceId })
            if ($links.Count) { break }
            Start-Sleep -Milliseconds 250
        }
        if ($links.Count -ne 1) { throw '无法定位新建 VLAN 子接口的主机网卡' }
        foreach ($cidr in @($config.ipv4, $config.ipv6)) {
            if (-not $cidr) { continue }
            $ip, $prefix = $cidr -split '/'
            $null = New-NetIPAddress -InterfaceIndex $links[0].InterfaceIndex -IPAddress $ip -PrefixLength $prefix
        }
    }
} catch {
    $reason = $_.Exception.Message
    try {
        Remove-VMNetworkAdapter -VMNetworkAdapter $created -Confirm:$false
    } catch {
        throw ('配置失败，回滚也失败，请检查网卡 {0}。{1}。{2}' -f $name, $reason, $_.Exception.Message)
    }
    throw ('配置失败，已移除新建的主机网卡。' + $reason)
}
$name
`;

const remove = `${selectTarget}
$matching = @($access | Where-Object { $_.Name -ceq $name })
if ($config.name -cne $name -or $matching.Count -ne 1) {
    throw 'VLAN 子接口名称、交换机或标签发生变化，请刷新后重试'
}
Remove-VMNetworkAdapter -VMNetworkAdapter $matching[0] -Confirm:$false
`;

function createWindowsBackend(run) {
    async function invoke(operation, config) {
        // Only base64 data crosses the PowerShell parser, including non-ASCII switch names.
        const data = Buffer.from(JSON.stringify(config || {})).toString('base64');
        const script = `
[Console]::OutputEncoding = New-Object Text.UTF8Encoding($false)
$ErrorActionPreference = 'Stop'
$WarningPreference = 'SilentlyContinue'
$ProgressPreference = 'SilentlyContinue'
try {
    ${inventory}
    $config = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('${data}')) | ConvertFrom-Json
    ${operation}
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
`;
        try {
            const output = await run(powershell, ['-NoLogo', '-NoProfile', '-NonInteractive', '-Command', script]);
            return output.trim();
        } catch (error) {
            if (error.code === 'ENOENT') throw new Error('找不到 Windows PowerShell，无法管理 Hyper-V VLAN 子接口');
            throw error;
        }
    }

    return {
        async list() {
            const output = await invoke(list);
            try {
                return JSON.parse(output);
            } catch {
                throw new Error('无法解析 Hyper-V 返回的 VLAN 子接口信息');
            }
        },
        create: config => invoke(create, config),
        async remove(config) {
            await invoke(remove, config);
        }
    };
}

module.exports = { createWindowsBackend };
