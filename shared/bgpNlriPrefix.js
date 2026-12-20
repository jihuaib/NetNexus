const addressFamilies = require('./bgpAddressFamilies.json');
const routeTypes = require('./bgpRouteTypes.json');
const { BGP_AFI_TYPE: AFI, BGP_SAFI_TYPE: SAFI } = addressFamilies;
const { EVPN, MVPN } = routeTypes;
const IPV4_BITS = 32;
const IPV6_BITS = 128;
const OCTET_BITS = 8;
const WORD_BITS = 16;
const DQPN_BITS = 24;
const MAX_OCTET = 0xff;
const MAX_UINT16 = 0xffff;
const HEX_PER_OCTET = 2;
const MVPN_HEADER_DIGITS = 2 * HEX_PER_OCTET;
const NON_IP_PREFIX_SAFI = new Set([
    SAFI.SAFI_VPLS,
    SAFI.SAFI_EVPN,
    SAFI.SAFI_BGP_LS,
    SAFI.SAFI_BGP_LS_VPN,
    SAFI.SAFI_RTC,
    SAFI.SAFI_FLOW_SPEC,
    SAFI.SAFI_VPN_FLOW_SPEC
]);

// Prefix text for the EVPN route types that the simulator can originate.
// BMP decoders pass wire fields and the simulator passes saved route fields.
function formatEvpnPrefix(route, includeRd = true) {
    const rd = includeRd ? `:${route.rd || '?'}` : '';
    const tag = route.ethernetTagId ?? '?';
    const origin = route.originatingRouterIp || '?';
    const esi = route.esi || '?';
    switch (Number(route.routeType)) {
        case EVPN.AUTO_DISCOVERY:
            return `evpn:ad${rd}:esi=${esi}:tag=${tag}`;
        case EVPN.MAC_IP:
            return `evpn:mac-ip${rd}:tag=${tag}:mac=${route.macAddress || '?'}${route.ipAddress ? `:ip=${route.ipAddress}` : ''}`;
        case EVPN.INCLUSIVE_MULTICAST:
            return `evpn:imet${rd}:tag=${tag}:origin=${origin}`;
        case EVPN.ETHERNET_SEGMENT:
            return `evpn:es${rd}:esi=${esi}:origin=${origin}`;
        case EVPN.IP_PREFIX:
            return `evpn:ip-prefix${rd}:tag=${tag}:${route.ipPrefix ?? route.ip ?? '?'}/${route.prefixLength ?? route.mask ?? '?'}`;
        default:
            return '';
    }
}

function formatMdtPrefix({ rd, originatingRouterIp, groupIp }) {
    return [rd, originatingRouterIp, groupIp].filter(Boolean).join(' · ');
}

function formatSrPolicyPrefix({ distinguisher, color, endpoint }) {
    return `sr-policy:${distinguisher}:${color}:${endpoint}`;
}

// A compact observation may contain only a previously assembled prefix.
function prefixText(text) {
    if (text.includes('evpn:')) {
        return text
            .replace(/(evpn:[\w-]+:)(?:[\d.]+:\d+|raw:[a-f\d]+|unknown\(\d+\)|\?):(?=(?:esi|tag)=)/gi, '$1')
            .replace(/:gw=[a-f0-9:.?]+(?=:origin=|$)/i, '');
    }
    return text.replace(/ · RD \S+(?= · |$)/g, '');
}

function createRoutePrefixFormatter(ipaddr, AF, mvpnTypes, getAddrFamilyType, formatBgpLsPrefix, decodeMvpnKey) {
    const mvpnNames = Object.fromEntries(Object.entries(mvpnTypes).map(([name, type]) => [type, name]));
    const present = value => value !== null && value !== undefined && value !== '';
    const canonicalIp = value => {
        if (typeof value !== 'string' || !ipaddr.isValid(value)) return value;
        const address = ipaddr.parse(value);
        return address.kind() === 'ipv6' ? address.toRFC5952String() : address.toString();
    };

    function networkPrefix(ip, mask) {
        const address = ipaddr.parse(ip);
        const ipv6 = address.kind() === 'ipv6';
        const length = Number(mask);
        if (!present(mask) || !Number.isInteger(length) || length < 0 || length > (ipv6 ? IPV6_BITS : IPV4_BITS))
            return canonicalIp(ip);
        const network =
            length === (ipv6 ? IPV6_BITS : IPV4_BITS) && !address.zoneId
                ? address
                : (ipv6 ? ipaddr.IPv6 : ipaddr.IPv4).networkAddressFromCIDR(`${ip}/${length}`);
        return `${ipv6 ? network.toRFC5952String() : network.toString()}/${length}`;
    }

    function mvpnKey(type, data, afi) {
        if (!mvpnNames[type]) return '';
        const values = [];
        if (type === MVPN.LEAF_AD && data.leafRouteKey) {
            const leaf = data.leafRouteKey;
            const inner =
                data.leafRoute ||
                decodeMvpnKey(parseInt(leaf.slice(0, HEX_PER_OCTET), 16), leaf.slice(MVPN_HEADER_DIGITS), afi);
            const innerText =
                inner && inner.routeType !== MVPN.LEAF_AD ? mvpnKey(Number(inner.routeType), inner, afi) : '';
            values.push(`Key [${innerText || leaf}]`);
        }
        if (
            [MVPN.INTER_AS_I_PMSI_AD, MVPN.SHARED_TREE_JOIN, MVPN.SOURCE_TREE_JOIN].includes(type) &&
            present(data.sourceAs)
        )
            values.push(`AS ${data.sourceAs}`);
        if ([MVPN.S_PMSI_AD, MVPN.SOURCE_ACTIVE_AD, MVPN.SHARED_TREE_JOIN, MVPN.SOURCE_TREE_JOIN].includes(type)) {
            if (data.sourceIp) values.push(`Source ${canonicalIp(data.sourceIp)}`);
            if (data.groupIp) values.push(`Group ${canonicalIp(data.groupIp)}`);
        }
        if ([MVPN.INTRA_AS_I_PMSI_AD, MVPN.S_PMSI_AD, MVPN.LEAF_AD].includes(type) && data.originatingRouterIp)
            values.push(`Origin ${canonicalIp(data.originatingRouterIp)}`);
        return values.length ? [`MVPN ${mvpnNames[type]}`, ...values].join(' · ') : '';
    }

    return function formatBgpRoutePrefix(value, addressFamily) {
        const route = value?.route ?? value ?? {};
        const nlri = route.nlriDetail ?? {};
        const afi = Number(route.afi ?? value?.afi);
        const safi = Number(route.safi ?? value?.safi);
        const family = Number(
            getAddrFamilyType(afi, safi) ?? addressFamily ?? route.addressFamily ?? route.addrFamilyType
        );
        const explicit = [value?.match?.displayPrefix, nlri.displayPrefix, route.displayPrefix, nlri.formatted].find(
            text => typeof text === 'string' && text.trim()
        );
        const source = [nlri.prefix, route.ip, route.prefix].find(
            item => (typeof item === 'string' && item.trim()) || typeof item === 'number'
        );
        const prefix = String(source ?? '').trim();
        const match = value?.match || {};
        const historicalPrefix = [match.routePrefix, match.routeIdentity, value?.routeIdentity].find(
            text => typeof text === 'string' && text.trim() && !/[{}|]/.test(text)
        );
        const fallback = prefix || historicalPrefix || '-';
        if ([AF.LINK_STATE, AF.LINK_STATE_VPN].includes(family)) {
            return formatBgpLsPrefix(route.nlriDetail || route) || prefixText(explicit?.trim() || fallback);
        }
        if (family === AF.L2VPN_EVPN) {
            const fields = route.nlriDetail || route;
            const ip = fields.ipPrefix || fields.ip;
            const hasKey = {
                [EVPN.AUTO_DISCOVERY]: fields.esi && present(fields.ethernetTagId),
                [EVPN.MAC_IP]: fields.macAddress && present(fields.ethernetTagId),
                [EVPN.INCLUSIVE_MULTICAST]: fields.originatingRouterIp && present(fields.ethernetTagId),
                [EVPN.ETHERNET_SEGMENT]: fields.esi && fields.originatingRouterIp,
                [EVPN.IP_PREFIX]:
                    ip &&
                    ipaddr.isValid(ip) &&
                    present(fields.ethernetTagId) &&
                    present(fields.prefixLength ?? fields.mask)
            };
            if (hasKey[fields.routeType]) {
                const full = formatEvpnPrefix(
                    {
                        ...fields,
                        ipAddress: canonicalIp(fields.ipAddress),
                        originatingRouterIp: canonicalIp(fields.originatingRouterIp),
                        ipPrefix:
                            Number(fields.routeType) === EVPN.IP_PREFIX
                                ? networkPrefix(ip, fields.prefixLength ?? fields.mask).split('/')[0]
                                : undefined
                    },
                    false
                );
                return full;
            }
            if (present(fields.routeType) && /^(?:[a-f\d]{2})+$/i.test(prefix))
                return `evpn:type-${fields.routeType}:0x${prefix.toLowerCase()}`;
            return prefixText(explicit?.trim() || fallback);
        }
        if ([AF.IPV4_SR_POLICY, AF.IPV6_SR_POLICY].includes(family)) {
            const fields = nlri.endpoint ? nlri : route;
            return present(fields.distinguisher) && present(fields.color) && fields.endpoint
                ? formatSrPolicyPrefix({ ...fields, endpoint: canonicalIp(fields.endpoint) })
                : explicit?.trim() || fallback;
        }
        if (family === AF.IPV4_MDT) {
            const fields = route.nlriDetail || route;
            if (fields.originatingRouterIp && fields.groupIp) return formatMdtPrefix(fields);
            return prefixText(explicit?.trim() || fallback);
        }
        if ([AF.IPV4_MVPN, AF.IPV6_MVPN].includes(family)) {
            const type = Number(nlri.routeType ?? route.routeType);
            const oldText = explicit?.trim() || fallback;
            const savedHex = /^MVPN [^·]+ · 0x([a-f\d]+)$/i.exec(oldText)?.[1];
            const raw = String(nlri.rawNlri || route.rawNlri || savedHex || prefix).replace(/^0x/i, '');
            const mvpnAfi = family === AF.IPV4_MVPN ? AFI.AFI_IPV4 : AFI.AFI_IPV6;
            const data =
                nlri.mvpnKey || route.mvpnKey || decodeMvpnKey(type, raw, mvpnAfi) || (route.nlriDetail ?? route);
            const key = mvpnKey(type, data, mvpnAfi);
            if (key) return key;
            if (mvpnNames[type] && /^(?:[a-f\d]{2})+$/i.test(raw)) return `MVPN ${mvpnNames[type]}`;
            if (present(nlri.routeType ?? route.routeType) && /^(?:[a-f\d]{2})+$/i.test(raw))
                return `MVPN type=${type} · 0x${raw.toLowerCase()}`;
            return prefixText(oldText);
        }
        if (explicit) return prefixText(explicit.trim());
        if (!prefix) return prefixText(fallback);
        if (
            [AFI.AFI_L2VPN, AFI.AFI_BGP_LS].includes(afi) ||
            NON_IP_PREFIX_SAFI.has(safi) ||
            [AF.IPV4_FLOWSPEC, AF.IPV6_FLOWSPEC].includes(family) ||
            (!family &&
                /evpn|flow.?spec|bgp.?ls|link.?state|mvpn|vpls|route.?target/iu.test(
                    nlri.routeType ?? route.routeType ?? nlri.type ?? ''
                ))
        )
            return prefixText(prefix);
        const [ip, cidr, extra] = prefix.split('/');
        if (extra !== undefined || (cidr !== undefined && !/^\d+$/.test(cidr)) || !ipaddr.isValid(ip))
            return prefixText(prefix);
        const mask = [cidr, nlri.prefixLength, nlri.length, route.mask, route.prefixLength].find(present);
        let result = networkPrefix(ip, mask);
        const dqpn = nlri.dqpn ?? route.dqpn;
        if ([AF.IPV4_QP, AF.IPV6_QP].includes(family) && present(dqpn)) {
            // Generated routes use the shortest whole-octet encoding. A thin BMP
            // record without a wire length cannot prove which encoding was used.
            const bits =
                nlri.dqpnBits ??
                route.dqpnBits ??
                (Number.isFinite(afi)
                    ? null
                    : dqpn <= MAX_OCTET
                      ? OCTET_BITS
                      : dqpn <= MAX_UINT16
                        ? WORD_BITS
                        : DQPN_BITS);
            result += ` · DQPN ${dqpn}${present(bits) ? `/${bits}` : ''}`;
        }
        return result;
    };
}

module.exports = { formatEvpnPrefix, formatMdtPrefix, formatSrPolicyPrefix, createRoutePrefixFormatter };
