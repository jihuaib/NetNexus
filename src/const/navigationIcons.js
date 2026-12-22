import {
    ApiOutlined,
    AppstoreOutlined,
    ClockCircleOutlined,
    CloudDownloadOutlined,
    CloudServerOutlined,
    ClusterOutlined,
    CodeOutlined,
    DatabaseOutlined,
    FileSearchOutlined,
    FileTextOutlined,
    FolderOutlined,
    KeyOutlined,
    ReloadOutlined,
    RouteOutlined,
    SafetyOutlined,
    SearchOutlined,
    SettingOutlined,
    SwapOutlined,
    ToolOutlined,
    WifiOutlined
} from 'netnexus-ui/icons';

export const moduleNavigationIcons = Object.freeze({
    tools: AppstoreOutlined,
    bgp: RouteOutlined,
    bmp: ClusterOutlined,
    rpki: SafetyOutlined,
    ftp: FolderOutlined,
    snmp: CodeOutlined,
    yang: FileSearchOutlined,
    dhcp: WifiOutlined,
    lldp: SearchOutlined,
    ntp: ClockCircleOutlined,
    radius: KeyOutlined,
    hwtacacs: ApiOutlined,
    tftp: SwapOutlined,
    syslog: FileTextOutlined,
    grpc: CloudServerOutlined
});

export const settingsNavigationIcons = Object.freeze({
    general: SettingOutlined,
    tools: moduleNavigationIcons.tools,
    ftp: moduleNavigationIcons.ftp,
    externalApi: ApiOutlined,
    dataManagement: DatabaseOutlined,
    runtime: ToolOutlined,
    tcpAo: ReloadOutlined,
    tcpMd5: KeyOutlined,
    update: CloudDownloadOutlined
});
