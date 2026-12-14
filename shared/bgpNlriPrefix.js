// Prefix text for the EVPN route types that the simulator can originate.
// BMP decoders pass wire fields and the simulator passes saved route fields.
function formatEvpnPrefix(route, includeRd = true) {
    const rd = includeRd ? `:${route.rd || '?'}` : '';
    const tag = route.ethernetTagId ?? '?';
    const origin = route.originatingRouterIp || '?';
    const esi = route.esi || '?';
    switch (Number(route.routeType)) {
        case 1:
            return `evpn:ad${rd}:esi=${esi}:tag=${tag}`;
        case 2:
            return `evpn:mac-ip${rd}:tag=${tag}:mac=${route.macAddress || '?'}${route.ipAddress ? `:ip=${route.ipAddress}` : ''}`;
        case 3:
            return `evpn:imet${rd}:tag=${tag}:origin=${origin}`;
        case 4:
            return `evpn:es${rd}:esi=${esi}:origin=${origin}`;
        case 5:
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
        if (!present(mask) || !Number.isInteger(length) || length < 0 || length > (ipv6 ? 128 : 32))
            return canonicalIp(ip);
        const network =
            length === (ipv6 ? 128 : 32) && !address.zoneId
                ? address
                : (ipv6 ? ipaddr.IPv6 : ipaddr.IPv4).networkAddressFromCIDR(`${ip}/${length}`);
        return `${ipv6 ? network.toRFC5952String() : network.toString()}/${length}`;
    }

    function mvpnKey(type, data, afi) {
        if (!mvpnNames[type]) return '';
        const values = [];
        if (type === 4 && data.leafRouteKey) {
            const leaf = data.leafRouteKey;
            const inner = data.leafRoute || decodeMvpnKey(parseInt(leaf.slice(0, 2), 16), leaf.slice(4), afi);
            const innerText = inner && inner.routeType !== 4 ? mvpnKey(Number(inner.routeType), inner, afi) : '';
            values.push(`Key [${innerText || leaf}]`);
        }
        if ([2, 6, 7].includes(type) && present(data.sourceAs)) values.push(`AS ${data.sourceAs}`);
        if ([3, 5, 6, 7].includes(type)) {
            if (data.sourceIp) values.push(`Source ${canonicalIp(data.sourceIp)}`);
            if (data.groupIp) values.push(`Group ${canonicalIp(data.groupIp)}`);
        }
        if ([1, 3, 4].includes(type) && data.originatingRouterIp)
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
                1: fields.esi && present(fields.ethernetTagId),
                2: fields.macAddress && present(fields.ethernetTagId),
                3: fields.originatingRouterIp && present(fields.ethernetTagId),
                4: fields.esi && fields.originatingRouterIp,
                5:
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
                            Number(fields.routeType) === 5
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
            const mvpnAfi = family === AF.IPV4_MVPN ? 1 : 2;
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
            [25, 16388].includes(afi) ||
            [65, 70, 71, 72, 132, 133, 134].includes(safi) ||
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
                (Number.isFinite(afi) ? null : dqpn <= 0xff ? 8 : dqpn <= 0xffff ? 16 : 24);
            result += ` · DQPN ${dqpn}${present(bits) ? `/${bits}` : ''}`;
        }
        return result;
    };
}

module.exports = { formatEvpnPrefix, formatMdtPrefix, formatSrPolicyPrefix, createRoutePrefixFormatter };
