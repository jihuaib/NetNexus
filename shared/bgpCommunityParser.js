// Wire registries: https://www.iana.org/assignments/bgp-well-known-communities/
// and https://www.iana.org/assignments/bgp-extended-communities/.
// Keep this module browser-safe so packet inspection and stored route details
// use the same interpretation without changing canonical community values.
const MAX_UINT32 = 0xffffffff;
const MAX_UINT16 = 0xffff;
const WORD_BASE = MAX_UINT16 + 1;
const MAX_OCTET = 0xff;
const OCTET_BITS = 8;
const HEX_DIGITS_PER_BYTE = 2;
const WORD_BYTES = Uint16Array.BYTES_PER_ELEMENT;
const STANDARD_BYTES = Uint32Array.BYTES_PER_ELEMENT;
const EXTENDED_BYTES = 8;
const HEADER_BYTES = 2;
const VALUE_OFFSET = HEADER_BYTES;
const COLOR_ONLY_BITS = 2;
const LAST_WORD = EXTENDED_BYTES - WORD_BYTES;
const LAST_FOUR = EXTENDED_BYTES - STANDARD_BYTES;
const MPLS_LABEL_BYTES = 3;
const MPLS_LABEL_SHIFT = 4;
const NON_TRANSITIVE = 0x40;
const EXPERIMENTAL = 0x80;
const TYPE = {
    AS2: 0x00,
    IPV4: 0x01,
    AS4: 0x02,
    OPAQUE: 0x03,
    EVPN: 0x06,
    NON_TRANSITIVE_OPAQUE: 0x43
};
// The same subtype can carry different values under different community types.
const SUBTYPE = {
    RT: 2,
    SOO: 3,
    REDIRECT: 8,
    BANDWIDTH: 4,
    TRAFFIC_RATE: 6,
    TRAFFIC_RATE_PACKETS: 12,
    TRAFFIC_MARKING: 9,
    COLOR: 11,
    ENCAPSULATION: 12,
    ORIGIN_VALIDATION: 0
};
const EVPN_SUBTYPE = { MOBILITY: 0, ESI_LABEL: 1, ES_IMPORT: 2, ROUTER_MAC: 3, L2_ATTRIBUTES: 4, E_TREE: 5 };
const EVPN_FLAG = { STICKY: 1, LEAF: 1, CONTROL_WORD: 4, PRIMARY: 2, BACKUP: 1, REDUNDANCY_MASK: 3 };
const DSCP_MASK = 0x3f;
const COLOR_ONLY_SHIFT = WORD_BYTES * OCTET_BITS - COLOR_ONLY_BITS;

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
        if (hex.length !== length * HEX_DIGITS_PER_BYTE || !/^[\da-f]+$/i.test(hex)) {
            throw new Error(`${label} must contain exactly ${length} octets`);
        }
        bytes = Array.from({ length }, (_, index) =>
            parseInt(hex.slice(index * HEX_DIGITS_PER_BYTE, (index + 1) * HEX_DIGITS_PER_BYTE), 16)
        );
    } else if (Array.isArray(value) || (ArrayBuffer.isView(value) && value.BYTES_PER_ELEMENT === 1)) {
        bytes = Array.from(value);
    }
    if (
        !bytes ||
        bytes.length !== length ||
        !bytes.every(byte => Number.isInteger(byte) && byte >= 0 && byte <= MAX_OCTET)
    ) {
        throw new Error(`${label} must contain exactly ${length} octets`);
    }
    return bytes;
}

function unsigned(bytes, offset, length) {
    let value = 0;
    for (let index = offset; index < offset + length; index += 1) value = value * (MAX_OCTET + 1) + bytes[index];
    return value;
}

function readRate(bytes) {
    return new DataView(Uint8Array.from(bytes.slice(LAST_FOUR)).buffer).getFloat32(0, false);
}

function hexString(bytes) {
    return bytes.map(byte => byte.toString(16).padStart(HEX_DIGITS_PER_BYTE, '0')).join('');
}

function macString(bytes) {
    return bytes.map(byte => byte.toString(16).padStart(HEX_DIGITS_PER_BYTE, '0')).join(':');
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
            if (!parts.every(part => Number.isInteger(part) && part <= MAX_UINT16)) {
                throw new Error('Community components must be unsigned 16-bit integers');
            }
            value = parts[0] * WORD_BASE + parts[1];
        } else if (/^\d+$/.test(text)) value = Number(text);
        else throw new Error('Community must be an unsigned 32-bit integer or ASN:value');
    } else if (Array.isArray(value) || ArrayBuffer.isView(value)) {
        value = unsigned(readBytes(value, STANDARD_BYTES, 'Community'), 0, STANDARD_BYTES);
    }
    if (!Number.isInteger(value) || value < 0 || value > MAX_UINT32) {
        throw new Error('Community must be an unsigned 32-bit integer or ASN:value');
    }
    const formatted = `${Math.floor(value / WORD_BASE)}:${value % WORD_BASE}`;
    const known = WELL_KNOWN_COMMUNITIES[value];
    return {
        value,
        formatted,
        rawHex: value.toString(16).padStart(STANDARD_BYTES * HEX_DIGITS_PER_BYTE, '0'),
        recognized: Boolean(known),
        ...(known ? { name: known[0], description: known[1] } : {}),
        display: known ? `${formatted} (${known[0]})` : formatted
    };
}

function parseExtendedCommunity(input) {
    const bytes = readBytes(input, EXTENDED_BYTES, 'Extended Community');
    const type = bytes[0];
    const subType = bytes[1];
    const rawHex = hexString(bytes);
    const result = {
        type,
        subType,
        rawHex,
        valueHex: rawHex.slice(HEADER_BYTES * HEX_DIGITS_PER_BYTE),
        valid: true,
        recognized: false,
        transitive: (type & NON_TRANSITIVE) === 0,
        kind: 'unknown',
        formatted: `unknown(${type}|${subType}) 0x${rawHex}`,
        fields: {}
    };
    const set = (kind, name, description, fields, formatted) =>
        Object.assign(result, { recognized: true, kind, name, description, fields, formatted });

    // RFC 8955 section 7.4 reuses the RFC 4360 / 5668 administrator
    // layouts for RT Redirect, in a separate type/subtype namespace.
    const redirect = (type & EXPERIMENTAL) !== 0 && (type & ~EXPERIMENTAL) <= TYPE.AS4 && subType === SUBTYPE.REDIRECT;
    if (redirect || ([TYPE.AS2, TYPE.IPV4, TYPE.AS4].includes(type) && [SUBTYPE.RT, SUBTYPE.SOO].includes(subType))) {
        const layout = type & ~EXPERIMENTAL;
        const globalAdministrator =
            layout === TYPE.IPV4
                ? bytes.slice(VALUE_OFFSET, LAST_WORD).join('.')
                : unsigned(bytes, VALUE_OFFSET, layout === TYPE.AS2 ? WORD_BYTES : STANDARD_BYTES);
        const localAdministrator = unsigned(
            bytes,
            layout === TYPE.AS2 ? LAST_FOUR : LAST_WORD,
            layout === TYPE.AS2 ? STANDARD_BYTES : WORD_BYTES
        );
        const fields = { globalAdministrator, localAdministrator, administratorType: ['AS2', 'IPv4', 'AS4'][layout] };
        if (redirect)
            return set(
                'redirect',
                'RT Redirect',
                '将匹配的流量重定向到导入该路由目标的 VRF',
                fields,
                `Redirect RT ${globalAdministrator}:${localAdministrator}`
            );
        const isRt = subType === SUBTYPE.RT;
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
    if (type === EXPERIMENTAL && [SUBTYPE.TRAFFIC_RATE, SUBTYPE.TRAFFIC_RATE_PACKETS].includes(subType)) {
        const packets = subType === SUBTYPE.TRAFFIC_RATE_PACKETS;
        const trafficRateId = unsigned(bytes, VALUE_OFFSET, WORD_BYTES);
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
    if (type === EXPERIMENTAL && subType === SUBTYPE.TRAFFIC_MARKING) {
        const dscp = bytes[EXTENDED_BYTES - 1] & DSCP_MASK;
        return set(
            'trafficMarking',
            'Traffic Marking',
            '将匹配报文的 DSCP 改为指定值',
            { dscp },
            `Traffic Marking DSCP ${dscp}`
        );
    }
    // RFC 10005 section 2: both 0004 and 4004 carry IEEE 754 bytes/second.
    if ([TYPE.AS2, NON_TRANSITIVE].includes(type) && subType === SUBTYPE.BANDWIDTH) {
        const bandwidth = readRate(bytes);
        const validBandwidth = Number.isFinite(bandwidth) && bandwidth >= 0;
        const fields = {
            globalAdministrator: unsigned(bytes, VALUE_OFFSET, WORD_BYTES),
            bandwidthBytesPerSecond: Number.isFinite(bandwidth) ? bandwidth : String(bandwidth)
        };
        if (validBandwidth) fields.bandwidthBitsPerSecond = bandwidth * OCTET_BITS;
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
    if (type === TYPE.OPAQUE && subType === SUBTYPE.COLOR) {
        const flags = unsigned(bytes, VALUE_OFFSET, WORD_BYTES);
        const color = unsigned(bytes, LAST_FOUR, STANDARD_BYTES);
        const colorOnly = flags >>> COLOR_ONLY_SHIFT;
        return set(
            'color',
            'Color',
            '标识隧道或策略的管理员配置颜色',
            { flags, colorOnly, color },
            `Color ${color} (Flags=0x${rawHex.slice(HEADER_BYTES * HEX_DIGITS_PER_BYTE, LAST_FOUR * HEX_DIGITS_PER_BYTE)}, CO=${colorOnly})`
        );
    }
    if ([TYPE.OPAQUE, TYPE.NON_TRANSITIVE_OPAQUE].includes(type) && subType === SUBTYPE.ENCAPSULATION) {
        const tunnelType = unsigned(bytes, LAST_WORD, WORD_BYTES);
        const tunnelTypeName = getBgpTunnelTypeName(tunnelType);
        set(
            'encapsulation',
            'Encapsulation',
            '声明可用于该路由的隧道封装类型',
            { tunnelType, tunnelTypeName },
            `Encapsulation ${tunnelTypeName} (${tunnelType})`
        );
        if (type === TYPE.NON_TRANSITIVE_OPAQUE)
            result.warnings = ['Non-standard non-transitive Encapsulation community (0x430c)'];
        return result;
    }
    // RFC 8097: the final octet is the origin-validation state.
    if (type === TYPE.NON_TRANSITIVE_OPAQUE && subType === SUBTYPE.ORIGIN_VALIDATION) {
        const validationState = bytes[EXTENDED_BYTES - 1];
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
    if (type === TYPE.EVPN) {
        if (subType === EVPN_SUBTYPE.MOBILITY) {
            const flags = bytes[VALUE_OFFSET];
            const sticky = (flags & EVPN_FLAG.STICKY) !== 0;
            const sequenceNumber = unsigned(bytes, LAST_FOUR, STANDARD_BYTES);
            return set(
                'macMobility',
                'MAC Mobility',
                '通过序列号区分 MAC 移动更新，Sticky 标志表示静态 MAC',
                { flags, sticky, sequenceNumber },
                `MAC Mobility sequence ${sequenceNumber}${sticky ? ' (Sticky)' : ''}`
            );
        }
        if (subType === EVPN_SUBTYPE.ESI_LABEL) {
            const flags = bytes[VALUE_OFFSET];
            const mode = flags & EVPN_FLAG.REDUNDANCY_MASK;
            const redundancyMode = ['All-Active', 'Single-Active'][mode] || `Unknown(${mode})`;
            const label = unsigned(bytes, EXTENDED_BYTES - MPLS_LABEL_BYTES, MPLS_LABEL_BYTES) >>> MPLS_LABEL_SHIFT;
            return set(
                'esiLabel',
                'ESI Label',
                '传递以太网段的冗余模式与分割水平标签',
                { flags, ...(mode < 2 ? { singleActive: mode === 1 } : {}), redundancyMode, label },
                `ESI Label ${label} (${redundancyMode})`
            );
        }
        if (subType === EVPN_SUBTYPE.ES_IMPORT) {
            const esImport = macString(bytes.slice(VALUE_OFFSET));
            return set(
                'esImport',
                'ES-Import Route Target',
                '标识同一多归属以太网段',
                { esImport },
                `ES-Import RT ${esImport}`
            );
        }
        if (subType === EVPN_SUBTYPE.ROUTER_MAC) {
            const macAddress = macString(bytes.slice(VALUE_OFFSET));
            return set(
                'routerMac',
                'EVPN Router MAC',
                '传递用于对称 IRB 的 PE 路由器 MAC 地址',
                { macAddress },
                `EVPN Router MAC ${macAddress}`
            );
        }
        // RFC 8214 section 3.1: flags C/P/B occupy the low three bits.
        if (subType === EVPN_SUBTYPE.L2_ATTRIBUTES) {
            const flags = unsigned(bytes, VALUE_OFFSET, WORD_BYTES);
            const fields = {
                flags,
                controlWord: (flags & EVPN_FLAG.CONTROL_WORD) !== 0,
                primary: (flags & EVPN_FLAG.PRIMARY) !== 0,
                backup: (flags & EVPN_FLAG.BACKUP) !== 0,
                mtu: unsigned(bytes, LAST_FOUR, WORD_BYTES)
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
        if (subType === EVPN_SUBTYPE.E_TREE) {
            const flags = bytes[VALUE_OFFSET];
            const leaf = (flags & EVPN_FLAG.LEAF) !== 0;
            const label = unsigned(bytes, EXTENDED_BYTES - MPLS_LABEL_BYTES, MPLS_LABEL_BYTES) >>> MPLS_LABEL_SHIFT;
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

// Kept here because the standalone renderer decoder has no module loader.
const communityWire = {
    TYPE,
    SUBTYPE,
    EVPN_SUBTYPE,
    EXPERIMENTAL,
    NON_TRANSITIVE,
    DSCP_MASK,
    COLOR_ONLY_BITS,
    MAX_UINT32,
    MAX_UINT16,
    MAX_OCTET,
    OCTET_BITS,
    HEX_DIGITS_PER_BYTE,
    WORD_BYTES,
    STANDARD_BYTES,
    EXTENDED_BYTES,
    HEADER_BYTES
};
module.exports = {
    communityWire,
    parseStandardCommunity,
    parseExtendedCommunity,
    getBgpTunnelTypeName,
    getWellKnownCommunities
};
