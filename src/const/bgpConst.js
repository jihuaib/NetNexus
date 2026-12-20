import addressFamilies from '../../shared/bgpAddressFamilies.json';
import unreachability from '../../shared/bgpUnreachability.json';

// 协议规定的BGP open capability code, 需要和后台定义保持一致, 后台会
// 直接使用这个值处理
export const BGP_OPEN_CAP_CODE = {
    MULTIPROTOCOL_EXTENSIONS: 0x01,
    ROUTE_REFRESH: 0x02,
    EXTENDED_NEXT_HOP_ENCODING: 0x05,
    FOUR_OCTET_AS: 0x41,
    ADD_PATH: 0x45,
    BGP_ROLE: 0x09
};

// BGP Role Values, 需要和后台定义保持一致, 后台会
// 直接使用这个值处理
export const BGP_ROLE_TYPE = {
    ROLE_PROVIDER: 0,
    ROLE_RS: 1,
    ROLE_RS_CLIENT: 2,
    ROLE_CUSTOMER: 3,
    ROLE_PEER: 4,
    ROLE_INVALID: 255
};

// Address Family Values, 需要和后台定义保持一致, 后台会
// 直接使用这个值处理
export const BGP_ADDR_FAMILY = {
    IPV4_UNC: 1,
    IPV6_UNC: 2,
    L2VPN_EVPN: 3,
    VPNV4: 4,
    VPNV6: 5,
    IPV4_MVPN: 6,
    IPV6_MVPN: 7,
    IPV4_QP: 8,
    IPV6_QP: 9,
    IPV4_FLOWSPEC: 10,
    IPV6_FLOWSPEC: 11,
    IPV4_LABEL_UNICAST: 12,
    IPV6_LABEL_UNICAST: 13,
    LINK_STATE: 14,
    LINK_STATE_VPN: 15,
    IPV4_MULTICAST: 16,
    IPV6_MULTICAST: 17,
    IPV6_SR_POLICY: 18,
    IPV4_SR_POLICY: 19,
    IPV4_MDT: 20,
    IPV4_UNREACHABILITY: 21,
    IPV6_UNREACHABILITY: 22
};

export const BGP_QP_ROUTE_GROWTH_MODE = {
    IP: 'ip',
    DQPN: 'dqpn',
    IP_DQPN: 'ip_dqpn'
};

export const BGP_QP_BSID_MODE = {
    FIXED: 'fixed',
    CONTINUOUS: 'continuous'
};

export const BGP_LABEL_MODE = {
    FIXED: 'fixed',
    INCREMENT: 'increment'
};

export const BGP_MPLS_LABEL_MAX = 0xfffff;
export const BGP_DEFAULT_PORT = 179;

export const BGP_SRV6_SID_MODE = {
    FIXED: 'fixed',
    INCREMENT: 'increment'
};

export const BGP_SRV6_ENDPOINT_BEHAVIOR = {
    END_DX6: 0x0010,
    END_DX4: 0x0011,
    END_DT6: 0x0012,
    END_DT4: 0x0013,
    END_DT46: 0x0014,
    END_DX2: 0x0015,
    END_DX2V: 0x0016,
    END_DT2U: 0x0017,
    END_DT2M: 0x0018
};

export { IP_TYPE } from './ipConst';

// Peer Type Values, 需要和后台定义保持一致, 后台会
// 直接使用这个值处理
export const BGP_PEER_TYPE = {
    PEER_TYPE_INVALID: 0,
    PEER_TYPE_IBGP: 1,
    PEER_TYPE_EBGP: 2,
    PEER_TYPE_CONFED_IBGP: 3,
    PEER_TYPE_CONFED_EBGP: 4
};

export const ADDRESS_FAMILY_NAME = {
    [BGP_ADDR_FAMILY.IPV4_UNC]: 'IPv4 UNC',
    [BGP_ADDR_FAMILY.IPV6_UNC]: 'IPv6 UNC',
    [BGP_ADDR_FAMILY.L2VPN_EVPN]: 'L2VPN EVPN',
    [BGP_ADDR_FAMILY.VPNV4]: 'VPNV4',
    [BGP_ADDR_FAMILY.VPNV6]: 'VPNV6',
    [BGP_ADDR_FAMILY.IPV4_MDT]: 'IPv4 MDT',
    [BGP_ADDR_FAMILY.IPV4_MVPN]: 'IPv4 MVPN',
    [BGP_ADDR_FAMILY.IPV6_MVPN]: 'IPv6 MVPN',
    [BGP_ADDR_FAMILY.IPV4_QP]: 'IPv4 QP',
    [BGP_ADDR_FAMILY.IPV6_QP]: 'IPv6 QP',
    [BGP_ADDR_FAMILY.IPV4_FLOWSPEC]: 'IPv4 FlowSpec',
    [BGP_ADDR_FAMILY.IPV6_FLOWSPEC]: 'IPv6 FlowSpec',
    [BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST]: 'IPv4 Label',
    [BGP_ADDR_FAMILY.IPV6_LABEL_UNICAST]: 'IPv6 Label',
    [BGP_ADDR_FAMILY.LINK_STATE]: 'Link-State',
    [BGP_ADDR_FAMILY.LINK_STATE_VPN]: 'Link-State VPN',
    [BGP_ADDR_FAMILY.IPV4_MULTICAST]: 'IPv4 Multicast',
    [BGP_ADDR_FAMILY.IPV6_MULTICAST]: 'IPv6 Multicast',
    [BGP_ADDR_FAMILY.IPV4_UNREACHABILITY]: 'IPv4 Unreachability',
    [BGP_ADDR_FAMILY.IPV6_UNREACHABILITY]: 'IPv6 Unreachability',
    [BGP_ADDR_FAMILY.IPV4_SR_POLICY]: 'IPv4 SR Policy',
    [BGP_ADDR_FAMILY.IPV6_SR_POLICY]: 'IPv6 SR Policy'
};

export const MULTICAST_FAMILY_OPTIONS = [
    BGP_ADDR_FAMILY.IPV4_MULTICAST,
    BGP_ADDR_FAMILY.IPV6_MULTICAST,
    BGP_ADDR_FAMILY.IPV4_MDT
].map(value => ({ label: ADDRESS_FAMILY_NAME[value], value }));

export const UNREACHABILITY_FAMILY_OPTIONS = [
    BGP_ADDR_FAMILY.IPV4_UNREACHABILITY,
    BGP_ADDR_FAMILY.IPV6_UNREACHABILITY
].map(value => ({ label: ADDRESS_FAMILY_NAME[value], value }));

export const isUnreachabilityFamily = addressFamily =>
    UNREACHABILITY_FAMILY_OPTIONS.some(({ value }) => value === Number(addressFamily));

export function formatUnreachabilityReason(reason) {
    const code = String(reason ?? '').trim();
    if (!code) return '未携带原因码';
    const name = unreachability.reasons[code];
    return name ? `${code} · ${name}` : String(code);
}

export const isSrPolicyFamily = addressFamily =>
    [BGP_ADDR_FAMILY.IPV4_SR_POLICY, BGP_ADDR_FAMILY.IPV6_SR_POLICY].includes(Number(addressFamily));

const { BGP_AFI_TYPE, BGP_SAFI_TYPE } = addressFamilies;

export const getAddrFamilyType = (afi, safi) => {
    if (afi === BGP_AFI_TYPE.AFI_IPV4 && safi === BGP_SAFI_TYPE.SAFI_UNICAST) return BGP_ADDR_FAMILY.IPV4_UNC;
    if (afi === BGP_AFI_TYPE.AFI_IPV4 && safi === BGP_SAFI_TYPE.SAFI_MULTICAST) return BGP_ADDR_FAMILY.IPV4_MULTICAST;
    if (afi === BGP_AFI_TYPE.AFI_IPV4 && safi === BGP_SAFI_TYPE.SAFI_UNREACHABILITY)
        return BGP_ADDR_FAMILY.IPV4_UNREACHABILITY;
    if (afi === BGP_AFI_TYPE.AFI_IPV4 && safi === BGP_SAFI_TYPE.SAFI_VPN) return BGP_ADDR_FAMILY.VPNV4;
    if (afi === BGP_AFI_TYPE.AFI_IPV4 && safi === BGP_SAFI_TYPE.SAFI_LABEL_UNICAST)
        return BGP_ADDR_FAMILY.IPV4_LABEL_UNICAST;
    if (afi === BGP_AFI_TYPE.AFI_IPV4 && safi === BGP_SAFI_TYPE.SAFI_MDT) return BGP_ADDR_FAMILY.IPV4_MDT;
    if (afi === BGP_AFI_TYPE.AFI_IPV4 && safi === BGP_SAFI_TYPE.SAFI_MVPN) return BGP_ADDR_FAMILY.IPV4_MVPN;
    if (afi === BGP_AFI_TYPE.AFI_IPV4 && safi === BGP_SAFI_TYPE.SAFI_FLOW_SPEC) return BGP_ADDR_FAMILY.IPV4_FLOWSPEC;
    if (afi === BGP_AFI_TYPE.AFI_IPV4 && safi === BGP_SAFI_TYPE.SAFI_QP) return BGP_ADDR_FAMILY.IPV4_QP;
    if (afi === BGP_AFI_TYPE.AFI_IPV6 && safi === BGP_SAFI_TYPE.SAFI_UNICAST) return BGP_ADDR_FAMILY.IPV6_UNC;
    if (afi === BGP_AFI_TYPE.AFI_IPV6 && safi === BGP_SAFI_TYPE.SAFI_MULTICAST) return BGP_ADDR_FAMILY.IPV6_MULTICAST;
    if (afi === BGP_AFI_TYPE.AFI_IPV6 && safi === BGP_SAFI_TYPE.SAFI_UNREACHABILITY)
        return BGP_ADDR_FAMILY.IPV6_UNREACHABILITY;
    if (afi === BGP_AFI_TYPE.AFI_IPV6 && safi === BGP_SAFI_TYPE.SAFI_VPN) return BGP_ADDR_FAMILY.VPNV6;
    if (afi === BGP_AFI_TYPE.AFI_IPV6 && safi === BGP_SAFI_TYPE.SAFI_LABEL_UNICAST)
        return BGP_ADDR_FAMILY.IPV6_LABEL_UNICAST;
    if (afi === BGP_AFI_TYPE.AFI_IPV6 && safi === BGP_SAFI_TYPE.SAFI_MVPN) return BGP_ADDR_FAMILY.IPV6_MVPN;
    if (afi === BGP_AFI_TYPE.AFI_IPV6 && safi === BGP_SAFI_TYPE.SAFI_FLOW_SPEC) return BGP_ADDR_FAMILY.IPV6_FLOWSPEC;
    if (afi === BGP_AFI_TYPE.AFI_IPV4 && safi === BGP_SAFI_TYPE.SAFI_SR_POLICY) return BGP_ADDR_FAMILY.IPV4_SR_POLICY;
    if (afi === BGP_AFI_TYPE.AFI_IPV6 && safi === BGP_SAFI_TYPE.SAFI_SR_POLICY) return BGP_ADDR_FAMILY.IPV6_SR_POLICY;
    if (afi === BGP_AFI_TYPE.AFI_IPV6 && safi === BGP_SAFI_TYPE.SAFI_QP) return BGP_ADDR_FAMILY.IPV6_QP;
    if (afi === BGP_AFI_TYPE.AFI_L2VPN && safi === BGP_SAFI_TYPE.SAFI_EVPN) return BGP_ADDR_FAMILY.L2VPN_EVPN;
    if (afi === BGP_AFI_TYPE.AFI_BGP_LS && safi === BGP_SAFI_TYPE.SAFI_BGP_LS) return BGP_ADDR_FAMILY.LINK_STATE;
    if (afi === BGP_AFI_TYPE.AFI_BGP_LS && safi === BGP_SAFI_TYPE.SAFI_BGP_LS_VPN)
        return BGP_ADDR_FAMILY.LINK_STATE_VPN;
    return null;
};

export const formatAddressFamilyName = ({ addrFamilyName, addrFamilyType, afi, safi }) => {
    if (addrFamilyName) return addrFamilyName;
    if ([null, undefined, ''].includes(afi) || [null, undefined, ''].includes(safi)) {
        return ADDRESS_FAMILY_NAME[addrFamilyType] || '未知地址族';
    }
    return ADDRESS_FAMILY_NAME[getAddrFamilyType(Number(afi), Number(safi))] || `AFI ${afi} / SAFI ${safi}`;
};

// Default Values
export const DEFAULT_VALUES = {
    LOCAL_AS: '65535',
    ROUTER_ID: '192.168.56.1',
    BGP_PORT: String(BGP_DEFAULT_PORT),
    PEER_IP: '192.168.56.11',
    PEER_AS: '100',
    HOLD_TIME: '180',
    DEFAULT_OPEN_CAP: [
        BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
        BGP_OPEN_CAP_CODE.ROUTE_REFRESH,
        BGP_OPEN_CAP_CODE.FOUR_OCTET_AS
    ],
    DEFAULT_ADDRESS_FAMILY: [BGP_ADDR_FAMILY.IPV4_UNC],
    DEFAULT_ROLE: BGP_ROLE_TYPE.ROLE_PROVIDER,
    IPV4_PREFIX: '1.1.1.1',
    IPV4_MASK: '32',
    IPV4_COUNT: '10',
    IPV4_ADD_PATH_ENABLED: false,
    IPV4_ADD_PATH_COUNT: '2',
    IPV4_LABEL_MODE: BGP_LABEL_MODE.FIXED,
    IPV4_LABEL_START: '16',
    IPV4_LABEL_STEP: '1',
    IPV4_SRV6_ENABLED: false,
    IPV4_SRV6_SID_MODE: BGP_SRV6_SID_MODE.FIXED,
    IPV4_SRV6_SID: '2001:db8:1::1',
    IPV4_SRV6_SID_STEP: '1',
    IPV4_SRV6_ENDPOINT_BEHAVIOR: BGP_SRV6_ENDPOINT_BEHAVIOR.END_DT4,
    IPV6_PREFIX: '2001:db8::',
    IPV6_MASK: '64',
    IPV6_COUNT: '10',
    IPV6_ADD_PATH_ENABLED: false,
    IPV6_ADD_PATH_COUNT: '2',
    IPV6_SRV6_ENABLED: false,
    IPV6_SRV6_SID_MODE: BGP_SRV6_SID_MODE.FIXED,
    IPV6_SRV6_SID: '2001:db8:1::1',
    IPV6_SRV6_SID_STEP: '1',
    IPV6_SRV6_ENDPOINT_BEHAVIOR: BGP_SRV6_ENDPOINT_BEHAVIOR.END_DT6,
    PEER_IPV6: '192::11',
    PEER_IPV6_AS: '100',
    HOLD_TIME_IPV6: '180',
    DEFAULT_OPEN_CAP_IPV6: [
        BGP_OPEN_CAP_CODE.MULTIPROTOCOL_EXTENSIONS,
        BGP_OPEN_CAP_CODE.ROUTE_REFRESH,
        BGP_OPEN_CAP_CODE.FOUR_OCTET_AS
    ],
    DEFAULT_ADDRESS_FAMILY_IPV6: [BGP_ADDR_FAMILY.IPV6_UNC]
};

export const BGP_MVPN_ROUTE_TYPE = {
    INTRA_AS_I_PMSI_AD: 1,
    INTER_AS_I_PMSI_AD: 2,
    S_PMSI_AD: 3,
    LEAF_AD: 4,
    SOURCE_ACTIVE_AD: 5,
    SHARED_TREE_JOIN: 6,
    SOURCE_TREE_JOIN: 7
};

export const BGP_EVENT_PAGE_ID = {
    PAGE_ID_BGP_PEER_INFO: 1,
    PAGE_ID_BGP_CONFIG: 'bgp-config-runtime',
    PAGE_ID_ROUTE_IPV4: 'bgp-route-ipv4-runtime',
    PAGE_ID_ROUTE_IPV4_LABEL: 'bgp-route-ipv4-label-runtime',
    PAGE_ID_ROUTE_IPV6: 'bgp-route-ipv6-runtime',
    PAGE_ID_ROUTE_IPV4_SR_POLICY: 'bgp-route-ipv4-sr-policy-runtime',
    PAGE_ID_ROUTE_IPV6_SR_POLICY: 'bgp-route-ipv6-sr-policy-runtime',
    PAGE_ID_ROUTE_VPNV4: 'bgp-route-vpnv4-runtime',
    PAGE_ID_ROUTE_VPNV6: 'bgp-route-vpnv6-runtime',
    PAGE_ID_ROUTE_EVPN: 'bgp-route-evpn-runtime',
    PAGE_ID_ROUTE_LINK_STATE: 'bgp-route-link-state-runtime',
    PAGE_ID_ROUTE_LINK_STATE_VPN: 'bgp-route-link-state-vpn-runtime',
    PAGE_ID_ROUTE_IPV4_MULTICAST: 'bgp-route-ipv4-multicast-runtime',
    PAGE_ID_ROUTE_IPV4_UNREACHABILITY: 'bgp-route-ipv4-unreachability-runtime',
    PAGE_ID_ROUTE_IPV6_MULTICAST: 'bgp-route-ipv6-multicast-runtime',
    PAGE_ID_ROUTE_IPV6_UNREACHABILITY: 'bgp-route-ipv6-unreachability-runtime',
    PAGE_ID_ROUTE_IPV4_MDT: 'bgp-route-ipv4-mdt-runtime',
    PAGE_ID_ROUTE_IPV4_MVPN: 'bgp-route-ipv4-mvpn-runtime',
    PAGE_ID_ROUTE_IPV6_MVPN: 'bgp-route-ipv6-mvpn-runtime',
    PAGE_ID_ROUTE_IPV4_QP: 'bgp-route-ipv4-qp-runtime',
    PAGE_ID_ROUTE_IPV6_QP: 'bgp-route-ipv6-qp-runtime'
};

export const BGP_RUNTIME_CHANGED_EVENT = 'bgp:runtimeChanged';
