// Wire registries: https://www.iana.org/assignments/bgp-well-known-communities/
// and https://www.iana.org/assignments/bgp-extended-communities/.
// Keep this module browser-safe so packet inspection and stored route details
// use the same interpretation without changing canonical community values.
const MAX_UINT32 = 0xffffffff;
const WELL_KNOWN_COMMUNITIES = {
    4294901760: ['GRACEFUL_SHUTDOWN', '提示邻居降低路由优先级，便于平滑维护 BGP 会话'],
    4294901761: ['ACCEPT_OWN', '允许按 VPN 重导入策略接受 ORIGINATOR_ID 为本机且经反射返回的路由'],
    4294901762: ['ROUTE_FILTER_TRANSLATED_v4', 'IPv4 路由过滤转换标记'],
    4294901763: ['ROUTE_FILTER_v4', 'IPv4 路由过滤标记'],
    4294901764: ['ROUTE_FILTER_TRANSLATED_v6', 'IPv6 路由过滤转换标记'],
    4294901765: ['ROUTE_FILTER_v6', 'IPv6 路由过滤标记'],
    4294901766: ['LLGR_STALE', '由长期优雅重启保留的过期路由'],
    4294901767: ['NO_LLGR', '不使用长期优雅重启保留该路由'],
    4294901768: ['ACCEPT_OWN_NEXTHOP', '允许按策略接受下一跳为本机的路由'],
    4294901769: ['STANDBY_PE', '标识组播 VPN 的备用 PE 路由'],
    4294901770: ['DOWNGRADE', '请求邻居降低发往该前缀的流量优先级'],
    4294902426: ['BLACKHOLE', '请求对匹配前缀的流量执行丢弃处理'],
    4294967041: ['NO_EXPORT', '不向本 AS 或本 AS 联邦之外发布'],
    4294967042: ['NO_ADVERTISE', '不向任何 BGP 邻居发布'],
    4294967043: ['NO_EXPORT_SUBCONFED', '不向其他 AS 发布，包括同一联邦中的其他成员 AS'],
    4294967044: ['NOPEER', '不向双边对等互联邻居发布']
};
const communityByName = new Map(
    Object.entries(WELL_KNOWN_COMMUNITIES).map(([value, [name]]) => [name.toUpperCase(), Number(value)])
);

function getWellKnownCommunities() {
    return Array.from(communityByName.values(), parseStandardCommunity);
}

// https://www.iana.org/assignments/bgp-tunnel-encapsulation/
// Match the names already used by the packet parser's tunnel attributes.
const TUNNEL_TYPE_NAMES = {
    0: 'Reserved',
    1: 'L2TPv3 over IP',
    2: 'GRE',
    3: 'Transmit tunnel endpoint',
    4: 'IPsec in Tunnel-mode',
    5: 'IP in IP tunnel with IPsec Transport Mode',
    6: 'MPLS-in-IP tunnel with IPsec Transport Mode',
    7: 'IP in IP',
    8: 'VXLAN',
    9: 'NVGRE',
    10: 'MPLS',
    11: 'MPLS in GRE',
    12: 'VXLAN GPE',
    13: 'MPLS in UDP',
    14: 'IPv6 Tunnel',
    15: 'SR Policy',
    16: 'Bare',
    17: 'SR Tunnel',
    18: 'Cloud Security',
    19: 'Geneve',
    20: 'Any-Encapsulation',
    21: 'GTP',
    22: 'Dynamic Path Selection',
    23: 'Originating PE',
    24: 'Dynamic Path Selection Policy',
    25: 'SDWAN-Hybrid',
    26: 'X-over-UDP',
    27: 'Distributed Etherlink Switch',
    28: 'ESP-Protected-Payload'
};

function getBgpTunnelTypeName(tunnelType) {
    return Object.prototype.hasOwnProperty.call(TUNNEL_TYPE_NAMES, tunnelType)
        ? TUNNEL_TYPE_NAMES[tunnelType]
        : `Unknown (${tunnelType})`;
}

function readBytes(value, length, label) {
    let bytes;
    if (typeof value === 'string') {
        const hex = value.trim().replace(/^(?:hex:|0x)/i, '');
        if (hex.length !== length * 2 || !/^[\da-f]+$/i.test(hex)) {
            throw new Error(`${label} must contain exactly ${length} octets`);
        }
        bytes = Array.from({ length }, (_, index) => parseInt(hex.slice(index * 2, index * 2 + 2), 16));
    } else if (Array.isArray(value) || (ArrayBuffer.isView(value) && value.BYTES_PER_ELEMENT === 1)) {
        bytes = Array.from(value);
    }
    if (!bytes || bytes.length !== length || !bytes.every(byte => Number.isInteger(byte) && byte >= 0 && byte <= 255)) {
        throw new Error(`${label} must contain exactly ${length} octets`);
    }
    return bytes;
}

function unsigned(bytes, offset, length) {
    let value = 0;
    for (let index = offset; index < offset + length; index += 1) value = value * 256 + bytes[index];
    return value;
}

function readRate(bytes) {
    return new DataView(Uint8Array.from(bytes.slice(4)).buffer).getFloat32(0, false);
}

function hexString(bytes) {
    return bytes.map(byte => byte.toString(16).padStart(2, '0')).join('');
}

function macString(bytes) {
    return bytes.map(byte => byte.toString(16).padStart(2, '0')).join(':');
}

function parseStandardCommunity(input) {
    let value = input;
    if (typeof value === 'string') {
        const text = value.trim();
        const alias = text.toUpperCase().replace(/-/g, '_');
        const named = communityByName.get(alias === 'NO_PEER' ? 'NOPEER' : alias);
        if (named !== undefined) value = named;
        else if (/^\d+:\d+$/.test(text)) {
            const parts = text.split(':').map(Number);
            if (!parts.every(part => Number.isInteger(part) && part <= 0xffff)) {
                throw new Error('Community components must be unsigned 16-bit integers');
            }
            value = parts[0] * 65536 + parts[1];
        } else if (/^\d+$/.test(text)) value = Number(text);
        else throw new Error('Community must be an unsigned 32-bit integer or ASN:value');
    } else if (Array.isArray(value) || ArrayBuffer.isView(value)) {
        value = unsigned(readBytes(value, 4, 'Community'), 0, 4);
    }
    if (!Number.isInteger(value) || value < 0 || value > MAX_UINT32) {
        throw new Error('Community must be an unsigned 32-bit integer or ASN:value');
    }
    const formatted = `${Math.floor(value / 65536)}:${value % 65536}`;
    const known = WELL_KNOWN_COMMUNITIES[value];
    return {
        value,
        formatted,
        rawHex: value.toString(16).padStart(8, '0'),
        recognized: Boolean(known),
        ...(known ? { name: known[0], description: known[1] } : {}),
        display: known ? `${formatted} (${known[0]})` : formatted
    };
}

function parseExtendedCommunity(input) {
    const bytes = readBytes(input, 8, 'Extended Community');
    const type = bytes[0];
    const subType = bytes[1];
    const rawHex = hexString(bytes);
    const result = {
        type,
        subType,
        rawHex,
        valueHex: rawHex.slice(4),
        valid: true,
        recognized: false,
        transitive: (type & 0x40) === 0,
        kind: 'unknown',
        formatted: `unknown(${type}|${subType}) 0x${rawHex}`,
        fields: {}
    };
    const set = (kind, name, description, fields, formatted) =>
        Object.assign(result, { recognized: true, kind, name, description, fields, formatted });

    // RFC 8955 section 7.4 reuses the RFC 4360 / 5668 administrator
    // layouts for RT Redirect, in a separate type/subtype namespace.
    const redirect = [0x80, 0x81, 0x82].includes(type) && subType === 0x08;
    if (redirect || ([0, 1, 2].includes(type) && [2, 3].includes(subType))) {
        const layout = type & 0x7f;
        const globalAdministrator =
            layout === 1 ? bytes.slice(2, 6).join('.') : unsigned(bytes, 2, layout === 0 ? 2 : 4);
        const localAdministrator = unsigned(bytes, layout === 0 ? 4 : 6, layout === 0 ? 4 : 2);
        const fields = { globalAdministrator, localAdministrator, administratorType: ['AS2', 'IPv4', 'AS4'][layout] };
        if (redirect)
            return set(
                'redirect',
                'RT Redirect',
                '将匹配的流量重定向到导入该路由目标的 VRF',
                fields,
                `Redirect RT ${globalAdministrator}:${localAdministrator}`
            );
        const isRt = subType === 2;
        return set(
            isRt ? 'rt' : 'soo',
            isRt ? 'Route Target' : 'Site of Origin',
            isRt ? '标识 VPN 路由的导入与导出目标' : '标识路由来源站点，帮助防止 VPN 路由环路',
            fields,
            `${isRt ? 'RT' : 'SOO'} ${globalAdministrator}:${localAdministrator}`
        );
    }
    // RFC 8955 sections 7.1 and 7.2. The ID is informational. A negative
    // rate on the wire is interpreted as zero, unlike Link Bandwidth.
    if (type === 0x80 && [0x06, 0x0c].includes(subType)) {
        const packets = subType === 0x0c;
        const trafficRateId = unsigned(bytes, 2, 2);
        const rawRate = readRate(bytes);
        const rate = Number.isFinite(rawRate) ? Math.max(0, rawRate) : String(rawRate);
        set(
            packets ? 'trafficRatePackets' : 'trafficRate',
            packets ? 'Traffic Rate (Packets)' : 'Traffic Rate (Bytes)',
            packets ? '限制匹配流量每秒通过的报文数' : '限制匹配流量每秒通过的字节数',
            { trafficRateId, [packets ? 'ratePacketsPerSecond' : 'rateBytesPerSecond']: rate },
            `Traffic Rate ID ${trafficRateId} · ${rate} ${packets ? 'packets/s' : 'bytes/s'}`
        );
        if (!Number.isFinite(rawRate)) {
            result.valid = false;
            result.errors = ['Traffic Rate must be a finite value'];
        } else if (rawRate < 0) result.warnings = ['Negative Traffic Rate interpreted as zero'];
        return result;
    }
    if (type === 0x80 && subType === 0x09) {
        const dscp = bytes[7] & 0x3f;
        return set(
            'trafficMarking',
            'Traffic Marking',
            '将匹配报文的 DSCP 改为指定值',
            { dscp },
            `Traffic Marking DSCP ${dscp}`
        );
    }
    // RFC 10005 section 2: both 0004 and 4004 carry IEEE 754 bytes/second.
    if ([0x00, 0x40].includes(type) && subType === 0x04) {
        const bandwidth = readRate(bytes);
        const validBandwidth = Number.isFinite(bandwidth) && bandwidth >= 0;
        const fields = {
            globalAdministrator: unsigned(bytes, 2, 2),
            bandwidthBytesPerSecond: Number.isFinite(bandwidth) ? bandwidth : String(bandwidth)
        };
        if (validBandwidth) fields.bandwidthBitsPerSecond = bandwidth * 8;
        set(
            'linkBandwidth',
            'Link Bandwidth',
            '以字节每秒传递链路带宽，可供加权多路径策略使用',
            fields,
            `Link Bandwidth AS${fields.globalAdministrator}: ${fields.bandwidthBytesPerSecond} bytes/s`
        );
        if (!validBandwidth) {
            result.valid = false;
            result.errors = ['Link Bandwidth must be a finite non-negative value'];
        }
        return result;
    }
    // RFC 9012 sections 4.1 and 4.3.
    if (type === 0x03 && subType === 0x0b) {
        const flags = unsigned(bytes, 2, 2);
        const color = unsigned(bytes, 4, 4);
        const colorOnly = flags >>> 14;
        return set(
            'color',
            'Color',
            '标识隧道或策略的管理员配置颜色',
            { flags, colorOnly, color },
            `Color ${color} (Flags=0x${rawHex.slice(4, 8)}, CO=${colorOnly})`
        );
    }
    if ([0x03, 0x43].includes(type) && subType === 0x0c) {
        const tunnelType = unsigned(bytes, 6, 2);
        const tunnelTypeName = getBgpTunnelTypeName(tunnelType);
        set(
            'encapsulation',
            'Encapsulation',
            '声明可用于该路由的隧道封装类型',
            { tunnelType, tunnelTypeName },
            `Encapsulation ${tunnelTypeName} (${tunnelType})`
        );
        if (type === 0x43) result.warnings = ['Non-standard non-transitive Encapsulation community (0x430c)'];
        return result;
    }
    // RFC 8097: the final octet is the origin-validation state.
    if (type === 0x43 && subType === 0) {
        const validationState = bytes[7];
        const validationStateName = ['Valid', 'NotFound', 'Invalid'][validationState] || `Unknown(${validationState})`;
        return set(
            'originValidation',
            'Origin Validation State',
            '在 AS 内传递路由起源验证状态',
            { validationState, validationStateName },
            `Origin Validation State: ${validationStateName}`
        );
    }
    // RFC 7432 sections 7.5–7.7 and RFC 9135 section 8.1.
    if (type === 0x06) {
        if (subType === 0) {
            const flags = bytes[2];
            const sticky = (flags & 1) !== 0;
            const sequenceNumber = unsigned(bytes, 4, 4);
            return set(
                'macMobility',
                'MAC Mobility',
                '通过序列号区分 MAC 移动更新，Sticky 标志表示静态 MAC',
                { flags, sticky, sequenceNumber },
                `MAC Mobility sequence ${sequenceNumber}${sticky ? ' (Sticky)' : ''}`
            );
        }
        if (subType === 1) {
            const flags = bytes[2];
            const mode = flags & 3;
            const redundancyMode = ['All-Active', 'Single-Active'][mode] || `Unknown(${mode})`;
            const label = Math.floor(unsigned(bytes, 5, 3) / 16);
            return set(
                'esiLabel',
                'ESI Label',
                '传递以太网段的冗余模式与分割水平标签',
                { flags, ...(mode < 2 ? { singleActive: mode === 1 } : {}), redundancyMode, label },
                `ESI Label ${label} (${redundancyMode})`
            );
        }
        if (subType === 2) {
            const esImport = macString(bytes.slice(2));
            return set(
                'esImport',
                'ES-Import Route Target',
                '标识同一多归属以太网段',
                { esImport },
                `ES-Import RT ${esImport}`
            );
        }
        if (subType === 3) {
            const macAddress = macString(bytes.slice(2));
            return set(
                'routerMac',
                'EVPN Router MAC',
                '传递用于对称 IRB 的 PE 路由器 MAC 地址',
                { macAddress },
                `EVPN Router MAC ${macAddress}`
            );
        }
        // RFC 8214 section 3.1: flags C/P/B occupy the low three bits.
        if (subType === 4) {
            const flags = unsigned(bytes, 2, 2);
            const fields = {
                flags,
                controlWord: (flags & 4) !== 0,
                primary: (flags & 2) !== 0,
                backup: (flags & 1) !== 0,
                mtu: unsigned(bytes, 4, 2)
            };
            const names = [fields.controlWord && 'C', fields.primary && 'P', fields.backup && 'B'].filter(Boolean);
            return set(
                'l2Attributes',
                'EVPN Layer 2 Attributes',
                '传递 EVPN VPWS 的控制字、主备标志和二层 MTU',
                fields,
                `EVPN Layer 2 Attributes MTU ${fields.mtu}${names.length ? ` (${names.join(', ')})` : ''}`
            );
        }
        // RFC 8317 section 6.1: the label occupies the high 20 of 24 bits.
        if (subType === 5) {
            const flags = bytes[2];
            const leaf = (flags & 1) !== 0;
            const label = Math.floor(unsigned(bytes, 5, 3) / 16);
            return set(
                'eTree',
                'E-Tree',
                '传递以太树叶站点标志或叶站点过滤标签',
                { flags, leaf, label },
                `E-Tree Leaf-Indication ${leaf ? 1 : 0} label ${label}`
            );
        }
    }
    return result;
}

module.exports = { parseStandardCommunity, parseExtendedCommunity, getBgpTunnelTypeName, getWellKnownCommunities };
