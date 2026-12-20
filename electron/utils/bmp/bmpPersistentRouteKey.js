const crypto = require('crypto');
const ipaddr = require('ipaddr.js');
const { EVPN } = require('../../../shared/bgpRouteTypes.json');
const { BMP_PEER_TYPE } = require('../../const/bmpConst');
const {
    BGP_AFI_TYPE,
    BGP_SAFI_TYPE,
    IP_HOST_LEN,
    IPV6_HOST_LEN,
    IP_HOST_BYTE_LEN,
    BGP_RD_LEN
} = require('../../const/bgpConst');
const { OCTET_BITS, MAX_AFI, MAX_SAFI } = require('../bgp/bgpWire');

const { AFI_IPV4, AFI_IPV6, AFI_L2VPN, AFI_BGP_LS } = BGP_AFI_TYPE;
const {
    SAFI_UNICAST,
    SAFI_MULTICAST,
    SAFI_LABEL_UNICAST,
    SAFI_BGP_LS,
    SAFI_BGP_LS_VPN,
    SAFI_EVPN,
    SAFI_UNREACHABILITY,
    SAFI_VPN,
    SAFI_FLOW_SPEC,
    SAFI_QP
} = BGP_SAFI_TYPE;

// v2: keys hash a fixed-order canonical string instead of sorted JSON. The
// identity semantics are unchanged; only the bytes (and therefore key values)
// differ from v1.
// v3: EVPN RT1--RT5 use their RFC-defined key fields, excluding mutable
// path fields (RT2 ESI/labels and RT5 ESI/Gateway/label/encoded length).
const KEY_SCHEMA_VERSION = 3;
const KEY_ALGORITHM = 'sha256';

const MAX_PATH_ID = 0xffffffff;
const MAX_PEER_ASN = 0xffffffffn;
const MAX_RIB_TYPE = 0xffff;
const MAX_DQPN_BITS = 64;
const IPV4_MASK = 0xffffffff;
const OCTET_MASK = 0xff;
const HEX_DIGITS_PER_BYTE = 2;
const SHA256_BYTES = 32;
const SHA256_HEX_DIGITS = SHA256_BYTES * HEX_DIGITS_PER_BYTE;
const SHA256_HEX = new RegExp(`^[0-9a-f]{${SHA256_HEX_DIGITS}}$`);
const RD_HEX = new RegExp(`^raw:[0-9a-f]{${BGP_RD_LEN * HEX_DIGITS_PER_BYTE}}$`, 'i');

// These fields describe an observed path, parser diagnostics, or presentation. They
// must not turn an update of one NLRI into a different persistent route identity.
const NON_NLRI_FIELDS = new Set([
    'afi',
    'safi',
    'pathId',
    'displayPrefix',
    'routeKey',
    'routeTypeName',
    'nlriTypeName',
    'typeName',
    'formatted',
    'display',
    'valid',
    'errors',
    'warnings',
    'parseWarning',
    'parseStatus',
    'origin',
    'asPath',
    'med',
    'localPref',
    'communities',
    'extCommunities',
    'largeCommunities',
    'otc',
    'nextHop',
    'prefixSid',
    'attrId',
    'attrHash',
    'routeState',
    'ribEpoch',
    'staleEpoch',
    'lastSeenAt',
    'staleAt',
    'staleReason',
    'routeTlvs',
    // These fields are copied onto EVPN NLRI objects from BGP path
    // attributes by annotateEvpnPathAttributes(). A withdrawal commonly
    // carries only MP_UNREACH_NLRI, so including them would give the same
    // wire NLRI a different persistent route key on announce and withdraw.
    'encapsulation',
    'encapsulationType',
    'pmsiTunnel',
    'pathStatus',
    'pathStatusNames',
    'pathStatusText',
    'pathStatusReason',
    'pathStatusReasons',
    'labels',
    'label',
    'labelStack',
    'mplsLabel',
    'vni',
    'raw24',
    'rawHex',
    'exp',
    'bottom'
]);

const NORMALIZED_IP_FIELDS = new Set([
    'ipAddress',
    'ipPrefix',
    'gatewayIp',
    'originatingRouterIp',
    'originatorRouterIp',
    'sourceAddress',
    'groupAddress',
    'sourceIp',
    'groupIp',
    'localAddress',
    'remoteAddress'
]);

function firstDefined(...values) {
    return values.find(value => value !== undefined && value !== null && value !== '');
}

function normalizeInteger(value, name, minimum, maximum, fallback) {
    const resolved = firstDefined(value, fallback);
    const number = Number(resolved);
    if (!Number.isInteger(number) || number < minimum || number > maximum) {
        throw new Error(`${name} must be an integer between ${minimum} and ${maximum}`);
    }
    return number;
}

function normalizeAfi(value) {
    return normalizeInteger(value, 'AFI', 0, MAX_AFI);
}

function normalizeSafi(value) {
    return normalizeInteger(value, 'SAFI', 0, MAX_SAFI);
}

function normalizePathId(value) {
    return normalizeInteger(value, 'pathId', 0, MAX_PATH_ID, 0);
}

function normalizeText(value, name) {
    const text = String(value === undefined || value === null ? '' : value).trim();
    if (!text) {
        throw new Error(`${name} is required`);
    }
    return text;
}

// Address/prefix normalization dominates route key construction, and the
// same prefix text arrives from every peer that announces it. Results are
// memoized by text; the maps are cleared when they grow past the cap.
const NORMALIZED_ADDRESS_CACHE = new Map();
const NORMALIZED_PREFIX_CACHE = new Map();
const NORMALIZATION_CACHE_LIMIT = 200_000;
const IPV4_TEXT = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/;
const HEX_BYTES = Array.from({ length: OCTET_MASK + 1 }, (_, value) =>
    value.toString(16).padStart(HEX_DIGITS_PER_BYTE, '0')
);

function remember(cache, key, value) {
    if (cache.size >= NORMALIZATION_CACHE_LIMIT) {
        cache.clear();
    }
    cache.set(key, value);
    return value;
}

function parseIpv4Fast(text) {
    const match = IPV4_TEXT.exec(text);
    if (!match) {
        return null;
    }
    const bytes = [];
    for (let index = 1; index <= IP_HOST_BYTE_LEN; index += 1) {
        const octet = Number(match[index]);
        if (octet > OCTET_MASK || (match[index].length > 1 && match[index][0] === '0')) {
            return null;
        }
        bytes.push(octet);
    }
    return bytes;
}

function normalizeIpAddress(value, expectedAfi = null) {
    const text = normalizeText(value, 'IP address');
    const cached = NORMALIZED_ADDRESS_CACHE.get(text);
    const resolved = cached || resolveIpAddress(text);
    if (!cached) {
        remember(NORMALIZED_ADDRESS_CACHE, text, resolved);
    }
    if (expectedAfi === AFI_IPV4 && resolved.family !== 'ipv4') {
        throw new Error(`Expected an IPv4 address, got ${text}`);
    }
    if (expectedAfi === AFI_IPV6 && resolved.family !== 'ipv6') {
        throw new Error(`Expected an IPv6 address, got ${text}`);
    }
    return resolved;
}

function resolveIpAddress(text) {
    const ipv4 = parseIpv4Fast(text);
    if (ipv4) {
        return {
            family: 'ipv4',
            address: ipv4.join('.'),
            addressHex: HEX_BYTES[ipv4[0]] + HEX_BYTES[ipv4[1]] + HEX_BYTES[ipv4[2]] + HEX_BYTES[ipv4[3]]
        };
    }
    let address;
    try {
        address = ipaddr.parse(text);
    } catch (error) {
        throw new Error(`Invalid IP address: ${text}`);
    }
    return {
        family: address.kind(),
        address: address.toString(),
        addressHex: Buffer.from(address.toByteArray()).toString('hex')
    };
}

function networkTextFromHex(family, networkHex) {
    const bytes = Buffer.from(networkHex, 'hex');
    if (family === 'ipv4') {
        return `${bytes[0]}.${bytes[1]}.${bytes[2]}.${bytes[3]}`;
    }
    return ipaddr.fromByteArray(Array.from(bytes)).toString();
}

function normalizeIpPrefix(prefixValue, lengthValue, afi) {
    const cacheKey = `${afi}\u001f${prefixValue}\u001f${lengthValue}`;
    const cached = NORMALIZED_PREFIX_CACHE.get(cacheKey);
    if (cached) {
        return cached;
    }
    return remember(NORMALIZED_PREFIX_CACHE, cacheKey, resolveIpPrefix(prefixValue, lengthValue, afi));
}

function resolveIpPrefix(prefixValue, lengthValue, afi) {
    let prefix = normalizeText(prefixValue, 'NLRI prefix');
    let cidrLength = null;
    const slash = prefix.lastIndexOf('/');
    if (slash !== -1) {
        cidrLength = prefix.slice(slash + 1);
        prefix = prefix.slice(0, slash);
    }

    const parsed = normalizeIpAddress(prefix, afi);
    const maximum = parsed.family === 'ipv4' ? IP_HOST_LEN : IPV6_HOST_LEN;
    const prefixLength = normalizeInteger(firstDefined(lengthValue, cidrLength), 'prefix length', 0, maximum);
    if (
        cidrLength !== null &&
        lengthValue !== undefined &&
        lengthValue !== null &&
        Number(cidrLength) !== prefixLength
    ) {
        throw new Error(`Conflicting prefix lengths: ${cidrLength} and ${lengthValue}`);
    }

    if (parsed.family === 'ipv4') {
        // Preserve the exact canonical bytes/text without allocating two tiny
        // Buffers for every cache miss in a million-prefix table dump.
        const addressBits = Number.parseInt(parsed.addressHex, 16);
        const networkBits = (addressBits & (prefixLength === 0 ? 0 : IPV4_MASK << (IP_HOST_LEN - prefixLength))) >>> 0;
        const first = networkBits >>> (IP_HOST_LEN - OCTET_BITS);
        const second = (networkBits >>> (2 * OCTET_BITS)) & OCTET_MASK;
        const third = (networkBits >>> OCTET_BITS) & OCTET_MASK;
        const fourth = networkBits & OCTET_MASK;
        return {
            family: parsed.family,
            prefixLength,
            networkHex: HEX_BYTES[first] + HEX_BYTES[second] + HEX_BYTES[third] + HEX_BYTES[fourth],
            networkText: `${first}.${second}.${third}.${fourth}`
        };
    }

    const network = Buffer.from(parsed.addressHex, 'hex');
    const wholeBytes = Math.floor(prefixLength / OCTET_BITS);
    const remainingBits = prefixLength % OCTET_BITS;
    if (remainingBits !== 0) {
        network[wholeBytes] &= (OCTET_MASK << (OCTET_BITS - remainingBits)) & OCTET_MASK;
    }
    for (let index = wholeBytes + (remainingBits === 0 ? 0 : 1); index < network.length; index += 1) {
        network[index] = 0;
    }

    const networkHex = network.toString('hex');
    return {
        family: parsed.family,
        prefixLength,
        networkHex,
        // Canonical text of the network address (what the persisted `prefix`
        // column stores), computed once per distinct prefix.
        networkText: networkTextFromHex(parsed.family, networkHex)
    };
}

function normalizeRouteDistinguisher(value) {
    if (Buffer.isBuffer(value) || value instanceof Uint8Array) {
        const bytes = Buffer.from(value);
        if (bytes.length !== BGP_RD_LEN) {
            throw new Error(`Route distinguisher bytes must be exactly ${BGP_RD_LEN} octets`);
        }
        return `raw:${bytes.toString('hex')}`;
    }

    const text = String(firstDefined(value, '0:0')).trim();
    if (RD_HEX.test(text)) {
        return text.toLowerCase();
    }
    const match = /^(.+):(\d+)$/.exec(text);
    if (!match) {
        return text.toLowerCase();
    }

    let administrator = match[1];
    if (administrator.includes('.') && ipaddr.IPv4.isValid(administrator)) {
        administrator = ipaddr.parse(administrator).toString();
    } else if (/^\d+$/.test(administrator)) {
        administrator = BigInt(administrator).toString();
    }
    return `${administrator}:${BigInt(match[2]).toString()}`;
}

function normalizeRawNlri(value) {
    if (Buffer.isBuffer(value) || value instanceof Uint8Array) {
        return Buffer.from(value).toString('hex');
    }
    const text = normalizeText(value, 'raw NLRI')
        .replace(/^0x/i, '')
        .replace(/[\s:-]/g, '');
    if (!/^[0-9a-f]+$/i.test(text) || text.length % HEX_DIGITS_PER_BYTE !== 0) {
        throw new Error('raw NLRI must be an even-length hexadecimal value');
    }
    return text.toLowerCase();
}

function normalizeCanonicalValue(value, stack = new Set()) {
    if (value === undefined || typeof value === 'function' || typeof value === 'symbol') {
        return undefined;
    }
    if (value === null || typeof value === 'string' || typeof value === 'boolean') {
        return value;
    }
    if (typeof value === 'number') {
        if (!Number.isFinite(value)) {
            throw new Error('Canonical identities cannot contain non-finite numbers');
        }
        return Object.is(value, -0) ? 0 : value;
    }
    if (typeof value === 'bigint') {
        return { $bigint: value.toString() };
    }
    if (Buffer.isBuffer(value) || value instanceof Uint8Array) {
        return { $bytes: Buffer.from(value).toString('hex') };
    }
    if (value instanceof Date) {
        return { $date: value.toISOString() };
    }
    if (stack.has(value)) {
        throw new Error('Canonical identities cannot contain circular references');
    }

    stack.add(value);
    let normalized;
    if (Array.isArray(value)) {
        normalized = value.map(item => {
            const result = normalizeCanonicalValue(item, stack);
            return result === undefined ? null : result;
        });
    } else {
        normalized = {};
        Object.keys(value)
            .sort()
            .forEach(key => {
                const result = normalizeCanonicalValue(value[key], stack);
                if (result !== undefined) {
                    normalized[key] = result;
                }
            });
    }
    stack.delete(value);
    return normalized;
}

function canonicalStringify(value) {
    return JSON.stringify(normalizeCanonicalValue(value));
}

const SEP = '\u001f';
const KEY_CACHE = new Map();
const KEY_CACHE_LIMIT = 200_000;

function canonicalNlriString(nlri) {
    switch (nlri.kind) {
        case 'ip-prefix':
            return `ip-prefix${SEP}${nlri.prefix.family}${SEP}${nlri.prefix.networkHex}${SEP}${nlri.prefix.prefixLength}`;
        case 'vpn-prefix':
            return `vpn-prefix${SEP}${nlri.rd}${SEP}${nlri.prefix.family}${SEP}${nlri.prefix.networkHex}${SEP}${nlri.prefix.prefixLength}`;
        case 'qp-prefix':
            return `qp-prefix${SEP}${nlri.prefix.family}${SEP}${nlri.prefix.networkHex}${SEP}${nlri.prefix.prefixLength}${SEP}${nlri.dqpn}${SEP}${nlri.dqpnBits}`;
        case 'raw-nlri':
            return `raw-nlri${SEP}${nlri.routeType === null ? '' : nlri.routeType}${SEP}${nlri.rd === null ? '' : nlri.rd}${SEP}${nlri.rawNlriHex}`;
        default:
            // EVPN and structured NLRI keep the sorted canonical JSON of their
            // parsed semantic fields; those kinds are rare and field sets vary
            // by route type.
            return `${nlri.kind}${SEP}${canonicalStringify(nlri.semantic)}`;
    }
}

// Deterministic canonical string per key domain. Every field that decides
// identity is present in a fixed order; nothing is sorted or JSON-encoded
// on the hot path.
function canonicalIdentityString(domain, identity) {
    if (domain === 'bmp-route') {
        return `bmp-route${SEP}${KEY_SCHEMA_VERSION}${SEP}${identity.afi}${SEP}${identity.safi}${SEP}${identity.pathId}${SEP}${canonicalNlriString(identity.nlri)}`;
    }
    if (domain === 'bmp-rib-scope') {
        const peer = identity.peer;
        return `bmp-rib-scope${SEP}${KEY_SCHEMA_VERSION}${SEP}${identity.sourceKeyHex}${SEP}${identity.scopeKind}${SEP}${
            peer.type === null ? '' : peer.type
        }${SEP}${peer.rd}${SEP}${peer.address === null ? '' : peer.address}${SEP}${peer.asn === null ? '' : peer.asn}${SEP}${
            identity.afi
        }${SEP}${identity.safi}${SEP}${identity.stage}`;
    }
    return `${domain}${SEP}${KEY_SCHEMA_VERSION}${SEP}${canonicalStringify(identity)}`;
}

function buildKey(domain, canonicalIdentity) {
    const canonicalJson = canonicalIdentityString(domain, canonicalIdentity);
    let keyHex = KEY_CACHE.get(canonicalJson);
    if (keyHex === undefined) {
        keyHex = crypto.createHash(KEY_ALGORITHM).update(canonicalJson, 'utf8').digest('hex');
        if (KEY_CACHE.size >= KEY_CACHE_LIMIT) {
            KEY_CACHE.clear();
        }
        KEY_CACHE.set(canonicalJson, keyHex);
    }
    return {
        schemaVersion: KEY_SCHEMA_VERSION,
        algorithm: KEY_ALGORITHM,
        keyHex,
        canonicalIdentity,
        canonicalJson,
        // Buffers are only materialized on demand; the ingest path never needs them.
        get keyBuffer() {
            return Buffer.from(keyHex, 'hex');
        },
        get keyBlob() {
            return Buffer.from(keyHex, 'hex');
        },
        get canonicalBytes() {
            return Buffer.from(canonicalJson, 'utf8');
        }
    };
}

function canonicalizeSourceIdentity(source = {}) {
    const namespace = firstDefined(source.namespace, source.tenantId, source.tenant);
    const collector = firstDefined(source.collectorId, source.collector);
    const stableId = firstDefined(source.stableId, source.sourceId, source.deviceId);
    const routerId = firstDefined(source.routerId, source.sourceRouterId, source.bmpRouterId);
    const sysName = firstDefined(source.sysName, source.systemName);
    const address = firstDefined(source.sourceAddress, source.routerAddress, source.remoteIp, source.address);
    const bgpInstanceName = firstDefined(source.bgpInstanceName);

    let discriminator;
    if (stableId !== undefined) {
        discriminator = { kind: 'stable-id', value: normalizeText(stableId, 'source stable ID') };
    } else if (routerId !== undefined) {
        discriminator = { kind: 'router-id', value: normalizeIpAddress(routerId).addressHex };
    } else if (sysName !== undefined) {
        const normalizedSysName = normalizeText(sysName, 'BMP sysName').replace(/\.$/, '').toLowerCase();
        discriminator = {
            kind: address === undefined ? 'sys-name' : 'sys-name-address',
            value: normalizedSysName,
            ...(address === undefined ? {} : { addressHex: normalizeIpAddress(address).addressHex })
        };
    } else if (address !== undefined) {
        discriminator = { kind: 'source-address', value: normalizeIpAddress(address).addressHex };
    } else {
        throw new Error('A stableId, routerId, sysName, or sourceAddress is required for a BMP source key');
    }

    return {
        namespace: namespace === undefined ? null : normalizeText(namespace, 'source namespace'),
        collector: collector === undefined ? null : normalizeText(collector, 'collector ID'),
        discriminator,
        ...(bgpInstanceName === undefined
            ? {}
            : { bgpInstanceName: normalizeText(bgpInstanceName, 'BGP instance name') })
    };
}

function createSourceKey(source) {
    return buildKey('bmp-source', canonicalizeSourceIdentity(source));
}

function normalizeKeyHex(value, name) {
    const candidate = value && value.keyBuffer ? value.keyBuffer : value && value.keyHex ? value.keyHex : value;
    if (Buffer.isBuffer(candidate) || candidate instanceof Uint8Array) {
        const buffer = Buffer.from(candidate);
        if (buffer.length !== SHA256_BYTES) {
            throw new Error(`${name} must be a ${SHA256_BYTES}-byte SHA-256 value`);
        }
        return buffer.toString('hex');
    }
    const text = String(candidate || '')
        .replace(/^v\d+:/, '')
        .toLowerCase();
    if (!SHA256_HEX.test(text)) {
        throw new Error(`${name} must be a ${SHA256_HEX_DIGITS}-character SHA-256 hex value`);
    }
    return text;
}

function normalizePeerAs(value) {
    if (value === undefined || value === null || value === '') {
        return null;
    }
    const text = String(value).trim();
    if (!/^\d+$/.test(text)) {
        throw new Error('peer AS must be an unsigned integer');
    }
    const asn = BigInt(text);
    if (asn > MAX_PEER_ASN) {
        throw new Error(`peer AS must be at most ${MAX_PEER_ASN}`);
    }
    return asn.toString();
}

function normalizeScopeStage(value, scopeKind) {
    if (value === undefined || value === null || value === '') {
        if (scopeKind === 'loc-rib') {
            return 'loc-rib';
        }
        throw new Error('RIB stage/ribType is required for a BMP scope key');
    }
    if (typeof value === 'number' || /^\d+$/.test(String(value))) {
        return normalizeInteger(value, 'RIB type', 0, MAX_RIB_TYPE);
    }
    return normalizeText(value, 'RIB stage')
        .toLowerCase()
        .replace(/[\s_]+/g, '-');
}

function canonicalizeScopeIdentity(scope = {}) {
    let sourceKeyHex;
    if (scope.sourceKey !== undefined && scope.sourceKey !== null) {
        sourceKeyHex = normalizeKeyHex(scope.sourceKey, 'source key');
    } else {
        const source = scope.source || {
            namespace: scope.namespace,
            tenantId: scope.tenantId,
            collectorId: scope.collectorId,
            stableId: scope.sourceStableId || scope.sourceId,
            routerId: scope.sourceRouterId,
            sysName: scope.sysName,
            sourceAddress: scope.sourceAddress || scope.remoteIp
        };
        sourceKeyHex = createSourceKey(source).keyHex;
    }

    const peer = scope.peer || {};
    const peerType = firstDefined(peer.type, scope.peerType, scope.sessionType, scope.instanceType);
    const peerRd = firstDefined(
        peer.rdRaw,
        scope.peerRdRaw,
        scope.sessionRdRaw,
        scope.instanceRdRaw,
        peer.rd,
        scope.peerRd,
        scope.sessionRd,
        scope.instanceRd,
        '0:0'
    );
    const peerAddress = firstDefined(peer.address, scope.peerAddress, scope.sessionIp, scope.instanceIp);
    const peerAs = firstDefined(peer.asn, peer.as, scope.peerAs, scope.sessionAs, scope.instanceAs);
    const rawKind = firstDefined(scope.scopeKind, scope.kind);
    const scopeKind = rawKind
        ? normalizeText(rawKind, 'scope kind')
              .toLowerCase()
              .replace(/[\s_]+/g, '-')
        : Number(peerType) === BMP_PEER_TYPE.LOCAL_RIB
          ? 'loc-rib'
          : 'peer';

    return {
        sourceKeyHex,
        scopeKind,
        peer: {
            type:
                peerType === undefined
                    ? null
                    : /^\d+$/.test(String(peerType))
                      ? Number(peerType)
                      : normalizeText(peerType, 'peer type').toLowerCase(),
            rd: normalizeRouteDistinguisher(peerRd),
            address: peerAddress === undefined ? null : normalizeIpAddress(peerAddress).addressHex,
            asn: normalizePeerAs(peerAs)
        },
        afi: normalizeAfi(firstDefined(scope.afi, peer.afi)),
        safi: normalizeSafi(firstDefined(scope.safi, peer.safi)),
        stage: normalizeScopeStage(firstDefined(scope.stage, scope.ribStage, scope.ribType), scopeKind)
    };
}

function createScopeKey(scope) {
    return buildKey('bmp-rib-scope', canonicalizeScopeIdentity(scope));
}

function sanitizeComplexNlri(value, fieldName = null) {
    if (fieldName && NON_NLRI_FIELDS.has(fieldName)) {
        return undefined;
    }
    if (value === undefined || typeof value === 'function') {
        return undefined;
    }
    if (value === null || typeof value !== 'object') {
        if (typeof value === 'string' && fieldName && NORMALIZED_IP_FIELDS.has(fieldName)) {
            try {
                return normalizeIpAddress(value).addressHex;
            } catch (error) {
                return value.trim().toLowerCase();
            }
        }
        if (typeof value === 'string' && fieldName === 'rd') {
            return normalizeRouteDistinguisher(value);
        }
        if (typeof value === 'string' && fieldName === 'macAddress') {
            return value.replace(/[-.]/g, ':').toLowerCase();
        }
        return value;
    }
    if (Buffer.isBuffer(value) || value instanceof Uint8Array) {
        return Buffer.from(value);
    }
    if (Array.isArray(value)) {
        return value.map(item => sanitizeComplexNlri(item)).filter(item => item !== undefined);
    }

    const result = {};
    Object.keys(value)
        .sort()
        .forEach(key => {
            const child = sanitizeComplexNlri(value[key], key);
            if (child !== undefined) {
                result[key] = child;
            }
        });
    return result;
}

function resolveRouteInput(input = {}) {
    const route = input.route || input;
    const nlri = input.nlri || input.nlriDetail || route.nlriDetail || route;
    return {
        route,
        nlri,
        afi: normalizeAfi(firstDefined(input.afi, route.afi, nlri.afi)),
        safi: normalizeSafi(firstDefined(input.safi, route.safi, nlri.safi)),
        pathId: normalizePathId(firstDefined(input.pathId, route.pathId, nlri.pathId, 0))
    };
}

function canonicalizeEvpnIdentity(nlri, route) {
    const routeType = Number(firstDefined(nlri.routeType, route.routeType));
    const rd = firstDefined(nlri.rdRaw, route.rdRaw, nlri.rd, route.rd, '0:0');
    const base = { routeType, rd, ethernetTagId: nlri.ethernetTagId };
    let fields;
    switch (routeType) {
        case EVPN.AUTO_DISCOVERY:
            fields = { ...base, esi: nlri.esi };
            break;
        case EVPN.MAC_IP:
            fields = {
                ...base,
                macLength: nlri.macLength,
                macAddress: nlri.macAddress,
                ipLength: nlri.ipLength,
                ipAddress: nlri.ipAddress
            };
            break;
        case EVPN.INCLUSIVE_MULTICAST:
            fields = { ...base, ipLength: nlri.ipLength, originatingRouterIp: nlri.originatingRouterIp };
            break;
        case EVPN.ETHERNET_SEGMENT:
            fields = {
                routeType,
                rd,
                esi: nlri.esi,
                ipLength: nlri.ipLength,
                originatingRouterIp: nlri.originatingRouterIp
            };
            break;
        case EVPN.IP_PREFIX: {
            const prefixLength = firstDefined(nlri.prefixLength, nlri.length, route.mask);
            const ipPrefix = firstDefined(nlri.ipPrefix, route.ip);
            const prefixAfi = String(ipPrefix).includes(':') ? AFI_IPV6 : AFI_IPV4;
            const prefix = normalizeIpPrefix(ipPrefix, prefixLength, prefixAfi);
            fields = { ...base, prefixLength: prefix.prefixLength, ipPrefix: prefix.networkText };
            break;
        }
        default: {
            // Other EVPN extensions retain their current structural identity.
            const semantic = sanitizeComplexNlri(nlri);
            delete semantic.rawNlri;
            return semantic;
        }
    }
    // The route type determines its key fields. ESI is a key for RT1/RT4,
    // but not RT2/RT5; labels, GW and encoded/display lengths are path data.
    return sanitizeComplexNlri(fields);
}

function canonicalizeNlriIdentity(input = {}) {
    const { route, nlri, afi, safi } = resolveRouteInput(input);
    const prefixValue = firstDefined(nlri.ipPrefix, nlri.prefix, route.ip, route.prefix);
    const prefixLength = firstDefined(nlri.prefixLength, nlri.length, route.mask, route.length);

    if (
        (afi === AFI_IPV4 || afi === AFI_IPV6) &&
        (safi === SAFI_UNICAST ||
            safi === SAFI_MULTICAST ||
            safi === SAFI_LABEL_UNICAST ||
            safi === SAFI_UNREACHABILITY ||
            safi === SAFI_VPN)
    ) {
        const identity = {
            kind: safi === SAFI_VPN ? 'vpn-prefix' : 'ip-prefix',
            prefix: normalizeIpPrefix(prefixValue, prefixLength, afi)
        };
        if (safi === SAFI_VPN) {
            identity.rd = normalizeRouteDistinguisher(firstDefined(nlri.rdRaw, route.rdRaw, nlri.rd, route.rd, '0:0'));
        }
        return identity;
    }

    if ((afi === AFI_IPV4 || afi === AFI_IPV6) && safi === SAFI_QP) {
        const dqpn = firstDefined(nlri.dqpn, route.dqpn);
        const dqpnBits = firstDefined(nlri.dqpnBits, route.dqpnBits);
        const hasDqpn = dqpn !== undefined;
        const hasDqpnBits = dqpnBits !== undefined;
        if (hasDqpn !== hasDqpnBits) throw new Error('QP DQPN and its bit length must both be present or absent');
        return {
            kind: 'qp-prefix',
            prefix: normalizeIpPrefix(prefixValue, prefixLength, afi),
            // A prefix-only QP NLRI has no DQPN TLV. Its null/null domain is
            // distinct from an explicitly encoded zero-value/zero-bit DQPN.
            dqpn: hasDqpn ? normalizeInteger(dqpn, 'DQPN', 0, Number.MAX_SAFE_INTEGER) : null,
            dqpnBits: hasDqpn ? normalizeInteger(dqpnBits, 'DQPN bits', 0, MAX_DQPN_BITS) : null
        };
    }

    const routeType = firstDefined(nlri.routeType, nlri.nlriType, route.routeType, route.nlriType);
    const rawNlri = firstDefined(nlri.rawNlri, route.rawNlri);

    if (afi === AFI_L2VPN && safi === SAFI_EVPN) {
        const semantic = canonicalizeEvpnIdentity(nlri, route);
        // Parsed EVPN fields are authoritative. Labels are deliberately absent because
        // a label/VNI change is a path change for the same business route identity.
        if (Object.keys(semantic).length > 0) {
            return { kind: 'evpn', semantic };
        }
    }

    if (
        rawNlri !== undefined &&
        (safi === SAFI_FLOW_SPEC || safi === SAFI_BGP_LS || safi === SAFI_BGP_LS_VPN || afi === AFI_BGP_LS)
    ) {
        return {
            kind: 'raw-nlri',
            routeType: routeType === undefined ? null : routeType,
            rd:
                safi === SAFI_BGP_LS_VPN
                    ? normalizeRouteDistinguisher(firstDefined(nlri.rdRaw, route.rdRaw, nlri.rd, route.rd, '0:0'))
                    : null,
            rawNlriHex: normalizeRawNlri(rawNlri)
        };
    }

    if (rawNlri !== undefined) {
        return {
            kind: 'raw-nlri',
            routeType: routeType === undefined ? null : routeType,
            rd:
                firstDefined(nlri.rdRaw, route.rdRaw, nlri.rd, route.rd) === undefined
                    ? null
                    : normalizeRouteDistinguisher(firstDefined(nlri.rdRaw, route.rdRaw, nlri.rd, route.rd)),
            rawNlriHex: normalizeRawNlri(rawNlri)
        };
    }

    const semantic = sanitizeComplexNlri(nlri);
    if (!semantic || Object.keys(semantic).length === 0) {
        throw new Error(`No canonical NLRI identity is available for AFI ${afi}, SAFI ${safi}`);
    }
    // Match the installed route's default RD when MP_UNREACH carries the raw parsed NLRI.
    semantic.rd = normalizeRouteDistinguisher(firstDefined(nlri.rd, route.rd));
    return { kind: 'structured-nlri', semantic };
}

function canonicalizeRouteIdentity(input = {}) {
    const resolved = resolveRouteInput(input);
    return {
        afi: resolved.afi,
        safi: resolved.safi,
        pathId: resolved.pathId,
        nlri: canonicalizeNlriIdentity(input)
    };
}

// Public route lookup keys carry the complete NLRI identity, not its display
// prefix. The persistence builder can reuse its already canonicalized identity
// here without a second normalization or hash on the ordinary IP hot path.
function formatRouteLookupKey(canonicalIdentity, { rd, rdRaw } = {}, canonicalRouteString = null) {
    const { afi, safi, pathId, nlri } = canonicalIdentity;
    const rdIdentity = firstDefined(nlri.rd, nlri.semantic?.rd, rdRaw, rd, '0:0');
    const base = `${pathId}|${rdIdentity}|`;
    if (nlri.kind === 'ip-prefix' || nlri.kind === 'vpn-prefix') {
        return `${base}${nlri.prefix.networkText}|${nlri.prefix.prefixLength}`;
    }
    if (nlri.kind === 'qp-prefix') {
        const dqpn = nlri.dqpn === null ? 'absent' : `${nlri.dqpn}/${nlri.dqpnBits}`;
        return `${base}qp:${afi}:${nlri.prefix.networkText}/${nlri.prefix.prefixLength};dqpn=${dqpn}`;
    }
    // EVPN/structured identities already serialized their semantic fields in
    // createRouteKey(). JSON escapes control characters, so the last literal
    // SEP is the boundary before that complete canonical semantic JSON.
    let completeNlri;
    if (
        (nlri.kind === 'evpn' || nlri.kind === 'structured-nlri') &&
        typeof canonicalRouteString === 'string' &&
        canonicalRouteString.includes(SEP)
    ) {
        const semanticJson = canonicalRouteString.slice(canonicalRouteString.lastIndexOf(SEP) + 1);
        completeNlri = `{"kind":"${nlri.kind}","semantic":${semanticJson}}`;
    } else {
        completeNlri = canonicalStringify(nlri);
    }
    // JSON escaping preserves the full identity while keeping embedded pipes
    // from being mistaken for top-level lookup-key separators.
    completeNlri = completeNlri.replace(/\|/g, '\\u007c');
    return `${base}${afi}:${safi}:${nlri.kind}:${completeNlri}`;
}

function createRouteKey(input) {
    return buildKey('bmp-route', canonicalizeRouteIdentity(input));
}

function createScopedRouteIdentity(input = {}) {
    const scopeKey = createScopeKey(input.scope || input);
    const routeKey = createRouteKey(input.route || input);
    return {
        schemaVersion: KEY_SCHEMA_VERSION,
        scopeKey,
        routeKey,
        primaryKey: {
            scopeKeyHex: scopeKey.keyHex,
            routeKeyHex: routeKey.keyHex
        }
    };
}

function verifyCanonicalKey(key, canonicalBytes) {
    const expected = Buffer.from(normalizeKeyHex(key, 'key'), 'hex');
    const actual = crypto.createHash(KEY_ALGORITHM).update(Buffer.from(canonicalBytes)).digest();
    return crypto.timingSafeEqual(expected, actual);
}

module.exports = {
    KEY_SCHEMA_VERSION,
    KEY_ALGORITHM,
    canonicalStringify,
    normalizeIpPrefix,
    normalizeRouteDistinguisher,
    canonicalizeSourceIdentity,
    canonicalizeScopeIdentity,
    canonicalizeNlriIdentity,
    canonicalizeRouteIdentity,
    formatRouteLookupKey,
    createSourceKey,
    createScopeKey,
    createRouteKey,
    createScopedRouteIdentity,
    verifyCanonicalKey
};
