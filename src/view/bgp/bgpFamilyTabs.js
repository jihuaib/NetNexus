import { BGP_ADDR_FAMILY as AF } from '../../const/bgpConst';

function familyTab(family, routeKey, label, routeLabel = `${label}路由`) {
    return { family, routeKey, label, routeLabel };
}

// 路由页和邻居信息页共用地址族顺序，保留各自的标签名称。
export const BGP_FAMILY_TABS = [
    familyTab(AF.IPV4_UNC, 'route-ipv4', 'IPv4-UNC'),
    familyTab(AF.IPV4_LABEL_UNICAST, 'route-ipv4-label', 'IPv4 Label'),
    familyTab(AF.IPV6_UNC, 'route-ipv6', 'IPv6-UNC', 'IPv6路由'),
    familyTab(AF.IPV4_SR_POLICY, 'route-ipv4-sr-policy', 'IPv4 SR Policy', 'IPv4 SR Policy'),
    familyTab(AF.IPV6_SR_POLICY, 'route-ipv6-sr-policy', 'IPv6 SR Policy', 'IPv6 SR Policy'),
    familyTab(AF.VPNV4, 'route-vpnv4', 'VPNv4'),
    familyTab(AF.VPNV6, 'route-vpnv6', 'VPNv6'),
    familyTab(AF.L2VPN_EVPN, 'route-evpn', 'EVPN'),
    familyTab(AF.LINK_STATE, 'route-link-state', 'Link-State'),
    familyTab(AF.LINK_STATE_VPN, 'route-link-state-vpn', 'Link-State VPN'),
    familyTab(AF.IPV4_MVPN, 'route-ipv4-mvpn', 'IPv4-MVPN'),
    familyTab(AF.IPV6_MVPN, 'route-ipv6-mvpn', 'IPv6-MVPN'),
    familyTab(AF.IPV4_QP, 'route-ipv4-qp', 'IPv4-QP', 'IPv4 QP路由'),
    familyTab(AF.IPV6_QP, 'route-ipv6-qp', 'IPv6-QP', 'IPv6 QP路由'),
    familyTab(AF.IPV4_MULTICAST, 'route-ipv4-multicast', 'IPv4 Multicast'),
    familyTab(AF.IPV6_MULTICAST, 'route-ipv6-multicast', 'IPv6 Multicast'),
    familyTab(AF.IPV4_MDT, 'route-ipv4-mdt', 'IPv4 MDT'),
    familyTab(AF.IPV4_UNREACHABILITY, 'route-ipv4-unreachability', 'IPv4 Unreachability'),
    familyTab(AF.IPV6_UNREACHABILITY, 'route-ipv6-unreachability', 'IPv6 Unreachability')
];
