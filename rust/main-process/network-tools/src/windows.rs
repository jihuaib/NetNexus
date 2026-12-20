use super::{
    command::run,
    network::{Interface, Route},
    vlan::{Inventory, Request, Vlan},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use ipnet::IpNet;
use serde::Deserialize;
use serde_json::{json, Value};

pub const OS: &str = "win32";

// User data is always deserialized, never evaluated as PowerShell source.
async fn powershell(script: &str, config: Value) -> Result<String, String> {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let exe = format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe");
    let data = STANDARD.encode(config.to_string());
    let command = format!(
        r#"
[Console]::OutputEncoding = New-Object Text.UTF8Encoding($false)
$ErrorActionPreference = 'Stop'
$WarningPreference = 'SilentlyContinue'
$ProgressPreference = 'SilentlyContinue'
try {{
    $config = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{data}')) | ConvertFrom-Json
    {script}
}} catch {{
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}}
"#
    );
    let utf16 = command
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let encoded = STANDARD.encode(utf16);
    run(
        &exe,
        &[
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded,
        ],
    )
    .await
}

async fn query<T: serde::de::DeserializeOwned>(script: &str) -> Result<T, String> {
    let output = powershell(script, json!({})).await?;
    serde_json::from_str(&output).map_err(|e| format!("无法解析 Windows 系统信息：{e}"))
}

pub async fn ports() -> Result<Vec<Value>, String> {
    query(r#"
$names = @{}
Get-Process | ForEach-Object { $names[[int]$_.Id] = $_.ProcessName + '.exe' }
$rows = @(foreach ($entry in @(Get-NetTCPConnection) + @(Get-NetUDPEndpoint)) {
    $tcp = $null -ne $entry.State
    if ($tcp -and $entry.State -ne 'Listen' -and $entry.State -ne 'Established') { continue }
    $owner = [int]$entry.OwningProcess
    @{
        protocol = if ($tcp) { 'TCP' } else { 'UDP' }
        address = $entry.LocalAddress
        port = $entry.LocalPort
        remoteAddress = if ($tcp) { $entry.RemoteAddress } else { '*' }
        remotePort = if ($tcp) { [string]$entry.RemotePort } else { '*' }
        state = if (-not $tcp) { 'UDP' } elseif ($entry.State -eq 'Listen') { 'LISTENING' } else { 'ESTABLISHED' }
        pid = [string]$owner
        process = if ($names[$owner]) { $names[$owner] } else { '-' }
    }
})
ConvertTo-Json -InputObject $rows -Compress
"#).await
}

pub async fn kill(pid: i32) -> Result<(), String> {
    powershell(
        r#"
$hostProcess = Get-CimInstance Win32_Process -Filter ('ProcessId=' + $config.hostPid)
if (-not $hostProcess -or $hostProcess.ParentProcessId -eq $config.pid -or $config.pid -le 4) {
    throw '不能关闭应用父进程或系统进程'
}
$target = Get-Process -Id $config.pid
$tcp = Get-NetTCPConnection | Where-Object { $_.OwningProcess -eq $config.pid -and
    ($_.State -eq 'Listen' -or $_.State -eq 'Established') }
$udp = Get-NetUDPEndpoint | Where-Object { $_.OwningProcess -eq $config.pid }
if (-not ($tcp -or $udp) -or $target.HasExited) { throw '该进程已不在端口列表，请刷新后重试' }
Stop-Process -InputObject $target -Force
"#,
        json!({"hostPid": std::process::id(), "pid": pid}),
    )
    .await?;
    Ok(())
}

pub async fn interfaces() -> Result<Vec<Interface>, String> {
    #[derive(Deserialize)]
    struct Adapter {
        name: String,
        mac: String,
        up: bool,
        addresses: Vec<String>,
    }

    let adapters: Vec<Adapter> = query(
        r#"
$links = @{}
Get-NetAdapter -IncludeHidden | ForEach-Object { $links[[int]$_.InterfaceIndex] = $_ }
$rows = @(Get-NetIPAddress | Group-Object InterfaceIndex | ForEach-Object {
    $link = $links[[int]$_.Name]
    @{
        name = $_.Group[0].InterfaceAlias
        mac = [string]$link.MacAddress
        up = $null -eq $link -or $link.Status -eq 'Up'
        addresses = @($_.Group | ForEach-Object { '{0}/{1}' -f $_.IPAddress, $_.PrefixLength })
    }
})
ConvertTo-Json -InputObject $rows -Depth 4 -Compress
"#,
    )
    .await?;
    Ok(adapters
        .into_iter()
        .map(|item| {
            let mut link = Interface {
                name: item.name,
                mac: item.mac,
                is_up: item.up,
                ..Interface::default()
            };
            for raw in item.addresses {
                if let Ok(net) = raw.parse::<IpNet>() {
                    link.is_internal |= net.addr().is_loopback();
                    link.push(net);
                }
            }
            link
        })
        .collect())
}

pub async fn address(name: &str, net: IpNet, add: bool) -> Result<(), String> {
    powershell(r#"
$links = @(Get-NetIPInterface | Where-Object { $_.InterfaceAlias -ceq $config.name } |
    Select-Object -ExpandProperty InterfaceIndex -Unique)
if ($links.Count -ne 1) { throw '未找到唯一匹配的网络接口，请刷新后重试' }
if ($config.add) {
    $null = New-NetIPAddress -InterfaceIndex $links[0] -IPAddress $config.ip -PrefixLength $config.length
} else {
    Remove-NetIPAddress -InterfaceIndex $links[0] -IPAddress $config.ip -Confirm:$false
}
"#, json!({"name": name, "ip": net.addr(), "length": net.prefix_len(), "add": add})).await?;
    Ok(())
}

pub async fn routes() -> Result<Vec<Value>, String> {
    query(
        r#"
$rows = @(Get-NetRoute | ForEach-Object {
    @{
        family = if ($_.DestinationPrefix.Contains(':')) { 'IPv6' } else { 'IPv4' }
        destinationPrefix = $_.DestinationPrefix
        rawDestination = $_.DestinationPrefix
        gateway = $_.NextHop
        interfaceName = $_.InterfaceAlias
        interfaceIndex = $_.InterfaceIndex
        metric = $_.RouteMetric
        protocol = [string]$_.Protocol
        state = [string]$_.State
        flags = ''
    }
})
ConvertTo-Json -InputObject $rows -Compress
"#,
    )
    .await
}

pub async fn route(change: &Route<'_>) -> Result<(), String> {
    powershell(
        r#"
$params = @{ DestinationPrefix = $config.destination }
if ($config.gateway) { $params.NextHop = $config.gateway }
if ($config.interface) {
    $links = @(Get-NetIPInterface | Where-Object { $_.InterfaceAlias -ceq $config.interface } |
        Select-Object -ExpandProperty InterfaceIndex -Unique)
    if ($links.Count -ne 1) { throw '未找到唯一匹配的网络接口，请刷新后重试' }
    $params.InterfaceIndex = $links[0]
} elseif ($config.add) {
    $best = Find-NetRoute -RemoteIPAddress $config.gateway | Select-Object -First 1
    if (-not $best) { throw '请指定路由接口' }
    $params.InterfaceIndex = $best.InterfaceIndex
}
if ($config.metric) { $params.RouteMetric = [int]$config.metric }
if ($config.add) {
    $null = New-NetRoute @params
} else {
    $routes = @(Get-NetRoute @params)
    if ($routes.Count -ne 1) { throw '未找到唯一匹配的路由，请刷新后重试' }
    $routes[0] | Remove-NetRoute -Confirm:$false
}
"#,
        json!(change),
    )
    .await?;
    Ok(())
}

const VLAN: &str = include_str!("windows_vlan.ps1");
const MODIFY_VLAN: &str = concat!(
    include_str!("windows_vlan.ps1"),
    include_str!("windows_vlan_write.ps1"),
);

pub async fn vlans() -> Result<Inventory, String> {
    query(VLAN).await
}

pub async fn create_vlan(request: &Request<'_>, _: &Inventory) -> Result<String, String> {
    let mut config = json!(request);
    config["action"] = "create".into();
    Ok(powershell(MODIFY_VLAN, config).await?.trim().to_owned())
}

pub async fn delete_vlan(vlan: &Vlan) -> Result<(), String> {
    powershell(
        MODIFY_VLAN,
        json!({
            "action": "delete", "name": vlan.name, "parent": vlan.parent, "vlanId": vlan.vlan_id
        }),
    )
    .await?;
    Ok(())
}
