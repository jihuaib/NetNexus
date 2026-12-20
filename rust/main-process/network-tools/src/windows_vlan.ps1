# Limit changes to tagged NetNexus management adapters on existing external switches.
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

if (-not $config.action) {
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
    return
}
