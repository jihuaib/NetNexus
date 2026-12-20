const crypto = require('crypto');
const fs = require('fs');
const path = require('path');
const Database = require('better-sqlite3');
const ipaddr = require('ipaddr.js');
const BgpConst = require('../../const/bgpConst');
const { getAfiAndSafi } = require('../../utils/bgp/bgpUtils');
const { normalizeMdtRoute, makeMdtRouteKey } = require('../../utils/bgp/addressFamily/mdt');
const { assertNoAddPath, normalizeReporters } = require('../../../shared/bgpUnreachability.js');
const BgpRoute = require('./bgpRoute');
const { canonicalizeAttr, freezeCanonicalAttr, isImmutableCanonicalAttr } = require('./bgpPathAttrStore');
const { resetDatabaseIfVersionChanged } = require('./bgpDatabaseVersionCheck');
const {
    normalizeVpnRoute,
    normalizeEvpnRoute,
    makeVpnRouteKey,
    makeEvpnRouteKey
} = require('../../utils/bgp/simulator/bgpVpnEvpn');

const { BGP_LS_EXTRA_NLRI_FIELDS } = require('../../utils/bgp/addressFamily/bgpLs');
const { makeBgpLsRouteKey } = require('../../utils/bgp/simulator/bgpLs');
const { makeSrPolicyRouteKey, normalizeSrPolicyNlri } = require('../../utils/bgp/simulator/bgpSrPolicy');

const { AFI_IPV4, AFI_IPV6 } = BgpConst.BGP_AFI_TYPE;
const MVPN = BgpConst.BGP_MVPN_ROUTE_TYPE;
const MVPN_WITH_SOURCE_AS = [MVPN.INTER_AS_I_PMSI_AD, MVPN.SHARED_TREE_JOIN, MVPN.SOURCE_TREE_JOIN];
const MVPN_WITH_SOURCE_AND_GROUP = [
    MVPN.S_PMSI_AD,
    MVPN.SOURCE_ACTIVE_AD,
    MVPN.SHARED_TREE_JOIN,
    MVPN.SOURCE_TREE_JOIN
];
const MVPN_WITH_ORIGINATOR = [MVPN.INTRA_AS_I_PMSI_AD, MVPN.S_PMSI_AD, MVPN.LEAF_AD];
const MAX_MVPN_NLRI_BYTES = 255;
const HEX_CHARS_PER_BYTE = 2;
const OCTET_BITS = 8;
const OCTET_MASK = 0xff;
const MAX_UINT16 = 0xffff;
const MAX_UINT32 = 0xffffffff;
const MAX_DQPN = 0xffffff;
const NON_PREFIX_LENGTH = -1;

const SCHEMA_VERSION = 7;
const SQLITE_BUSY_TIMEOUT_MS = 5000;
const WAL_AUTOCHECKPOINT_PAGES = 2000;
const ATTRIBUTE_LOOKUP_BATCH_SIZE = 500;
const MAX_ORPHAN_BATCH_SIZE = 20000;
const DEFAULT_ORPHAN_SWEEP_SIZE = 2000;
const EXTRA_NLRI_FIELDS = [
    'esi',
    'ethernetTagId',
    'macAddress',
    'ipAddress',
    'gatewayIp',
    'encapsulationType',
    'esImportRt',
    'label2',
    'vni',
    'vni2',
    'distinguisher',
    'color',
    'endpoint'
];
const DEFAULT_PAGE_SIZE = 25;
const MAX_PAGE_SIZE = 10000;
const DEFAULT_ITERATION_BATCH_SIZE = 2000;
const MAX_ITERATION_BATCH_SIZE = 10000;
const immutableAttributeJson = new WeakMap();
const WITHDRAWAL_ATTRIBUTES = Object.freeze([
    freezeCanonicalAttr({}),
    freezeCanonicalAttr({ attributePolicy: 'configured', configuredAttributes: [], pathAttributes: [] })
]);
const ATTRIBUTE_FIELDS = [
    'nextHop',
    'origin',
    'asPath',
    'med',
    'localPref',
    'communities',
    'extendedCommunities',
    'customAttr',
    'rt',
    'srv6Sid',
    'srv6EndpointBehavior',
    'srv6SidStructure',
    'srv6Services',
    'attributePolicy',
    'configuredAttributes',
    'pathAttributes',
    'bgpLs',
    'mrtMpNextHopBytes'
];

const ROUTE_TABLE_FAMILY_NAMES = Object.freeze([
    'IPV4_UNC',
    'IPV6_UNC',
    'L2VPN_EVPN',
    'VPNV4',
    'VPNV6',
    'IPV4_MDT',
    'IPV4_MVPN',
    'IPV6_MVPN',
    'IPV4_QP',
    'IPV6_QP',
    'IPV4_FLOWSPEC',
    'IPV6_FLOWSPEC',
    'IPV4_LABEL_UNICAST',
    'IPV6_LABEL_UNICAST',
    'LINK_STATE',
    'LINK_STATE_VPN',
    'IPV4_MULTICAST',
    'IPV6_MULTICAST',
    'IPV6_SR_POLICY',
    'IPV4_SR_POLICY',
    'IPV4_UNREACHABILITY',
    'IPV6_UNREACHABILITY'
]);
const ROUTE_TABLE_DEFINITIONS = Object.freeze(
    ROUTE_TABLE_FAMILY_NAMES.map(name => {
        const addressFamily = BgpConst.BGP_ADDR_FAMILY[name];
        const { afi, safi } = getAfiAndSafi(addressFamily);
        if (!Number.isInteger(afi) || !Number.isInteger(safi)) {
            throw new Error(`BGP address family ${name} does not have a valid AFI/SAFI mapping`);
        }
        return Object.freeze({
            name,
            addressFamily,
            afi,
            safi,
            key: `${afi}|${safi}`,
            tableName: `bgp_routes_${name.toLowerCase()}`
        });
    })
);
const ROUTE_TABLE_BY_FAMILY_KEY = new Map(ROUTE_TABLE_DEFINITIONS.map(definition => [definition.key, definition]));
const ADDITIVE_V7_TABLE_NAMES = ROUTE_TABLE_DEFINITIONS.filter(def =>
    [
        BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY,
        BgpConst.BGP_SAFI_TYPE.SAFI_MDT,
        BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY
    ].includes(def.safi)
).map(def => def.tableName);
const ROUTE_TABLE_NAMES = new Set(ROUTE_TABLE_DEFINITIONS.map(definition => definition.tableName));

function parseInstanceFamily(instanceKey) {
    const parts = normalizeInstanceKey(instanceKey).split('|');
    if (parts.length < 3) {
        throw new Error(`BGP route SQLite instanceKey ${instanceKey} must end with AFI|SAFI`);
    }
    const afiText = parts[parts.length - 2];
    const safiText = parts[parts.length - 1];
    if (!/^\d+$/.test(afiText) || !/^\d+$/.test(safiText)) {
        throw new Error(`BGP route SQLite instanceKey ${instanceKey} must end with numeric AFI|SAFI`);
    }
    const afi = Number(afiText);
    const safi = Number(safiText);
    const definition = ROUTE_TABLE_BY_FAMILY_KEY.get(`${afi}|${safi}`);
    if (!definition) {
        throw new Error(`BGP route SQLite does not support AFI ${afi} SAFI ${safi}`);
    }
    return definition;
}

function routeTableSchemaSql(tableName) {
    if (!ROUTE_TABLE_NAMES.has(tableName)) {
        throw new Error(`Invalid BGP route SQLite table name: ${tableName}`);
    }
    return `
        CREATE TABLE ${tableName} (
            route_id INTEGER PRIMARY KEY,
            instance_id INTEGER NOT NULL,
            route_key TEXT NOT NULL,
            prefix TEXT,
            prefix_length INTEGER,
            rd TEXT,
            path_id INTEGER NOT NULL DEFAULT 0,
            route_type INTEGER,
            originating_router_ip TEXT,
            source_ip TEXT,
            group_ip TEXT,
            source_as INTEGER,
            dqpn INTEGER,
            label INTEGER,
            nlri_encoding TEXT,
            mp_next_hop TEXT,
            nlri_json TEXT,
            attr_id INTEGER NOT NULL,
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL,
            UNIQUE(instance_id, route_key),
            FOREIGN KEY (instance_id) REFERENCES bgp_route_instances(instance_id) ON DELETE CASCADE,
            FOREIGN KEY (attr_id) REFERENCES bgp_route_attributes(attr_id)
        );

        CREATE INDEX idx_${tableName}_instance_order
            ON ${tableName}(instance_id, route_id);
        CREATE INDEX idx_${tableName}_instance_prefix
            ON ${tableName}(instance_id, prefix, prefix_length, path_id, route_id);
        CREATE INDEX idx_${tableName}_instance_unicast_best
            ON ${tableName}(instance_id, rd, prefix, prefix_length, path_id, route_id);
        CREATE INDEX idx_${tableName}_instance_attr
            ON ${tableName}(instance_id, attr_id, route_id);
        CREATE INDEX idx_${tableName}_attr
            ON ${tableName}(attr_id);
        CREATE INDEX idx_${tableName}_instance_type
            ON ${tableName}(instance_id, route_type, route_id);
    `;
}

function positiveInteger(value, fallback, maximum = Number.MAX_SAFE_INTEGER) {
    const number = Number(value);
    if (!Number.isInteger(number) || number < 1) {
        return fallback;
    }
    return Math.min(number, maximum);
}

function nullableInteger(value) {
    if (value === undefined || value === null || value === '') {
        return null;
    }
    const number = Number(value);
    return Number.isInteger(number) ? number : null;
}

function nullableString(value) {
    return value === undefined || value === null || value === '' ? null : String(value);
}

function parseJson(value, fallback = null) {
    if (!value) {
        return fallback;
    }
    try {
        return JSON.parse(value);
    } catch (_error) {
        return fallback;
    }
}

function normalizeInstanceKey(value) {
    const instanceKey = String(value ?? '').trim();
    if (!instanceKey) {
        throw new Error('BGP route SQLite instanceKey is required');
    }
    return instanceKey;
}

function makeMvpnRouteKey(route) {
    return BgpRoute.makeMvpnKey(route);
}

function deriveRouteKey(route, definition) {
    if (route?.routeKey !== undefined && route?.routeKey !== null && route.routeKey !== '') {
        return String(route.routeKey);
    }
    if (definition?.afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS) return makeBgpLsRouteKey(route);
    if (definition?.safi === BgpConst.BGP_SAFI_TYPE.SAFI_MDT) return makeMdtRouteKey(route);
    if (definition?.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY)
        return BgpRoute.makeKey(route.ip ?? route.prefix, route.mask ?? route.prefixLength ?? route.length);
    if (definition?.safi === BgpConst.BGP_SAFI_TYPE.SAFI_MULTICAST) return BgpRoute.makeKey(route.ip, route.mask);
    if (definition?.safi === BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY) return makeSrPolicyRouteKey(route, definition.afi);
    if (definition?.safi === BgpConst.BGP_SAFI_TYPE.SAFI_EVPN) return makeEvpnRouteKey(route);
    if (definition?.safi === BgpConst.BGP_SAFI_TYPE.SAFI_VPN) return makeVpnRouteKey(route, definition.afi);
    if (route?.dqpn !== undefined && route?.dqpn !== null && route?.dqpn !== '') {
        return BgpRoute.makeQpKey(route.dqpn, route.ip, route.mask);
    }
    if (route?.routeType !== undefined && route?.routeType !== null && route?.routeType !== '') {
        return makeMvpnRouteKey(route);
    }
    if (route?.label !== undefined && route?.label !== null && route?.label !== '') {
        return BgpRoute.makeLabelUnicastKey(route.pathId, route.ip, route.mask);
    }
    if (
        (route?.rd !== undefined && route?.rd !== null && route?.rd !== '') ||
        (route?.pathId !== undefined && route?.pathId !== null && route?.pathId !== '')
    ) {
        return BgpRoute.makeUnicastKey(route.pathId, route.rd, route.ip, route.mask);
    }
    if (route?.ip !== undefined && route?.mask !== undefined) {
        return BgpRoute.makeKey(route.ip, route.mask);
    }
    throw new Error('BGP route SQLite routeKey is required for a route without a derivable NLRI key');
}

function extractInlineAttribute(route) {
    const attr = {};
    ATTRIBUTE_FIELDS.forEach(field => {
        if (Object.prototype.hasOwnProperty.call(route || {}, field)) {
            attr[field] = route[field];
        }
    });
    return attr;
}

function canonicalAttributeJson(attr) {
    if (isImmutableCanonicalAttr(attr)) {
        let serialized = immutableAttributeJson.get(attr);
        if (serialized === undefined) {
            serialized = JSON.stringify(attr);
            immutableAttributeJson.set(attr, serialized);
        }
        return serialized;
    }
    return JSON.stringify(canonicalizeAttr(attr || {}));
}

function extraNlriJson(route) {
    const extras = {};
    const fields = route.rawNlri && route.vpn !== undefined ? BGP_LS_EXTRA_NLRI_FIELDS : EXTRA_NLRI_FIELDS;
    fields.forEach(field => {
        if (Object.prototype.hasOwnProperty.call(route, field) && route[field] !== undefined)
            extras[field] = route[field];
    });
    return Object.keys(extras).length ? JSON.stringify(extras) : null;
}

function routeWithExtras(route) {
    return {
        ...parseJson(route.nlriJson, {}),
        ...route,
        ip: route.ip ?? route.prefix,
        mask: route.mask ?? route.prefixLength
    };
}

function attributeHash(canonicalJson) {
    return crypto.createHash('sha256').update(canonicalJson).digest();
}

function normalizeRouteInput(input, options = {}) {
    const wrapper = input && input.route && typeof input.route === 'object' ? input : null;
    const route = wrapper ? wrapper.route : input;
    if (!route || typeof route !== 'object') {
        throw new Error('BGP route SQLite upsert requires a route object');
    }

    const explicitRouteKey =
        options.routeKey ?? wrapper?.routeKey ?? (route.routeKey === undefined ? null : route.routeKey);
    const routeKey =
        explicitRouteKey === null || explicitRouteKey === undefined || explicitRouteKey === ''
            ? deriveRouteKey(route, options.definition)
            : String(explicitRouteKey);
    let attr = options.attr ?? wrapper?.attr ?? wrapper?.routeAttr ?? route.routeAttr;
    if (attr === undefined && typeof route.bgpInstance?.getRouteAttr === 'function') {
        attr = route.bgpInstance.getRouteAttr(route);
    }
    if (attr === undefined) {
        attr = extractInlineAttribute(route);
    }

    const unreachability = options.definition?.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY;
    if (unreachability) assertNoAddPath(route);
    return {
        routeKey,
        prefix: nullableString(route.ip ?? route.prefix),
        prefixLength: nullableInteger(route.mask ?? route.prefixLength ?? route.length),
        rd: unreachability ? null : nullableString(route.rd),
        pathId: nullableInteger(route.pathId) ?? BgpRoute.DEFAULT_PATH_ID,
        routeType: nullableInteger(route.routeType),
        originatingRouterIp: nullableString(route.originatingRouterIp),
        sourceIp: nullableString(route.sourceIp),
        groupIp: nullableString(route.groupIp),
        sourceAs: nullableInteger(route.sourceAs),
        leafRouteKey: nullableString(route.leafRouteKey) ?? BgpRoute.parseMvpnLeafRouteKey(routeKey),
        dqpn: nullableInteger(route.dqpn),
        label: nullableInteger(route.label),
        nlriEncoding: route.nlriEncoding === undefined ? null : BgpRoute.normalizeNlriEncoding(route.nlriEncoding),
        mpNextHop: route.mpNextHop === undefined ? null : BgpRoute.normalizeMpNextHop(route.mpNextHop),
        nlriJson:
            unreachability && route.reporters !== undefined
                ? JSON.stringify({ reporters: normalizeReporters(route.reporters) })
                : extraNlriJson(route),
        attr
    };
}

function getDeleteRouteKey(value, definition) {
    if (typeof value === 'string' || typeof value === 'number') {
        const key = String(value);
        if (key) {
            return key;
        }
    }
    if (value && typeof value === 'object') {
        if (value.routeKey !== undefined && value.routeKey !== null && value.routeKey !== '') {
            return String(value.routeKey);
        }
        return deriveRouteKey(value.route || value, definition);
    }
    throw new Error('BGP route SQLite delete requires a route key');
}

function normalizeRouteGroupId(value) {
    const groupId = String(value ?? '').trim();
    if (!groupId) throw new Error('BGP route groupId is required');
    return groupId;
}

function canonicalRouteRd(value) {
    const text = String(
        value === undefined || value === null || value === '' ? BgpRoute.DEFAULT_PUBLIC_RD : value
    ).trim();
    const parts = text.split(':');
    if (parts.length !== 2 || !/^\d+$/.test(parts[1])) throw new Error('BGP route group RD is invalid');
    const assigned = Number(parts[1]);
    if (!Number.isSafeInteger(assigned)) throw new Error('BGP route group RD is invalid');
    if (/^(\d{1,3}\.){3}\d{1,3}$/.test(parts[0])) {
        const bytes = parts[0].split('.').map(Number);
        if (bytes.some(byte => byte > OCTET_MASK) || assigned > MAX_UINT16)
            throw new Error('BGP route group RD is invalid');
        return `${bytes.join('.')}:${assigned}`;
    }
    if (!/^\d+$/.test(parts[0])) throw new Error('BGP route group RD is invalid');
    const administrator = Number(parts[0]);
    if (
        !Number.isSafeInteger(administrator) ||
        administrator > MAX_UINT32 ||
        assigned > (administrator > MAX_UINT16 ? MAX_UINT16 : MAX_UINT32)
    ) {
        throw new Error('BGP route group RD is invalid');
    }
    return `${administrator}:${assigned}`;
}

function canonicalRoutePrefix(prefix, prefixLength, afi) {
    if (
        prefix === undefined ||
        prefix === null ||
        prefix === '' ||
        prefixLength === undefined ||
        prefixLength === null ||
        prefixLength === ''
    ) {
        throw new Error('BGP route group requires a valid prefix and mask');
    }
    const mask = Number(prefixLength);
    if (
        !Number.isInteger(mask) ||
        mask < 0 ||
        mask > (Number(afi) === AFI_IPV4 ? BgpConst.IP_HOST_LEN : BgpConst.IPV6_HOST_LEN)
    ) {
        throw new Error('BGP route group mask is invalid');
    }
    let address;
    try {
        let addressText = String(prefix);
        if (Number(afi) === AFI_IPV4) {
            if (!/^(\d{1,3}\.){3}\d{1,3}$/.test(addressText)) throw new Error('invalid IPv4 prefix');
            const bytes = addressText.split('.').map(Number);
            if (bytes.some(byte => byte > OCTET_MASK)) throw new Error('invalid IPv4 prefix');
            addressText = bytes.join('.');
        }
        address = ipaddr.parse(addressText);
        if (
            (Number(afi) === AFI_IPV4 && address.kind() !== 'ipv4') ||
            (Number(afi) === AFI_IPV6 && address.kind() !== 'ipv6')
        ) {
            throw new Error('address family mismatch');
        }
    } catch (_error) {
        throw new Error('BGP route group prefix is invalid');
    }
    const bytes = address.toByteArray().map((byte, index) => {
        const bits = Math.max(0, Math.min(OCTET_BITS, mask - index * OCTET_BITS));
        return byte & (bits === 0 ? 0 : (OCTET_MASK << (OCTET_BITS - bits)) & OCTET_MASK);
    });
    return { prefix: ipaddr.fromByteArray(bytes).toString(), prefixLength: mask };
}

function canonicalRouteIp(value, afi, fieldName) {
    try {
        let text = String(value ?? '');
        if (Number(afi) === AFI_IPV4) {
            if (!/^(\d{1,3}\.){3}\d{1,3}$/.test(text)) throw new Error('invalid IPv4');
            const bytes = text.split('.').map(Number);
            if (bytes.some(byte => byte > OCTET_MASK)) throw new Error('invalid IPv4');
            text = bytes.join('.');
        }
        const address = ipaddr.parse(text);
        if (address.kind() !== (Number(afi) === AFI_IPV4 ? 'ipv4' : 'ipv6')) throw new Error('address family mismatch');
        return address.toString();
    } catch (_error) {
        throw new Error(`BGP route group ${fieldName} is invalid`);
    }
}

function normalizeManagedMvpnRoute(route, rawRoute, definition) {
    const routeType = Number(rawRoute.routeType);
    if (!Number.isInteger(routeType) || routeType < MVPN.INTRA_AS_I_PMSI_AD || routeType > MVPN.SOURCE_TREE_JOIN)
        throw new Error('BGP route group MVPN route type is invalid');
    route.routeType = routeType;
    route.prefix = null;
    route.prefixLength = null;
    route.sourceAs = null;
    route.sourceIp = null;
    route.groupIp = null;
    route.originatingRouterIp = null;
    route.leafRouteKey = null;
    const originAfi =
        definition.afi === AFI_IPV6 && String(rawRoute.originatingRouterIp).includes(':') ? AFI_IPV6 : AFI_IPV4;
    if (routeType === MVPN.LEAF_AD && rawRoute.leafRouteKey) {
        const leafRouteKey = String(rawRoute.leafRouteKey).replace(/\s+/g, '').toLowerCase();
        if (
            !/^(?:[0-9a-f]{2})+$/.test(leafRouteKey) ||
            leafRouteKey.length / HEX_CHARS_PER_BYTE +
                (originAfi === AFI_IPV6 ? BgpConst.IPV6_HOST_BYTE_LEN : BgpConst.IP_HOST_BYTE_LEN) >
                MAX_MVPN_NLRI_BYTES
        )
            throw new Error('BGP route group MVPN Leaf route key is invalid');
        route.leafRouteKey = leafRouteKey;
        route.rd = null;
    } else {
        route.rd = canonicalRouteRd(rawRoute.rd);
    }
    if (MVPN_WITH_SOURCE_AS.includes(routeType)) {
        const sourceAs = Number(rawRoute.sourceAs);
        if (
            rawRoute.sourceAs === undefined ||
            rawRoute.sourceAs === null ||
            rawRoute.sourceAs === '' ||
            !Number.isInteger(sourceAs) ||
            sourceAs < 0 ||
            sourceAs > MAX_UINT32
        )
            throw new Error('BGP route group MVPN source AS is invalid');
        route.sourceAs = sourceAs;
    }
    if (MVPN_WITH_SOURCE_AND_GROUP.includes(routeType)) {
        route.sourceIp = canonicalRouteIp(rawRoute.sourceIp, definition.afi, 'source IP');
        route.groupIp = canonicalRouteIp(rawRoute.groupIp, definition.afi, 'group IP');
    }
    if (MVPN_WITH_ORIGINATOR.includes(routeType))
        route.originatingRouterIp = canonicalRouteIp(rawRoute.originatingRouterIp, originAfi, 'originating router IP');
    route.routeKey = BgpRoute.makeMvpnKey(route);
}

function managedRouteNlriIdentity(route, definition) {
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_MDT) return makeMdtRouteKey(route);
    if (definition.afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS) return makeBgpLsRouteKey(routeWithExtras(route));
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY)
        return makeSrPolicyRouteKey(routeWithExtras(route), definition.afi);
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_EVPN)
        return makeEvpnRouteKey({ ...routeWithExtras(route), pathId: BgpRoute.DEFAULT_PATH_ID });
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_MVPN) {
        const normalized = {};
        normalizeManagedMvpnRoute(normalized, route, definition);
        return normalized.routeKey;
    }
    const prefix = canonicalRoutePrefix(route.prefix, route.prefixLength, definition.afi);
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP)
        return BgpRoute.makeQpKey(route.dqpn, prefix.prefix, prefix.prefixLength);
    return BgpRoute.makeUnicastPrefixKey(canonicalRouteRd(route.rd), prefix.prefix, prefix.prefixLength);
}

function managedRouteMembership(route, definition, nlriKey) {
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_EVPN)
        return {
            prefix: nlriKey ?? managedRouteNlriIdentity(route, definition),
            prefixLength: NON_PREFIX_LENGTH,
            rd: canonicalRouteRd(route.rd)
        };
    if (
        definition.afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS ||
        [
            BgpConst.BGP_SAFI_TYPE.SAFI_MDT,
            BgpConst.BGP_SAFI_TYPE.SAFI_MVPN,
            BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY
        ].includes(definition.safi)
    ) {
        // The existing membership columns also index non-prefix NLRI identities.
        return {
            prefix: nlriKey ?? managedRouteNlriIdentity(route, definition),
            prefixLength: NON_PREFIX_LENGTH,
            rd: route.rd ?? ''
        };
    }
    // Only the ownership index requires an RD placeholder for a plain unreachable prefix.
    const rd = definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY ? BgpRoute.DEFAULT_PUBLIC_RD : route.rd;
    return { prefix: route.prefix, prefixLength: route.prefixLength, rd };
}

function normalizeManagedRoute(input, definition) {
    const rawRoute = input && input.route && typeof input.route === 'object' ? input.route : input;
    const route = normalizeRouteInput(input, { definition, routeKey: 'managed-candidate' });
    if (definition.afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS) {
        if (rawRoute.vpn !== (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_BGP_LS_VPN))
            throw new Error('Link-State NLRI与地址族不匹配');
        route.routeKey = makeBgpLsRouteKey(rawRoute);
        return route;
    }
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY) {
        const nlri = normalizeSrPolicyNlri(rawRoute, definition.afi);
        route.routeKey = makeSrPolicyRouteKey(nlri, definition.afi);
        route.nlriJson = extraNlriJson(nlri);
        return route;
    }
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_EVPN) {
        const normalized = normalizeEvpnRoute({
            ...rawRoute,
            ip: rawRoute.ip ?? rawRoute.prefix,
            mask: rawRoute.mask ?? rawRoute.prefixLength ?? rawRoute.length
        });
        route.prefix = normalized.ip ?? null;
        route.prefixLength = normalized.mask ?? null;
        route.rd = normalized.rd;
        route.routeType = normalized.routeType;
        route.originatingRouterIp = normalized.originatingRouterIp ?? null;
        route.pathId = normalized.pathId ?? BgpRoute.DEFAULT_PATH_ID;
        route.label = normalized.label ?? null;
        route.nlriJson = extraNlriJson(normalized);
        route.routeKey = makeEvpnRouteKey(normalized);
        canonicalAttributeJson(route.attr);
        return route;
    }
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_VPN) {
        const normalized = normalizeVpnRoute(
            {
                ...rawRoute,
                ip: rawRoute.ip ?? rawRoute.prefix,
                mask: rawRoute.mask ?? rawRoute.prefixLength ?? rawRoute.length
            },
            definition.afi
        );
        route.prefix = normalized.ip;
        route.prefixLength = normalized.mask;
        route.rd = normalized.rd;
        route.pathId = normalized.pathId;
        route.label = normalized.label;
        route.routeKey = makeVpnRouteKey(normalized, definition.afi);
        canonicalAttributeJson(route.attr);
        return route;
    }
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_MDT) {
        Object.assign(route, normalizeMdtRoute(rawRoute));
        route.routeKey = makeMdtRouteKey(route);
        return route;
    }
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_MVPN) {
        normalizeManagedMvpnRoute(route, rawRoute, definition);
        canonicalAttributeJson(route.attr);
        return route;
    }
    Object.assign(
        route,
        canonicalRoutePrefix(
            rawRoute.ip ?? rawRoute.prefix,
            rawRoute.mask ?? rawRoute.prefixLength ?? rawRoute.length,
            definition.afi
        )
    );
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_MULTICAST) {
        route.rd = BgpRoute.normalizeRd();
        route.routeKey = BgpRoute.makeKey(route.prefix, route.prefixLength);
        return route;
    }
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY) {
        if (rawRoute.reporters === undefined) throw new Error('不可达路由需要 Reporter');
        route.routeKey = BgpRoute.makeKey(route.prefix, route.prefixLength);
        return route;
    }
    route.rd = canonicalRouteRd(rawRoute.rd);
    const pathId =
        rawRoute.pathId === undefined || rawRoute.pathId === null || rawRoute.pathId === ''
            ? BgpRoute.DEFAULT_PATH_ID
            : Number(rawRoute.pathId);
    if (!Number.isInteger(pathId) || pathId < 0 || pathId > MAX_UINT32)
        throw new Error('BGP route group Path ID is invalid');
    route.pathId = pathId;
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP) {
        const dqpnAbsent = rawRoute.dqpn === undefined || rawRoute.dqpn === null;
        if (
            !dqpnAbsent &&
            (rawRoute.dqpn === '' ||
                !Number.isInteger(Number(rawRoute.dqpn)) ||
                Number(rawRoute.dqpn) < 0 ||
                Number(rawRoute.dqpn) > MAX_DQPN)
        )
            throw new Error('BGP route group DQPN is invalid');
        route.dqpn = dqpnAbsent ? null : Number(rawRoute.dqpn);
        route.routeKey = BgpRoute.makeQpKey(route.dqpn, route.prefix, route.prefixLength);
        canonicalAttributeJson(route.attr);
        return route;
    }
    if (definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST) {
        const labelAbsent =
            (rawRoute.label === undefined || rawRoute.label === null) && route.attr.attributePolicy === 'configured';
        if (
            !labelAbsent &&
            (!Number.isInteger(Number(rawRoute.label)) ||
                Number(rawRoute.label) < 0 ||
                Number(rawRoute.label) > BgpConst.BGP_MPLS_LABEL_MAX ||
                rawRoute.label === '' ||
                rawRoute.label === undefined ||
                rawRoute.label === null)
        ) {
            throw new Error('BGP route group MPLS label is invalid');
        }
        if (labelAbsent) route.label = null;
    }
    route.routeKey =
        definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST
            ? BgpRoute.makeLabelUnicastKey(route.pathId, route.prefix, route.prefixLength)
            : BgpRoute.makeUnicastKey(route.pathId, route.rd, route.prefix, route.prefixLength);
    canonicalAttributeJson(route.attr);
    return route;
}

class BgpRouteMapFacade {
    constructor(store, instanceKey, options = {}) {
        this.store = store;
        this.instanceKey = normalizeInstanceKey(instanceKey);
        this.serialize = typeof options.serialize === 'function' ? options.serialize : null;
        this.hydrate = typeof options.hydrate === 'function' ? options.hydrate : null;
    }

    get size() {
        return this.store.getRouteCount(this.instanceKey);
    }

    get [Symbol.toStringTag]() {
        return 'BgpRouteMapFacade';
    }

    serializeValue(key, value) {
        if (!this.serialize) {
            return { routeKey: key, route: value };
        }
        const serialized = this.serialize(value, key, this.instanceKey);
        if (serialized && serialized.route && typeof serialized.route === 'object') {
            return { routeKey: key, ...serialized };
        }
        return { routeKey: key, route: serialized };
    }

    hydrateValue(value, context = {}) {
        if (!value || !this.hydrate) {
            return value;
        }
        return this.hydrate(value, value.routeKey, {
            instanceKey: this.instanceKey,
            ...context
        });
    }

    set(key, value) {
        this.store.upsertRoutes(this.instanceKey, [this.serializeValue(String(key), value)]);
        return this;
    }

    setWithAttr(key, value, attr) {
        this.store.upsertRoutes(this.instanceKey, [{ ...this.serializeValue(String(key), value), attr }]);
        return this;
    }

    setRouteAttr(key, attr) {
        return this.store.updateRouteAttr(this.instanceKey, String(key), attr);
    }

    get(key) {
        return this.hydrateValue(this.store.getRoute(this.instanceKey, String(key)));
    }

    has(key) {
        return this.store.hasRoute(this.instanceKey, String(key));
    }

    delete(key) {
        return this.store.deleteRoute(this.instanceKey, String(key));
    }

    clear() {
        this.store.clearInstance(this.instanceKey);
    }

    *keys() {
        yield* this.store.iterateRouteKeys(this.instanceKey);
    }

    *values() {
        for (const route of this.store.iterateRoutes(this.instanceKey)) {
            yield this.hydrateValue(route);
        }
    }

    *entries() {
        for (const route of this.store.iterateRoutes(this.instanceKey)) {
            yield [route.routeKey, this.hydrateValue(route)];
        }
    }

    [Symbol.iterator]() {
        return this.entries();
    }

    forEach(callback, thisArg = undefined) {
        if (typeof callback !== 'function') {
            throw new TypeError('BgpRouteMapFacade.forEach callback must be a function');
        }
        for (const [key, value] of this.entries()) {
            callback.call(thisArg, value, key, this);
        }
    }

    upsertMany(entries, options = {}) {
        const routes = [];
        for (const entry of entries || []) {
            if (Array.isArray(entry)) {
                routes.push(this.serializeValue(String(entry[0]), entry[1]));
            } else {
                routes.push(entry);
            }
        }
        return this.store.upsertRoutes(this.instanceKey, routes, options);
    }

    deleteMany(keys) {
        return this.store.deleteRoutes(this.instanceKey, Array.from(keys || []));
    }

    queryPage(options = {}) {
        const result = this.store.queryPage(this.instanceKey, options);
        return {
            ...result,
            list: result.list.map(route => this.hydrateValue(route))
        };
    }

    queryPrefix(prefix, options = {}) {
        const result = this.store.queryPrefix(this.instanceKey, prefix, options);
        return {
            ...result,
            list: result.list.map(route => this.hydrateValue(route))
        };
    }

    *iterateBatches(options = {}) {
        for (const batch of this.store.iterateRouteBatches(this.instanceKey, options)) {
            yield batch.map(route => this.hydrateValue(route));
        }
    }

    *iterateAttrGroups(options = {}) {
        for (const group of this.store.iterateAttrGroups(this.instanceKey, options)) {
            yield {
                ...group,
                routes: group.routes.map(route => this.hydrateValue(route, { attr: group.attr }))
            };
        }
    }
}

class BgpRouteSqliteStore {
    constructor(options = {}) {
        if (typeof options === 'string') {
            options = { dbPath: options };
        }
        this.dbPath = options.dbPath || ':memory:';
        if (this.dbPath !== ':memory:') {
            this.dbPath = path.resolve(this.dbPath);
        }
        this.readOnly = options.readOnly === true;
        this.db = null;
        this.statements = null;
        this.instances = new Map();
        this.routeStatements = new Map();
        this.dynamicStatements = new Map();
        this.withdrawSnapshotId = 0;
    }

    open() {
        if (this.db) {
            return this;
        }
        if (!this.readOnly && this.dbPath !== ':memory:') {
            resetDatabaseIfVersionChanged(this.dbPath, SCHEMA_VERSION);
            fs.mkdirSync(path.dirname(this.dbPath), { recursive: true });
        }
        this.db = new Database(this.dbPath, {
            readonly: this.readOnly,
            fileMustExist: this.readOnly,
            timeout: SQLITE_BUSY_TIMEOUT_MS
        });
        try {
            this.db.pragma(`busy_timeout = ${SQLITE_BUSY_TIMEOUT_MS}`);
            this.db.pragma('foreign_keys = ON');
            if (!this.readOnly) {
                if (this.dbPath !== ':memory:') {
                    this.db.pragma('journal_mode = WAL');
                    this.db.pragma(`wal_autocheckpoint = ${WAL_AUTOCHECKPOINT_PAGES}`);
                }
                this.db.pragma('synchronous = NORMAL');
                this.db.pragma('temp_store = MEMORY');
                this.initializeSchema();
            }
            this.validateSchema();
            this.prepareStatements();
        } catch (error) {
            this.db.close();
            this.db = null;
            throw error;
        }
        return this;
    }

    ensureOpen() {
        if (!this.db) {
            this.open();
        }
    }

    assertWritable() {
        this.ensureOpen();
        if (this.readOnly) {
            throw new Error('Cannot write to a read-only BGP route SQLite store');
        }
    }

    initializeSchema() {
        const currentVersion = this.db.pragma('user_version', { simple: true });
        if (currentVersion === SCHEMA_VERSION) {
            // Additive v7 changes preserve existing routes and group ownership.
            this.db
                .transaction(() => {
                    const tableExists = this.db.prepare(
                        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?"
                    );
                    const missing = ADDITIVE_V7_TABLE_NAMES.filter(table => !tableExists.get(table));
                    for (const table of missing) this.db.exec(routeTableSchemaSql(table));
                    if (missing.length) this.validateSchema();
                    const groupColumns = this.db.pragma('table_info(bgp_route_groups)');
                    if (groupColumns.length && !groupColumns.some(column => column.name === 'result_columns')) {
                        this.db.exec('ALTER TABLE bgp_route_groups ADD COLUMN result_columns TEXT');
                    }
                })
                .immediate();
            return;
        }
        if (currentVersion !== 0) {
            throw new Error('BGP database changed after version check; refusing to initialize an incompatible schema');
        }

        const initializeTransaction = this.db.transaction(() => {
            const existingObjects = this.db
                .prepare(
                    `SELECT type, name
                       FROM sqlite_master
                      WHERE name NOT LIKE 'sqlite_%'
                      ORDER BY type, name`
                )
                .all();
            if (existingObjects.length > 0) {
                throw new Error('BGP database changed after version check; refusing to initialize a non-empty schema');
            }

            this.db.exec(`
                CREATE TABLE bgp_route_instances (
                    instance_id INTEGER PRIMARY KEY,
                    instance_key TEXT NOT NULL UNIQUE,
                    afi INTEGER NOT NULL,
                    safi INTEGER NOT NULL,
                    route_count INTEGER NOT NULL DEFAULT 0 CHECK(route_count >= 0),
                    revision INTEGER NOT NULL DEFAULT 0,
                    created_at_ms INTEGER NOT NULL,
                    updated_at_ms INTEGER NOT NULL
                );

                CREATE TABLE bgp_route_attributes (
                    attr_id INTEGER PRIMARY KEY,
                    attr_hash BLOB NOT NULL UNIQUE,
                    attr_json TEXT NOT NULL
                );

                CREATE TABLE bgp_route_groups (
                    group_id TEXT PRIMARY KEY,
                    group_name TEXT NOT NULL,
                    address_family INTEGER NOT NULL,
                    instance_id INTEGER NOT NULL,
                    route_count INTEGER NOT NULL CHECK(route_count >= 0),
                    generated_at_ms INTEGER NOT NULL,
                    result_columns TEXT,
                    FOREIGN KEY (instance_id) REFERENCES bgp_route_instances(instance_id) ON DELETE CASCADE
                );

                CREATE TABLE bgp_route_group_members (
                    group_id TEXT NOT NULL,
                    instance_id INTEGER NOT NULL,
                    route_key TEXT NOT NULL,
                    normalized_prefix TEXT NOT NULL,
                    prefix_length INTEGER NOT NULL,
                    normalized_rd TEXT NOT NULL,
                    PRIMARY KEY(instance_id, route_key),
                    FOREIGN KEY (group_id) REFERENCES bgp_route_groups(group_id) ON DELETE CASCADE,
                    FOREIGN KEY (instance_id) REFERENCES bgp_route_instances(instance_id) ON DELETE CASCADE
                ) WITHOUT ROWID;

                CREATE INDEX idx_bgp_route_group_members_group
                    ON bgp_route_group_members(group_id);
                CREATE INDEX idx_bgp_route_group_members_prefix
                    ON bgp_route_group_members(instance_id, normalized_rd, normalized_prefix, prefix_length);
            `);
            ROUTE_TABLE_DEFINITIONS.forEach(definition => {
                this.db.exec(routeTableSchemaSql(definition.tableName));
            });
            this.db.pragma(`user_version = ${SCHEMA_VERSION}`);
        });
        initializeTransaction.immediate();
    }

    validateSchema() {
        const version = this.db.pragma('user_version', { simple: true });
        if (version !== SCHEMA_VERSION) {
            throw new Error(`BGP route SQLite schema ${version} does not match expected schema ${SCHEMA_VERSION}`);
        }
        const required = {
            bgp_route_instances: ['instance_id', 'instance_key', 'afi', 'safi', 'route_count', 'revision'],
            bgp_route_attributes: ['attr_id', 'attr_hash', 'attr_json'],
            bgp_route_groups: [
                'group_id',
                'group_name',
                'address_family',
                'instance_id',
                'route_count',
                'generated_at_ms'
            ],
            bgp_route_group_members: [
                'group_id',
                'instance_id',
                'route_key',
                'normalized_prefix',
                'prefix_length',
                'normalized_rd'
            ]
        };
        ROUTE_TABLE_DEFINITIONS.forEach(definition => {
            required[definition.tableName] = [
                'route_id',
                'instance_id',
                'route_key',
                'prefix',
                'attr_id',
                'nlri_encoding',
                'mp_next_hop',
                'nlri_json'
            ];
        });
        Object.entries(required).forEach(([table, columns]) => {
            const actual = new Set(this.db.pragma(`table_info(${table})`).map(column => column.name));
            // MRT export can read older v7 databases before the first writable open adds the new table.
            if (this.readOnly && ADDITIVE_V7_TABLE_NAMES.includes(table) && actual.size === 0) return;
            columns.forEach(column => {
                if (!actual.has(column)) {
                    throw new Error(`BGP route SQLite schema is missing ${table}.${column}`);
                }
            });
        });
    }

    prepareStatements() {
        if (!this.readOnly) {
            this.db.exec(`
                CREATE TEMP TABLE IF NOT EXISTS bgp_route_orphan_candidates (
                    attr_id INTEGER PRIMARY KEY
                ) WITHOUT ROWID;
            `);
        }
        const orphanAttributePredicates = ROUTE_TABLE_DEFINITIONS.map(
            definition => `NOT EXISTS (SELECT 1 FROM ${definition.tableName} route WHERE route.attr_id = attr.attr_id)`
        ).join('\n                        AND ');
        const hasResultColumns = this.db
            .pragma('table_info(bgp_route_groups)')
            .some(col => col.name === 'result_columns');
        this.statements = {
            listRouteGroups: this.db.prepare(`
                SELECT group_id, group_name, address_family, route_count, generated_at_ms,
                       ${hasResultColumns ? 'result_columns' : 'NULL AS result_columns'}
                  FROM bgp_route_groups ORDER BY generated_at_ms, group_id
            `),
            insertInstance: this.db.prepare(`
                INSERT OR IGNORE INTO bgp_route_instances(
                    instance_key, afi, safi, route_count, revision, created_at_ms, updated_at_ms
                ) VALUES (@instanceKey, @afi, @safi, 0, 0, @now, @now)
            `),
            findInstance: this.db.prepare(`
                SELECT instance_id, instance_key, afi, safi, route_count, revision, created_at_ms, updated_at_ms
                  FROM bgp_route_instances
                 WHERE instance_key = @instanceKey
                 LIMIT 1
            `),
            updateInstance: this.db.prepare(`
                UPDATE bgp_route_instances
                   SET route_count = MAX(0, route_count + @countDelta),
                       revision = revision + @revisionDelta,
                       updated_at_ms = CASE WHEN @revisionDelta > 0 THEN @now ELSE updated_at_ms END
                 WHERE instance_id = @instanceId
            `),
            insertAttribute: this.db.prepare(`
                INSERT OR IGNORE INTO bgp_route_attributes(attr_hash, attr_json)
                VALUES (@attrHash, @attrJson)
            `),
            findAttribute: this.db.prepare(`
                SELECT attr_id, attr_hash, attr_json
                  FROM bgp_route_attributes
                 WHERE attr_hash = @attrHash
                 LIMIT 1
            `),
            countInstances: this.db.prepare('SELECT COUNT(*) AS count FROM bgp_route_instances'),
            countAttributes: this.db.prepare('SELECT COUNT(*) AS count FROM bgp_route_attributes'),
            sumRoutes: this.db.prepare('SELECT COALESCE(SUM(route_count), 0) AS count FROM bgp_route_instances')
        };
        if (!this.readOnly) {
            this.statements.deleteOrphanAttributes = this.db.prepare(`
                DELETE FROM bgp_route_attributes
                 WHERE attr_id IN (
                     SELECT attr.attr_id
                       FROM bgp_route_attributes attr
                      WHERE ${orphanAttributePredicates}
                      ORDER BY attr.attr_id
                      LIMIT @limit
                 )
            `);
            this.statements.deleteCandidateOrphanAttributes = this.db.prepare(`
                DELETE FROM bgp_route_attributes
                 WHERE attr_id IN (
                     SELECT attr.attr_id
                       FROM bgp_route_orphan_candidates candidate
                       JOIN bgp_route_attributes attr ON attr.attr_id = candidate.attr_id
                      WHERE ${orphanAttributePredicates}
                      ORDER BY attr.attr_id
                      LIMIT @limit
                 )
            `);
            this.statements.rememberAttributeCandidate = this.db.prepare(`
                INSERT OR IGNORE INTO bgp_route_orphan_candidates(attr_id) VALUES (@attrId)
            `);
            this.statements.clearOrphanCandidates = this.db.prepare('DELETE FROM bgp_route_orphan_candidates');
        }
    }

    getRouteTableDefinition(instance) {
        const afi = Number(instance?.afi);
        const safi = Number(instance?.safi);
        const definition = ROUTE_TABLE_BY_FAMILY_KEY.get(`${afi}|${safi}`);
        if (!definition) {
            throw new Error(`BGP route SQLite instance uses unsupported AFI ${afi} SAFI ${safi}`);
        }
        return definition;
    }

    getRouteStatements(instance) {
        const definition = this.getRouteTableDefinition(instance);
        const { tableName } = definition;
        let statements = this.routeStatements.get(tableName);
        if (statements) {
            return statements;
        }
        statements = {
            countAttributeRefs: this.db.prepare(`
                SELECT COUNT(*) AS count
                  FROM ${tableName}
                 WHERE instance_id = @instanceId AND attr_id = @attrId
            `),
            insertRoute: this.db.prepare(`
                INSERT OR IGNORE INTO ${tableName}(
                    instance_id, route_key, prefix, prefix_length, rd, path_id, route_type,
                    originating_router_ip, source_ip, group_ip, source_as, dqpn, label, nlri_encoding, mp_next_hop, attr_id,
                    nlri_json, created_at_ms, updated_at_ms
                ) VALUES (
                    @instanceId, @routeKey, @prefix, @prefixLength, @rd, @pathId, @routeType,
                    @originatingRouterIp, @sourceIp, @groupIp, @sourceAs, @dqpn, @label, @nlriEncoding, @mpNextHop, @attrId,
                    @nlriJson, @now, @now
                )
            `),
            updateRoute: this.db.prepare(`
                UPDATE ${tableName}
                   SET prefix = @prefix,
                       prefix_length = @prefixLength,
                       rd = @rd,
                       path_id = @pathId,
                       route_type = @routeType,
                       originating_router_ip = @originatingRouterIp,
                       source_ip = @sourceIp,
                       group_ip = @groupIp,
                       source_as = @sourceAs,
                       dqpn = @dqpn,
                       label = @label,
                       nlri_encoding = @nlriEncoding,
                       mp_next_hop = @mpNextHop,
                       nlri_json = @nlriJson,
                       attr_id = @attrId,
                       updated_at_ms = @now
                 WHERE instance_id = @instanceId AND route_key = @routeKey
                   AND (
                       prefix IS NOT @prefix OR prefix_length IS NOT @prefixLength OR rd IS NOT @rd
                       OR path_id IS NOT @pathId OR route_type IS NOT @routeType
                       OR originating_router_ip IS NOT @originatingRouterIp OR source_ip IS NOT @sourceIp
                       OR group_ip IS NOT @groupIp OR source_as IS NOT @sourceAs OR dqpn IS NOT @dqpn
                       OR label IS NOT @label OR nlri_encoding IS NOT @nlriEncoding OR mp_next_hop IS NOT @mpNextHop OR attr_id IS NOT @attrId
                       OR nlri_json IS NOT @nlriJson
                   )
            `),
            updateRouteAttribute: this.db.prepare(`
                UPDATE ${tableName}
                   SET attr_id = @attrId, updated_at_ms = @now
                 WHERE instance_id = @instanceId AND route_key = @routeKey AND attr_id IS NOT @attrId
            `),
            deleteRoute: this.db.prepare(`
                DELETE FROM ${tableName} WHERE instance_id = @instanceId AND route_key = @routeKey
            `),
            clearInstance: this.db.prepare(`DELETE FROM ${tableName} WHERE instance_id = @instanceId`),
            hasRoute: this.db.prepare(`
                SELECT 1 AS present
                  FROM ${tableName}
                 WHERE instance_id = @instanceId AND route_key = @routeKey
                 LIMIT 1
            `),
            getRoute: this.db.prepare(`${this.routeSelectSql(tableName)}
                 WHERE r.instance_id = @instanceId AND r.route_key = @routeKey
                 LIMIT 1`),
            iterateKeys: this.db.prepare(`
                SELECT route_key FROM ${tableName} WHERE instance_id = @instanceId ORDER BY route_id
            `)
        };
        if (!this.readOnly) {
            statements.rememberRouteAttribute = this.db.prepare(`
                INSERT OR IGNORE INTO bgp_route_orphan_candidates(attr_id)
                SELECT attr_id
                  FROM ${tableName}
                 WHERE instance_id = @instanceId AND route_key = @routeKey
            `);
            statements.rememberInstanceAttributes = this.db.prepare(`
                INSERT OR IGNORE INTO bgp_route_orphan_candidates(attr_id)
                SELECT DISTINCT attr_id
                  FROM ${tableName}
                 WHERE instance_id = @instanceId
            `);
        }
        this.routeStatements.set(tableName, statements);
        return statements;
    }

    routeSelectSql(tableName) {
        if (!ROUTE_TABLE_NAMES.has(tableName)) {
            throw new Error(`Invalid BGP route SQLite table name: ${tableName}`);
        }
        const definition = ROUTE_TABLE_DEFINITIONS.find(entry => entry.tableName === tableName);
        return `SELECT r.*, attr.attr_hash, attr.attr_json, ${definition.safi} AS route_safi
                  FROM ${tableName} r
                  JOIN bgp_route_attributes attr ON attr.attr_id = r.attr_id`;
    }

    getInstance(instanceKey) {
        this.ensureOpen();
        const normalized = normalizeInstanceKey(instanceKey);
        const cached = this.instances.get(normalized);
        if (cached) {
            return cached;
        }
        const row = this.statements.findInstance.get({ instanceKey: normalized });
        if (row) {
            this.getRouteTableDefinition(row);
            this.instances.set(normalized, row);
        }
        return row || null;
    }

    ensureInstance(instanceKey, now = Date.now()) {
        const normalized = normalizeInstanceKey(instanceKey);
        const definition = parseInstanceFamily(normalized);
        const existing = this.getInstance(normalized);
        if (existing) {
            if (Number(existing.afi) !== definition.afi || Number(existing.safi) !== definition.safi) {
                throw new Error(`BGP route SQLite instance ${normalized} has inconsistent AFI/SAFI metadata`);
            }
            return existing;
        }
        this.statements.insertInstance.run({
            instanceKey: normalized,
            afi: definition.afi,
            safi: definition.safi,
            now
        });
        const row = this.statements.findInstance.get({ instanceKey: normalized });
        if (!row) {
            throw new Error(`Failed to create BGP route SQLite instance ${normalized}`);
        }
        this.instances.set(normalized, row);
        return row;
    }

    resolveAttribute(attr, cache = null) {
        const attrJson = canonicalAttributeJson(attr);
        const cached = cache?.get(attrJson);
        if (cached !== undefined) {
            return cached;
        }
        const attrHash = attributeHash(attrJson);
        this.statements.insertAttribute.run({ attrHash, attrJson });
        const row = this.statements.findAttribute.get({ attrHash });
        if (!row || row.attr_json !== attrJson) {
            throw new Error('BGP route SQLite attribute hash collision or insertion failure');
        }
        cache?.set(attrJson, row.attr_id);
        return row.attr_id;
    }

    buildRouteParams(instanceId, route, attrId, now) {
        return {
            instanceId,
            routeKey: route.routeKey,
            prefix: route.prefix,
            prefixLength: route.prefixLength,
            rd: route.rd,
            pathId: route.pathId,
            routeType: route.routeType,
            originatingRouterIp: route.originatingRouterIp,
            sourceIp: route.sourceIp,
            groupIp: route.groupIp,
            sourceAs: route.sourceAs,
            dqpn: route.dqpn,
            label: route.label,
            nlriEncoding: route.nlriEncoding,
            mpNextHop: route.mpNextHop,
            nlriJson: route.nlriJson,
            attrId,
            now
        };
    }

    listRouteGroups() {
        this.ensureOpen();
        return this.statements.listRouteGroups.all().map(row => ({
            groupId: row.group_id,
            groupName: row.group_name,
            addressFamily: Number(row.address_family),
            routeCount: Number(row.route_count),
            generatedAt: Number(row.generated_at_ms),
            ...(row.result_columns ? { resultColumns: JSON.parse(row.result_columns) } : {})
        }));
    }

    getRouteGroupInstanceKey(groupId) {
        this.ensureOpen();
        return (
            this.db
                .prepare(
                    `
            SELECT instance.instance_key FROM bgp_route_groups groups
              JOIN bgp_route_instances instance ON instance.instance_id = groups.instance_id
             WHERE groups.group_id = ?
        `
                )
                .get(normalizeRouteGroupId(groupId))?.instance_key || null
        );
    }

    *iterateRouteGroupRoutes(groupId, options = {}) {
        this.ensureOpen();
        const id = normalizeRouteGroupId(groupId);
        const group = this.db
            .prepare(
                `
            SELECT instance.* FROM bgp_route_groups groups
              JOIN bgp_route_instances instance ON instance.instance_id = groups.instance_id
             WHERE groups.group_id = ?
        `
            )
            .get(id);
        if (!group) return;
        const { tableName, safi } = this.getRouteTableDefinition(group);
        const sharedAttributes = options.sharedAttributes ? new Map() : null;
        const selectSql = sharedAttributes
            ? `SELECT r.*, ${safi} AS route_safi FROM ${tableName} r`
            : this.routeSelectSql(tableName);
        // Drive pagination from the route ID index; joining members first sorts the whole group on every page.
        const statement = this.getDynamicStatement(
            `${tableName}:route-group-routes${sharedAttributes ? ':shared' : ''}`,
            () =>
                this.db.prepare(`
            ${selectSql}
             WHERE r.instance_id = @instanceId AND r.route_id > @afterRouteId
               AND EXISTS (
                   SELECT 1 FROM bgp_route_group_members member
                    WHERE member.instance_id = r.instance_id AND member.route_key = r.route_key
                      AND member.group_id = @groupId
               )
             ORDER BY r.route_id LIMIT @limit
        `)
        );
        const limit = positiveInteger(options.batchSize, DEFAULT_ITERATION_BATCH_SIZE, MAX_ITERATION_BATCH_SIZE);
        const mappingOptions = sharedAttributes ? { ...options, sharedAttributes } : options;
        let afterRouteId = 0;
        while (true) {
            const rows = statement.all({ instanceId: group.instance_id, groupId: id, afterRouteId, limit });
            if (rows.length === 0) return;
            if (sharedAttributes) this.loadSharedRouteAttributes(rows, sharedAttributes);
            for (const row of rows) {
                const route = this.mapRouteRow(row, mappingOptions);
                route.instanceKey = group.instance_key;
                yield route;
            }
            afterRouteId = rows[rows.length - 1].route_id;
        }
    }

    loadSharedRouteAttributes(rows, cache) {
        const ids = [...new Set(rows.map(row => row.attr_id))];
        let missingIds = ids.filter(id => !cache.has(id));
        if (cache.size + missingIds.length > MAX_ITERATION_BATCH_SIZE) {
            cache.clear();
            missingIds = ids;
        }
        // Keep bound parameters below SQLite's minimum supported variable limit.
        for (let offset = 0; offset < missingIds.length; offset += ATTRIBUTE_LOOKUP_BATCH_SIZE) {
            const batch = missingIds.slice(offset, offset + ATTRIBUTE_LOOKUP_BATCH_SIZE);
            const statement = this.getDynamicStatement(`shared-route-attributes:${batch.length}`, () =>
                this.db.prepare(`
                    SELECT attr_id, attr_hash, attr_json FROM bgp_route_attributes
                     WHERE attr_id IN (${batch.map(() => '?').join(', ')})
                `)
            );
            for (const row of statement.all(...batch)) {
                cache.set(row.attr_id, {
                    attr: freezeCanonicalAttr(parseJson(row.attr_json, {})),
                    attrId: Buffer.isBuffer(row.attr_hash) ? row.attr_hash.toString('hex') : String(row.attr_hash || '')
                });
            }
        }
    }

    getRouteGroupRoutes(groupId) {
        return Array.from(this.iterateRouteGroupRoutes(groupId));
    }

    assertRouteOwnership(instance, routes) {
        const definition = this.getRouteTableDefinition(instance);
        const findKey = this.db.prepare(`
            SELECT groups.group_id, groups.group_name FROM bgp_route_group_members member
              JOIN bgp_route_groups groups ON groups.group_id = member.group_id
             WHERE member.instance_id = @instanceId AND member.route_key = @routeKey LIMIT 1
        `);
        const findPrefix = this.db.prepare(`
            SELECT groups.group_id, groups.group_name FROM bgp_route_group_members member
              JOIN bgp_route_groups groups ON groups.group_id = member.group_id
             WHERE member.instance_id = @instanceId AND member.normalized_rd = @rd
               AND member.normalized_prefix = @prefix AND member.prefix_length = @prefixLength LIMIT 1
        `);
        for (const route of routes) {
            const params = { instanceId: instance.instance_id, routeKey: route.routeKey };
            let collision = findKey.get(params);
            if (!collision) {
                try {
                    if (
                        definition.afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS ||
                        [
                            BgpConst.BGP_SAFI_TYPE.SAFI_MDT,
                            BgpConst.BGP_SAFI_TYPE.SAFI_EVPN,
                            BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY
                        ].includes(definition.safi)
                    ) {
                        collision = findPrefix.get({
                            instanceId: instance.instance_id,
                            ...managedRouteMembership(route, definition)
                        });
                    } else if (
                        [BgpConst.BGP_SAFI_TYPE.SAFI_QP, BgpConst.BGP_SAFI_TYPE.SAFI_MVPN].includes(definition.safi)
                    ) {
                        const normalized = normalizeManagedRoute(
                            { route: { ...route, ip: route.prefix, mask: route.prefixLength }, attr: route.attr },
                            definition
                        );
                        collision = findKey.get({
                            instanceId: instance.instance_id,
                            routeKey: managedRouteNlriIdentity(normalized, definition)
                        });
                    } else {
                        collision = findPrefix.get({
                            instanceId: instance.instance_id,
                            ...canonicalRoutePrefix(route.prefix, route.prefixLength, instance.afi),
                            rd: canonicalRouteRd(route.rd)
                        });
                    }
                } catch (_error) {
                    // Existing non-prefix families keep their legacy validation behavior.
                }
            }
            if (collision)
                throw new Error(
                    `BGP route ${route.prefix === null ? route.routeKey : `${route.prefix}/${route.prefixLength}`} conflicts with route group ${collision.group_name} (${collision.group_id})`
                );
        }
    }

    syncRouteGroupMembership(instance) {
        const { tableName } = this.getRouteTableDefinition(instance);
        this.getDynamicStatement(`${tableName}:sync-route-group-members`, () =>
            this.db.prepare(`
            DELETE FROM bgp_route_group_members
             WHERE instance_id = @instanceId AND NOT EXISTS (
                 SELECT 1 FROM ${tableName} route
                  WHERE route.instance_id = bgp_route_group_members.instance_id
                    AND route.route_key = bgp_route_group_members.route_key
             )
        `)
        ).run({ instanceId: instance.instance_id });
        this.db
            .prepare(
                `
            UPDATE bgp_route_groups SET route_count = (
                SELECT COUNT(*) FROM bgp_route_group_members member WHERE member.group_id = bgp_route_groups.group_id
            ) WHERE instance_id = ?
        `
            )
            .run(instance.instance_id);
        this.db
            .prepare('DELETE FROM bgp_route_groups WHERE instance_id = ? AND route_count = 0')
            .run(instance.instance_id);
    }

    replaceRouteGroup(groupId, options = {}) {
        this.assertWritable();
        const id = normalizeRouteGroupId(groupId);
        const instanceKey = normalizeInstanceKey(options.instanceKey);
        const definition = parseInstanceFamily(instanceKey);
        if (Number(options.addressFamily) !== definition.addressFamily) {
            throw new Error('BGP route group addressFamily does not match its instance');
        }
        if (!options.routes || typeof options.routes[Symbol.iterator] !== 'function') {
            throw new Error('BGP route group routes must be iterable');
        }
        const columns = [
            ['prefix', 'prefix', 'TEXT'],
            ['prefix_length', 'prefixLength', 'INTEGER'],
            ['rd', 'rd', 'TEXT'],
            ['path_id', 'pathId', 'INTEGER NOT NULL'],
            ['route_type', 'routeType', 'INTEGER'],
            ['originating_router_ip', 'originatingRouterIp', 'TEXT'],
            ['source_ip', 'sourceIp', 'TEXT'],
            ['group_ip', 'groupIp', 'TEXT'],
            ['source_as', 'sourceAs', 'INTEGER'],
            ['dqpn', 'dqpn', 'INTEGER'],
            ['label', 'label', 'INTEGER'],
            ['nlri_encoding', 'nlriEncoding', 'TEXT'],
            ['mp_next_hop', 'mpNextHop', 'TEXT'],
            ['nlri_json', 'nlriJson', 'TEXT'],
            ['attr_id', 'attrId', 'INTEGER NOT NULL']
        ];
        const routeColumns = columns.map(([column]) => column).join(', ');
        const candidateValues = columns.map(([, parameter]) => `@${parameter}`).join(', ');
        const candidateColumns = columns.map(([column]) => `candidate.${column}`).join(', ');
        const routeChanges = columns.map(([column]) => `route.${column} IS NOT candidate.${column}`).join(' OR ');
        this.db.exec(`
            CREATE TEMP TABLE IF NOT EXISTS bgp_route_group_candidates (
                route_key TEXT PRIMARY KEY, ordinal INTEGER NOT NULL UNIQUE,
                ${columns.map(([column, , type]) => `${column} ${type}`).join(', ')},
                normalized_prefix TEXT NOT NULL, member_prefix_length INTEGER NOT NULL, normalized_rd TEXT NOT NULL,
                nlri_key TEXT NOT NULL, existing_route_id INTEGER, needs_update INTEGER NOT NULL DEFAULT 0
            ) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS idx_bgp_route_group_candidates_nlri
                ON bgp_route_group_candidates(nlri_key);
        `);
        const now = Date.now();
        const transaction = this.db.transaction(() => {
            this.db.prepare('DELETE FROM bgp_route_group_candidates').run();
            const stageCandidate = this.db.prepare(`
                INSERT INTO bgp_route_group_candidates(
                    route_key, ordinal, ${routeColumns}, normalized_prefix, member_prefix_length, normalized_rd, nlri_key
                ) VALUES (
                    @routeKey, @ordinal, ${candidateValues}, @normalizedPrefix, @memberPrefixLength, @normalizedRd, @nlriKey
                )
            `);
            let routeCount = 0;
            const attrCache = new Map();
            for (const input of options.routes) {
                const route = normalizeManagedRoute(input, definition);
                if (attrCache.size >= DEFAULT_ITERATION_BATCH_SIZE) attrCache.clear();
                const attrId = this.resolveAttribute(route.attr, attrCache);
                // Prefixes, RD and family-specific fields were already canonicalized above.
                const nlriKey =
                    definition.afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS ||
                    [
                        BgpConst.BGP_SAFI_TYPE.SAFI_QP,
                        BgpConst.BGP_SAFI_TYPE.SAFI_MDT,
                        BgpConst.BGP_SAFI_TYPE.SAFI_MVPN,
                        BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY
                    ].includes(definition.safi)
                        ? route.routeKey
                        : definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_EVPN
                          ? managedRouteNlriIdentity(route, definition)
                          : BgpRoute.makeUnicastPrefixKey(route.rd, route.prefix, route.prefixLength);
                const membership = managedRouteMembership(route, definition, nlriKey);
                const candidateParams = this.buildRouteParams(0, route, attrId, now);
                candidateParams.ordinal = routeCount;
                candidateParams.normalizedPrefix = membership.prefix;
                candidateParams.memberPrefixLength = membership.prefixLength;
                candidateParams.normalizedRd = membership.rd;
                candidateParams.nlriKey = nlriKey;
                try {
                    stageCandidate.run(candidateParams);
                } catch (error) {
                    if (error.code === 'SQLITE_CONSTRAINT_PRIMARYKEY')
                        throw new Error(`BGP route group has duplicate route key ${route.routeKey}`);
                    throw error;
                }
                routeCount += 1;
            }
            // Candidate validation finishes before changing real routes or their ownership.
            const instance = this.ensureInstance(instanceKey, now);
            const { tableName } = definition;
            const existing = this.db.prepare(`
                SELECT route.*, member.group_id, groups.group_name
                  FROM ${tableName} route
                  LEFT JOIN bgp_route_group_members member
                    ON member.instance_id = route.instance_id AND member.route_key = route.route_key
                  LEFT JOIN bgp_route_groups groups ON groups.group_id = member.group_id
                 WHERE route.instance_id = @instanceId AND (member.group_id IS NULL OR member.group_id != @groupId)
            `);
            const collisionKey = this.db.prepare(
                'SELECT normalized_prefix, member_prefix_length FROM bgp_route_group_candidates WHERE route_key = ? LIMIT 1'
            );
            const collisionNlri = this.db.prepare(`
                SELECT normalized_prefix, member_prefix_length FROM bgp_route_group_candidates
                 WHERE nlri_key = ? LIMIT 1
            `);
            for (const row of existing.iterate({ instanceId: instance.instance_id, groupId: id })) {
                let collision = collisionKey.get(row.route_key);
                if (!collision) {
                    try {
                        const route = {
                            prefix: row.prefix,
                            prefixLength: row.prefix_length,
                            rd: row.rd,
                            routeType: row.route_type,
                            sourceAs: row.source_as,
                            sourceIp: row.source_ip,
                            groupIp: row.group_ip,
                            originatingRouterIp: row.originating_router_ip,
                            dqpn: row.dqpn,
                            leafRouteKey: BgpRoute.parseMvpnLeafRouteKey(row.route_key)
                        };
                        Object.assign(route, parseJson(row.nlri_json, {}));
                        collision = collisionNlri.get(managedRouteNlriIdentity(route, definition));
                    } catch (_error) {
                        // Non-prefix legacy NLRIs are protected by their exact key above.
                    }
                }
                if (collision) {
                    const owner = row.group_id
                        ? `route group ${row.group_name} (${row.group_id})`
                        : 'an existing legacy route';
                    const prefix = collision.normalized_prefix;
                    const mask = collision.member_prefix_length;
                    throw new Error(`BGP route ${mask < 0 ? prefix : `${prefix}/${mask}`} conflicts with ${owner}`);
                }
            }
            const oldGroup = this.db.prepare('SELECT instance_id FROM bgp_route_groups WHERE group_id = ?').get(id);
            const oldInstance = oldGroup
                ? this.db.prepare('SELECT * FROM bgp_route_instances WHERE instance_id = ?').get(oldGroup.instance_id)
                : null;
            const sameInstance = oldInstance?.instance_id === instance.instance_id;
            const oldRoutes = options.includeOldRoutes === false ? [] : this.getRouteGroupRoutes(id);
            const withdrawnRoutes = [];
            let deleted = 0;
            if (oldInstance) {
                const oldTable = this.getRouteTableDefinition(oldInstance).tableName;
                const oldParams = {
                    groupId: id,
                    oldInstanceId: oldInstance.instance_id,
                    sameInstance: sameInstance ? 1 : 0
                };
                const removedCondition = `(@sameInstance = 0 OR NOT EXISTS (
                    SELECT 1 FROM bgp_route_group_candidates candidate WHERE candidate.route_key = route.route_key
                ))`;
                const labelPresenceChanged = definition.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST;
                const withdrawals = this.db.prepare(`
                    SELECT route.*, attr.attr_hash, attr.attr_json, ${Number(oldInstance.safi)} AS route_safi,
                           candidate.route_key IS NOT NULL AS retained
                      FROM ${oldTable} route
                      JOIN bgp_route_group_members member
                        ON member.instance_id = route.instance_id AND member.route_key = route.route_key
                      JOIN bgp_route_attributes attr ON attr.attr_id = route.attr_id
                      LEFT JOIN bgp_route_group_candidates candidate
                        ON @sameInstance = 1 AND candidate.route_key = route.route_key
                     WHERE route.instance_id = @oldInstanceId AND member.group_id = @groupId
                       AND (candidate.route_key IS NULL ${labelPresenceChanged ? 'OR (route.label IS NULL) != (candidate.label IS NULL)' : ''})
                     ORDER BY route.route_id
                `);
                for (const row of withdrawals.iterate(oldParams)) {
                    const route = this.mapRouteRow(row, { includeAttr: false });
                    route.instanceKey = oldInstance.instance_key;
                    if (row.retained) route.forceWithdraw = true;
                    withdrawnRoutes.push(route);
                }
                this.db
                    .prepare(
                        `
                    INSERT OR IGNORE INTO bgp_route_orphan_candidates(attr_id)
                    SELECT DISTINCT route.attr_id FROM ${oldTable} route
                      JOIN bgp_route_group_members member
                        ON member.instance_id = route.instance_id AND member.route_key = route.route_key
                     WHERE route.instance_id = @oldInstanceId AND member.group_id = @groupId AND ${removedCondition}
                `
                    )
                    .run(oldParams);
                deleted = this.db
                    .prepare(
                        `
                    DELETE FROM ${oldTable} AS route
                     WHERE route.instance_id = @oldInstanceId AND ${removedCondition}
                       AND EXISTS (
                           SELECT 1 FROM bgp_route_group_members member
                            WHERE member.instance_id = route.instance_id AND member.route_key = route.route_key
                              AND member.group_id = @groupId
                       )
                `
                    )
                    .run(oldParams).changes;
                this.db
                    .prepare(
                        `
                    DELETE FROM bgp_route_group_members
                     WHERE group_id = @groupId AND (@sameInstance = 0 OR NOT EXISTS (
                         SELECT 1 FROM bgp_route_group_candidates candidate
                          WHERE candidate.route_key = bgp_route_group_members.route_key
                     ))
                `
                    )
                    .run(oldParams);
            }
            const params = { instanceId: instance.instance_id, now };
            this.db
                .prepare(
                    `
                UPDATE bgp_route_group_candidates AS candidate
                   SET existing_route_id = route.route_id, needs_update = (${routeChanges})
                  FROM ${tableName} route
                 WHERE route.instance_id = @instanceId AND route.route_key = candidate.route_key
            `
                )
                .run(params);
            const counts = this.db
                .prepare(
                    `
                SELECT COUNT(*) FILTER (WHERE existing_route_id IS NULL) AS inserted,
                       COUNT(*) FILTER (WHERE needs_update = 1) AS updated
                  FROM bgp_route_group_candidates
            `
                )
                .get();
            let updated = 0;
            if (counts.updated > 0) {
                this.db
                    .prepare(
                        `
                    INSERT OR IGNORE INTO bgp_route_orphan_candidates(attr_id)
                    SELECT DISTINCT route.attr_id FROM bgp_route_group_candidates candidate
                      JOIN ${tableName} route ON route.route_id = candidate.existing_route_id
                     WHERE candidate.needs_update = 1 AND route.attr_id IS NOT candidate.attr_id
                `
                    )
                    .run();
                updated = this.db
                    .prepare(
                        `
                    UPDATE ${tableName} AS route
                       SET ${columns.map(([column]) => `${column} = candidate.${column}`).join(', ')},
                           updated_at_ms = @now
                      FROM bgp_route_group_candidates candidate
                     WHERE candidate.needs_update = 1 AND route.route_id = candidate.existing_route_id
                       AND route.instance_id = @instanceId
                `
                    )
                    .run(params).changes;
                if (updated !== counts.updated) throw new Error('BGP route group update failed');
            }
            let inserted = 0;
            if (counts.inserted > 0) {
                inserted = this.db
                    .prepare(
                        `
                    INSERT OR IGNORE INTO ${tableName}(
                        instance_id, route_key, ${routeColumns}, created_at_ms, updated_at_ms
                    )
                    SELECT @instanceId, candidate.route_key, ${candidateColumns}, @now, @now
                      FROM bgp_route_group_candidates candidate
                     WHERE candidate.existing_route_id IS NULL ORDER BY candidate.ordinal
                `
                    )
                    .run(params).changes;
                if (inserted !== counts.inserted) {
                    const missing = this.db
                        .prepare(
                            `
                        SELECT candidate.route_key FROM bgp_route_group_candidates candidate
                         WHERE NOT EXISTS (
                             SELECT 1 FROM ${tableName} route
                              WHERE route.instance_id = @instanceId AND route.route_key = candidate.route_key
                         ) LIMIT 1
                    `
                        )
                        .get(params);
                    throw new Error(`BGP route group insertion failed for ${missing?.route_key || id}`);
                }
            }
            this.db
                .prepare(
                    `
                INSERT INTO bgp_route_groups(
                    group_id, group_name, address_family, instance_id, route_count, generated_at_ms, result_columns
                ) VALUES (@groupId, @groupName, @addressFamily, @instanceId, @routeCount, @generatedAt, @resultColumns)
                ON CONFLICT(group_id) DO UPDATE SET
                    group_name = excluded.group_name, address_family = excluded.address_family,
                    instance_id = excluded.instance_id, route_count = excluded.route_count,
                    generated_at_ms = excluded.generated_at_ms, result_columns = excluded.result_columns
            `
                )
                .run({
                    groupId: id,
                    groupName: String(options.groupName ?? id),
                    addressFamily: definition.addressFamily,
                    instanceId: instance.instance_id,
                    routeCount,
                    generatedAt: now,
                    resultColumns: options.resultColumns ? JSON.stringify(options.resultColumns) : null
                });
            const memberParams = { instanceId: instance.instance_id, groupId: id };
            this.db
                .prepare(
                    `
                UPDATE bgp_route_group_members AS member
                   SET normalized_prefix = candidate.normalized_prefix,
                       prefix_length = candidate.member_prefix_length, normalized_rd = candidate.normalized_rd
                  FROM bgp_route_group_candidates candidate
                 WHERE member.instance_id = @instanceId AND member.group_id = @groupId
                   AND member.route_key = candidate.route_key AND (
                       member.normalized_prefix IS NOT candidate.normalized_prefix
                       OR member.prefix_length IS NOT candidate.member_prefix_length
                       OR member.normalized_rd IS NOT candidate.normalized_rd
                   )
            `
                )
                .run(memberParams);
            this.db
                .prepare(
                    `
                INSERT INTO bgp_route_group_members(
                    group_id, instance_id, route_key, normalized_prefix, prefix_length, normalized_rd
                )
                SELECT @groupId, @instanceId, candidate.route_key, candidate.normalized_prefix,
                       candidate.member_prefix_length, candidate.normalized_rd
                  FROM bgp_route_group_candidates candidate
                 WHERE NOT EXISTS (
                     SELECT 1 FROM bgp_route_group_members member
                      WHERE member.instance_id = @instanceId AND member.route_key = candidate.route_key
                 ) ORDER BY candidate.ordinal
            `
                )
                .run(memberParams);
            const deltas = new Map();
            const addDelta = (target, countDelta, changes) => {
                const delta = deltas.get(target.instance_id) || { instance: target, countDelta: 0, changes: 0 };
                delta.countDelta += countDelta;
                delta.changes += changes;
                deltas.set(target.instance_id, delta);
            };
            if (oldInstance) addDelta(oldInstance, -deleted, deleted);
            addDelta(instance, inserted, inserted + updated);
            for (const delta of deltas.values()) {
                this.statements.updateInstance.run({
                    instanceId: delta.instance.instance_id,
                    countDelta: delta.countDelta,
                    revisionDelta: delta.changes > 0 ? 1 : 0,
                    now
                });
            }
            if (routeCount === 0) this.db.prepare('DELETE FROM bgp_route_groups WHERE group_id = ?').run(id);
            this.cleanupOrphanCandidates();
            this.db.prepare('DELETE FROM bgp_route_group_candidates').run();
            return {
                inserted,
                updated,
                unchanged: routeCount - inserted - updated,
                changed: inserted + updated + deleted,
                deleted,
                oldRoutes,
                withdrawnRoutes
            };
        });
        try {
            return transaction.immediate();
        } catch (error) {
            this.instances.clear();
            throw error;
        }
    }

    withdrawRouteGroup(groupId, options = {}) {
        this.assertWritable();
        const id = normalizeRouteGroupId(groupId);
        const instanceKey = this.getRouteGroupInstanceKey(id);
        if (!instanceKey) return { deleted: 0, routes: [] };
        return this.withdrawStoredRoutes(this.getInstance(instanceKey), { ...options, groupId: id });
    }

    withdrawInstanceRoutes(instanceKey, options = {}) {
        this.assertWritable();
        const instance = this.getInstance(instanceKey);
        if (!instance) return { deleted: 0, routes: [] };
        return this.withdrawStoredRoutes(instance, options);
    }

    withdrawStoredRoutes(instance, options) {
        const { tableName, safi } = this.getRouteTableDefinition(instance);
        const params = { instanceId: instance.instance_id };
        let selection = 'r.instance_id = @instanceId';
        if (options.groupId !== undefined) {
            params.groupId = options.groupId;
            selection += ` AND EXISTS (
                SELECT 1 FROM bgp_route_group_members member
                 WHERE member.instance_id = r.instance_id AND member.route_key = r.route_key
                   AND member.group_id = @groupId
            )`;
        } else {
            const routeType = nullableInteger(options.routeType);
            if (routeType !== null) {
                params.routeType = routeType;
                selection += ' AND r.route_type = @routeType';
            }
        }
        const captureSnapshot = options.snapshot === true && options.includeRoutes !== false;
        let snapshotId;
        if (captureSnapshot) {
            // Keep deleted NLRIs in SQLite so socket backpressure never retains a full JS route array.
            // No path attributes are needed in MP_UNREACH; policy still affects optional NLRI fields.
            this.db.exec(`
                CREATE TEMP TABLE IF NOT EXISTS bgp_route_withdraw_snapshot AS
                    SELECT 0 AS snapshot_id, r.*, 0 AS configured FROM ${tableName} r WHERE 0;
                CREATE UNIQUE INDEX IF NOT EXISTS idx_bgp_route_withdraw_snapshot_order
                    ON bgp_route_withdraw_snapshot(snapshot_id, route_id);
            `);
            snapshotId = ++this.withdrawSnapshotId;
        }
        const transaction = this.db.transaction(() => {
            const expected = this.db
                .prepare(`SELECT COUNT(*) AS count FROM ${tableName} r WHERE ${selection}`)
                .get(params).count;
            let routes = [];
            if (captureSnapshot) {
                this.db
                    .prepare(
                        `
                    INSERT INTO bgp_route_withdraw_snapshot
                    SELECT @snapshotId, r.*, CASE WHEN json_extract(attr.attr_json, '$.attributePolicy') = 'configured'
                        THEN 1 ELSE 0 END
                      FROM ${tableName} r JOIN bgp_route_attributes attr ON attr.attr_id = r.attr_id
                     WHERE ${selection}
                `
                    )
                    .run({ ...params, snapshotId });
            } else if (options.includeRoutes !== false) {
                routes = this.db
                    .prepare(`${this.routeSelectSql(tableName)} WHERE ${selection} ORDER BY r.route_id`)
                    .all(params)
                    .map(row => ({ ...this.mapRouteRow(row), instanceKey: instance.instance_key }));
            }
            this.db
                .prepare(
                    `
                INSERT OR IGNORE INTO bgp_route_orphan_candidates(attr_id)
                SELECT DISTINCT r.attr_id FROM ${tableName} r WHERE ${selection}
            `
                )
                .run(params);
            const deleted = this.db.prepare(`DELETE FROM ${tableName} AS r WHERE ${selection}`).run(params).changes;
            if (deleted !== expected) throw new Error('BGP bulk route deletion was incomplete');
            if (options.groupId !== undefined) {
                const removed = this.db.prepare('DELETE FROM bgp_route_groups WHERE group_id = ?').run(options.groupId);
                if (removed.changes !== 1) throw new Error('BGP route group deletion was incomplete');
            } else {
                // Reconcile once after the set deletion, rather than scanning all members for every page.
                this.syncRouteGroupMembership(instance);
            }
            this.statements.updateInstance.run({
                instanceId: instance.instance_id,
                countDelta: -deleted,
                revisionDelta: deleted > 0 ? 1 : 0,
                now: Date.now()
            });
            this.cleanupOrphanCandidates();
            return { deleted, routes };
        });
        let result;
        try {
            result = transaction.immediate();
        } catch (error) {
            this.instances.clear();
            throw error;
        }
        if (!captureSnapshot) return result;
        let released = false;
        const release = () => {
            if (released) return;
            if (this.db)
                this.db.prepare('DELETE FROM bgp_route_withdraw_snapshot WHERE snapshot_id = ?').run(snapshotId);
            released = true;
        };
        const store = this;
        const routes = (function* () {
            let afterRouteId = 0;
            const statement = store.db.prepare(`
                SELECT *, ${safi} AS route_safi FROM bgp_route_withdraw_snapshot
                 WHERE snapshot_id = @snapshotId AND route_id > @afterRouteId
                 ORDER BY route_id LIMIT @limit
            `);
            while (!released) {
                const rows = statement.all({ snapshotId, afterRouteId, limit: DEFAULT_ITERATION_BATCH_SIZE });
                if (rows.length === 0) return;
                for (const row of rows) {
                    if (released) return;
                    const attr = WITHDRAWAL_ATTRIBUTES[row.configured];
                    const route = store.mapRouteRow(row, { includeAttr: false, withdrawalAttributes: attr });
                    route.routeAttr = attr;
                    route.instanceKey = instance.instance_key;
                    yield route;
                }
                afterRouteId = rows[rows.length - 1].route_id;
            }
        })();
        return { deleted: result.deleted, routes, release };
    }

    applyBatch(batch = {}) {
        this.assertWritable();
        const instanceKey = normalizeInstanceKey(batch.instanceKey);
        const upserts = Array.isArray(batch.upserts) ? batch.upserts : Array.isArray(batch.routes) ? batch.routes : [];
        const deletes = Array.isArray(batch.deletes)
            ? batch.deletes
            : Array.isArray(batch.deleteKeys)
              ? batch.deleteKeys
              : [];
        const now = Number.isFinite(Number(batch.updatedAtMs)) ? Number(batch.updatedAtMs) : Date.now();
        const transaction = this.db.transaction(() => {
            const instance = this.ensureInstance(instanceKey, now);
            const instanceId = instance.instance_id;
            const routeStatements = this.getRouteStatements(instance);
            const normalizedUpserts = upserts.map(input => {
                const wrapperAttr = input && input.route && typeof input.route === 'object' ? input.attr : undefined;
                return normalizeRouteInput(input, {
                    definition: this.getRouteTableDefinition(instance),
                    attr: wrapperAttr === undefined ? (batch.attr ?? batch.routeAttr) : wrapperAttr
                });
            });
            this.assertRouteOwnership(instance, normalizedUpserts);
            const attrCache = new Map();
            let inserted = 0;
            let updated = 0;
            let unchanged = 0;
            let deleted = 0;

            if (batch.clear === true) {
                routeStatements.rememberInstanceAttributes.run({ instanceId });
                deleted += routeStatements.clearInstance.run({ instanceId }).changes;
            }
            deletes.forEach(value => {
                const routeKey = getDeleteRouteKey(value, this.getRouteTableDefinition(instance));
                routeStatements.rememberRouteAttribute.run({ instanceId, routeKey });
                deleted += routeStatements.deleteRoute.run({ instanceId, routeKey }).changes;
            });
            normalizedUpserts.forEach(route => {
                const attrId = this.resolveAttribute(route.attr, attrCache);
                const params = this.buildRouteParams(instanceId, route, attrId, now);
                const insertResult = routeStatements.insertRoute.run(params);
                if (insertResult.changes > 0) {
                    inserted += 1;
                    return;
                }
                routeStatements.rememberRouteAttribute.run({
                    instanceId,
                    routeKey: route.routeKey
                });
                const updateResult = routeStatements.updateRoute.run(params);
                if (updateResult.changes > 0) {
                    updated += 1;
                } else {
                    unchanged += 1;
                }
            });

            const changed = inserted + updated + deleted;
            this.statements.updateInstance.run({
                instanceId,
                countDelta: inserted - deleted,
                revisionDelta: changed > 0 ? 1 : 0,
                now
            });
            this.syncRouteGroupMembership(instance);
            this.cleanupOrphanCandidates();
            const stats = this.statements.findInstance.get({ instanceKey });
            return {
                instanceKey,
                inserted,
                updated,
                unchanged,
                deleted,
                changed,
                total: Number(stats?.route_count || 0),
                revision: Number(stats?.revision || 0)
            };
        });
        try {
            return transaction();
        } catch (error) {
            this.instances.delete(instanceKey);
            throw error;
        }
    }

    upsertRoutes(instanceKey, routes, options = {}) {
        return this.applyBatch({
            instanceKey,
            upserts: Array.from(routes || []),
            attr: options.attr,
            routeAttr: options.routeAttr,
            updatedAtMs: options.updatedAtMs
        });
    }

    upsertRoute(instanceKey, routeKey, route, attr = undefined) {
        if (route === undefined && routeKey && typeof routeKey === 'object') {
            route = routeKey;
            routeKey = undefined;
        }
        return this.upsertRoutes(instanceKey, [{ routeKey, route, attr }]);
    }

    deleteRoutes(instanceKey, routeKeys) {
        return this.applyBatch({ instanceKey, deletes: Array.from(routeKeys || []) });
    }

    deleteRoute(instanceKey, routeKey) {
        return this.deleteRoutes(instanceKey, [routeKey]).deleted > 0;
    }

    clearInstance(instanceKey) {
        return this.applyBatch({ instanceKey, clear: true });
    }

    updateRouteAttr(instanceKey, routeKey, attr) {
        this.assertWritable();
        const normalized = normalizeInstanceKey(instanceKey);
        const now = Date.now();
        const transaction = this.db.transaction(() => {
            const instance = this.getInstance(normalized);
            if (!instance) {
                return false;
            }
            this.assertRouteOwnership(instance, [{ routeKey: String(routeKey) }]);
            const routeStatements = this.getRouteStatements(instance);
            routeStatements.rememberRouteAttribute.run({
                instanceId: instance.instance_id,
                routeKey: String(routeKey)
            });
            const attrId = this.resolveAttribute(attr);
            this.statements.rememberAttributeCandidate.run({ attrId });
            const changed = routeStatements.updateRouteAttribute.run({
                instanceId: instance.instance_id,
                routeKey: String(routeKey),
                attrId,
                now
            }).changes;
            if (changed > 0) {
                this.statements.updateInstance.run({
                    instanceId: instance.instance_id,
                    countDelta: 0,
                    revisionDelta: 1,
                    now
                });
            }
            this.cleanupOrphanCandidates();
            return changed > 0;
        });
        return transaction();
    }

    deletePrefix(instanceKey, prefix, options = {}) {
        this.assertWritable();
        const normalized = normalizeInstanceKey(instanceKey);
        const instance = this.getInstance(normalized);
        if (!instance) {
            return { deleted: 0, total: 0, revision: 0 };
        }
        const where = ['instance_id = @instanceId', 'prefix = @prefix'];
        const params = { instanceId: instance.instance_id, prefix: String(prefix) };
        if (nullableInteger(options.prefixLength) !== null) {
            where.push('prefix_length = @prefixLength');
            params.prefixLength = Number(options.prefixLength);
        }
        if (nullableInteger(options.pathId) !== null) {
            where.push('path_id = @pathId');
            params.pathId = Number(options.pathId);
        }
        if (options.rd !== undefined && options.rd !== null && options.rd !== '') {
            where.push('rd = @rd');
            params.rd = String(options.rd);
        }
        const { tableName } = this.getRouteTableDefinition(instance);
        const statementKey = `${tableName}:delete-prefix:${where.join('|')}`;
        const rememberAttributes = this.getDynamicStatement(`${statementKey}:attributes`, () =>
            this.db.prepare(`
                INSERT OR IGNORE INTO bgp_route_orphan_candidates(attr_id)
                SELECT DISTINCT attr_id FROM ${tableName} WHERE ${where.join(' AND ')}
            `)
        );
        const statement = this.getDynamicStatement(statementKey, () =>
            this.db.prepare(`DELETE FROM ${tableName} WHERE ${where.join(' AND ')}`)
        );
        const now = Date.now();
        return this.db.transaction(() => {
            rememberAttributes.run(params);
            const deleted = statement.run(params).changes;
            this.syncRouteGroupMembership(instance);
            this.statements.updateInstance.run({
                instanceId: instance.instance_id,
                countDelta: -deleted,
                revisionDelta: deleted > 0 ? 1 : 0,
                now
            });
            this.cleanupOrphanCandidates();
            const stats = this.statements.findInstance.get({ instanceKey: normalized });
            return {
                deleted,
                total: Number(stats?.route_count || 0),
                revision: Number(stats?.revision || 0)
            };
        })();
    }

    getRouteCount(instanceKey = null) {
        this.ensureOpen();
        if (instanceKey === null || instanceKey === undefined) {
            return Number(this.statements.sumRoutes.get().count || 0);
        }
        const instance = this.statements.findInstance.get({ instanceKey: normalizeInstanceKey(instanceKey) });
        return Number(instance?.route_count || 0);
    }

    getInstanceStats(instanceKey) {
        this.ensureOpen();
        const row = this.statements.findInstance.get({ instanceKey: normalizeInstanceKey(instanceKey) });
        return row
            ? {
                  instanceKey: row.instance_key,
                  routeCount: Number(row.route_count),
                  revision: Number(row.revision),
                  createdAtMs: Number(row.created_at_ms),
                  updatedAtMs: Number(row.updated_at_ms)
              }
            : { instanceKey: normalizeInstanceKey(instanceKey), routeCount: 0, revision: 0 };
    }

    resolveAttributeId(attrId) {
        let attrHash = null;
        if (Buffer.isBuffer(attrId)) {
            attrHash = attrId;
        } else if (typeof attrId === 'string' && /^[a-f0-9]{64}$/i.test(attrId)) {
            attrHash = Buffer.from(attrId, 'hex');
        }
        if (!attrHash && Number.isInteger(Number(attrId)) && String(attrId).trim() !== '') {
            return Number(attrId);
        }
        if (!attrHash) {
            return null;
        }
        return this.statements.findAttribute.get({ attrHash })?.attr_id ?? null;
    }

    getAttributeRefCount(instanceKey, attrId) {
        this.ensureOpen();
        const instance = this.getInstance(instanceKey);
        const resolvedAttrId = this.resolveAttributeId(attrId);
        if (!instance || resolvedAttrId === null) {
            return 0;
        }
        return Number(
            this.getRouteStatements(instance).countAttributeRefs.get({
                instanceId: instance.instance_id,
                attrId: resolvedAttrId
            }).count || 0
        );
    }

    getAttributeCount(instanceKey, attrId) {
        return this.getAttributeRefCount(instanceKey, attrId);
    }

    getInstanceAttributeCount(instanceKey) {
        this.ensureOpen();
        const instance = this.getInstance(instanceKey);
        if (!instance) {
            return 0;
        }
        const { tableName } = this.getRouteTableDefinition(instance);
        const statement = this.getDynamicStatement(`${tableName}:count-instance-attributes`, () =>
            this.db.prepare(`SELECT COUNT(DISTINCT attr_id) AS count FROM ${tableName} WHERE instance_id = @instanceId`)
        );
        return Number(statement.get({ instanceId: instance.instance_id }).count || 0);
    }

    hasRoute(instanceKey, routeKey) {
        this.ensureOpen();
        const instance = this.getInstance(instanceKey);
        return Boolean(
            instance &&
                this.getRouteStatements(instance).hasRoute.get({
                    instanceId: instance.instance_id,
                    routeKey: String(routeKey)
                })
        );
    }

    mapRouteRow(row, options = {}) {
        if (!row) {
            return null;
        }
        const sharedAttributes = options.sharedAttributes instanceof Map ? options.sharedAttributes : null;
        const sharedAttribute = sharedAttributes?.get(row.attr_id);
        if (sharedAttributes && !sharedAttribute) throw new Error(`Missing BGP route attribute ${row.attr_id}`);
        const attr =
            options.withdrawalAttributes || (sharedAttribute ? sharedAttribute.attr : parseJson(row.attr_json, {}));
        const route = {
            ...parseJson(row.nlri_json, {}),
            routeKey: row.route_key,
            persistentRouteId: Number(row.route_id),
            attrId:
                sharedAttribute?.attrId ??
                (Buffer.isBuffer(row.attr_hash) ? row.attr_hash.toString('hex') : String(row.attr_hash || '')),
            createdAtMs: Number(row.created_at_ms),
            updatedAtMs: Number(row.updated_at_ms)
        };
        const fields = [
            ['ip', row.prefix],
            ['mask', row.prefix_length],
            ['rd', row.rd],
            ['routeType', row.route_type],
            ['originatingRouterIp', row.originating_router_ip],
            ['sourceIp', row.source_ip],
            ['groupIp', row.group_ip],
            ['sourceAs', row.source_as],
            ['dqpn', row.dqpn],
            ['label', row.label],
            ['nlriEncoding', row.nlri_encoding],
            ['mpNextHop', row.mp_next_hop]
        ];
        fields.forEach(([name, value]) => {
            if (value !== null && value !== undefined) {
                route[name] = value;
            }
        });
        if (row.mp_next_hop === null && attr.attributePolicy === 'configured') route.mpNextHop = null;
        if (row.route_safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP && row.dqpn === null) route.dqpn = null;
        const leafRouteKey = BgpRoute.parseMvpnLeafRouteKey(row.route_key);
        if (leafRouteKey) route.leafRouteKey = leafRouteKey;
        if (
            row.route_safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST &&
            row.label === null &&
            attr.attributePolicy === 'configured'
        )
            route.label = null;
        if (
            row.route_type === null &&
            row.dqpn === null &&
            row.route_safi !== BgpConst.BGP_SAFI_TYPE.SAFI_QP &&
            (row.route_safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST || row.label !== null || row.rd !== null)
        ) {
            route.pathId = row.path_id;
        }
        if (options.includeAttr === false) {
            return route;
        }
        if (options.includeInlineAttributes === false) {
            route.routeAttr = attr;
            return route;
        }
        return { ...route, ...attr, routeAttr: attr };
    }

    getRoute(instanceKey, routeKey) {
        this.ensureOpen();
        const instance = this.getInstance(instanceKey);
        if (!instance) {
            return null;
        }
        return this.mapRouteRow(
            this.getRouteStatements(instance).getRoute.get({
                instanceId: instance.instance_id,
                routeKey: String(routeKey)
            })
        );
    }

    queryDetail(instanceKey, routeKey) {
        const key =
            routeKey && typeof routeKey === 'object'
                ? deriveRouteKey(routeKey, parseInstanceFamily(instanceKey))
                : routeKey;
        return this.getRoute(instanceKey, key);
    }

    deriveRouteKey(route) {
        return deriveRouteKey(route);
    }

    buildFilters(instanceId, tableName, options = {}) {
        if (!ROUTE_TABLE_NAMES.has(tableName)) {
            throw new Error(`Invalid BGP route SQLite table name: ${tableName}`);
        }
        const where = ['r.instance_id = @instanceId'];
        const params = { instanceId };
        if (options.prefixExact !== undefined && options.prefixExact !== null && options.prefixExact !== '') {
            where.push('r.prefix = @prefixExact');
            params.prefixExact = String(options.prefixExact);
        } else if (options.prefix !== undefined && options.prefix !== null && options.prefix !== '') {
            where.push('r.prefix = @prefixExact');
            params.prefixExact = String(options.prefix);
        } else if (options.prefixStart !== undefined && options.prefixStart !== null && options.prefixStart !== '') {
            params.prefixStart = String(options.prefixStart);
            params.prefixEnd = `${params.prefixStart}\uffff`;
            where.push('r.prefix >= @prefixStart AND r.prefix < @prefixEnd');
        }
        const prefixLength = nullableInteger(options.prefixLength);
        if (prefixLength !== null) {
            where.push('r.prefix_length = @prefixLength');
            params.prefixLength = prefixLength;
        }
        const routeType = nullableInteger(options.routeType);
        if (routeType !== null) {
            where.push('r.route_type = @routeType');
            params.routeType = routeType;
        }
        if (options.bestPathOnly === true) {
            where.push(`NOT EXISTS (
                SELECT 1
                  FROM ${tableName} best
                 WHERE best.instance_id = r.instance_id
                   AND best.prefix IS r.prefix
                   AND best.prefix_length IS r.prefix_length
                   AND best.rd IS r.rd
                   AND best.path_id < r.path_id
            )`);
        }
        const afterRouteId = nullableInteger(options.afterRouteId ?? options.cursor);
        if (afterRouteId !== null) {
            where.push('r.route_id > @afterRouteId');
            params.afterRouteId = afterRouteId;
        }
        return { where, params };
    }

    getDynamicStatement(key, factory) {
        let statement = this.dynamicStatements.get(key);
        if (!statement) {
            statement = factory();
            this.dynamicStatements.set(key, statement);
        }
        return statement;
    }

    queryPage(instanceKey, options = {}) {
        this.ensureOpen();
        const normalized = normalizeInstanceKey(instanceKey);
        const instance = this.getInstance(normalized);
        const page = positiveInteger(options.page, 1);
        const pageSize = positiveInteger(options.pageSize, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE);
        if (!instance) {
            return { list: [], total: 0, page, pageSize, nextCursor: null };
        }
        const { tableName } = this.getRouteTableDefinition(instance);
        const { where, params } = this.buildFilters(instance.instance_id, tableName, options);
        const hasFilter = where.length > 1;
        const useCursor = nullableInteger(options.afterRouteId ?? options.cursor) !== null;
        const countWhere = where.filter(clause => !clause.includes('route_id >'));
        const countParams = { ...params };
        delete countParams.afterRouteId;
        let total = null;
        if (options.includeTotal !== false) {
            if (!hasFilter || (countWhere.length === 1 && countWhere[0] === 'r.instance_id = @instanceId')) {
                total = Number(this.statements.findInstance.get({ instanceKey: normalized })?.route_count || 0);
            } else {
                const countKey = `${tableName}:count:${countWhere.join('|')}`;
                const countStatement = this.getDynamicStatement(countKey, () =>
                    this.db.prepare(`SELECT COUNT(*) AS total FROM ${tableName} r WHERE ${countWhere.join(' AND ')}`)
                );
                total = Number(countStatement.get(countParams).total || 0);
            }
        }
        const listKey = `${tableName}:page:${where.join('|')}`;
        const listStatement = this.getDynamicStatement(listKey, () =>
            this.db.prepare(`${this.routeSelectSql(tableName)}
                 WHERE ${where.join(' AND ')}
                 ORDER BY r.route_id
                 LIMIT @limit OFFSET @offset`)
        );
        const rows = listStatement.all({
            ...params,
            limit: pageSize + 1,
            offset: useCursor ? 0 : (page - 1) * pageSize
        });
        const hasMore = rows.length > pageSize;
        const pageRows = hasMore ? rows.slice(0, pageSize) : rows;
        return {
            list: pageRows.map(row => this.mapRouteRow(row)),
            total,
            page,
            pageSize,
            nextCursor: hasMore && pageRows.length > 0 ? Number(pageRows[pageRows.length - 1].route_id) : null
        };
    }

    queryRoutes(query = {}) {
        return this.queryPage(query.instanceKey, query);
    }

    queryPrefix(instanceKey, prefix, options = {}) {
        return this.queryPage(instanceKey, { ...options, prefixExact: prefix });
    }

    *iterateRouteKeys(instanceKey) {
        this.ensureOpen();
        const instance = this.getInstance(instanceKey);
        if (!instance) {
            return;
        }
        for (const row of this.getRouteStatements(instance).iterateKeys.iterate({ instanceId: instance.instance_id })) {
            yield row.route_key;
        }
    }

    getIterationStatement(instance, options = {}, orderBy = 'route') {
        const { tableName } = this.getRouteTableDefinition(instance);
        const { where, params } = this.buildFilters(instance.instance_id, tableName, options);
        const orderSql = orderBy === 'attr' ? 'r.attr_id, r.route_id' : 'r.route_id';
        const key = `${tableName}:iterate:${orderBy}:${where.join('|')}`;
        const statement = this.getDynamicStatement(key, () =>
            this.db.prepare(`${this.routeSelectSql(tableName)} WHERE ${where.join(' AND ')} ORDER BY ${orderSql}`)
        );
        return { statement, params };
    }

    *iterateRoutes(instanceKey, options = {}) {
        this.ensureOpen();
        const instance = this.getInstance(instanceKey);
        if (!instance) {
            return;
        }
        const { statement, params } = this.getIterationStatement(instance, options);
        for (const row of statement.iterate(params)) {
            yield this.mapRouteRow(row);
        }
    }

    *iterateRouteBatches(instanceKey, options = {}) {
        const batchSize = positiveInteger(options.batchSize, DEFAULT_ITERATION_BATCH_SIZE, MAX_ITERATION_BATCH_SIZE);
        let batch = [];
        for (const route of this.iterateRoutes(instanceKey, options)) {
            batch.push(route);
            if (batch.length >= batchSize) {
                yield batch;
                batch = [];
            }
        }
        if (batch.length > 0) {
            yield batch;
        }
    }

    *iterateAttrGroups(instanceKey, options = {}) {
        this.ensureOpen();
        const instance = this.getInstance(instanceKey);
        if (!instance) {
            return;
        }
        const batchSize = positiveInteger(options.batchSize, DEFAULT_ITERATION_BATCH_SIZE, MAX_ITERATION_BATCH_SIZE);
        const { statement, params } = this.getIterationStatement(instance, options, 'attr');
        let currentAttrId = null;
        let currentAttr = null;
        let routes = [];
        let chunkIndex = 0;
        for (const row of statement.iterate(params)) {
            const attrId = Number(row.attr_id);
            if (currentAttrId !== null && (attrId !== currentAttrId || routes.length >= batchSize)) {
                yield { attrId: currentAttrId, attr: currentAttr, routes, chunkIndex };
                if (attrId !== currentAttrId) {
                    chunkIndex = 0;
                } else {
                    chunkIndex += 1;
                }
                routes = [];
            }
            if (attrId !== currentAttrId) {
                currentAttrId = attrId;
                currentAttr = parseJson(row.attr_json, {});
            }
            routes.push(this.mapRouteRow(row, { includeAttr: false }));
        }
        if (routes.length > 0) {
            yield { attrId: currentAttrId, attr: currentAttr, routes, chunkIndex };
        }
    }

    createRouteMap(instanceKey, options = {}) {
        this.ensureOpen();
        return new BgpRouteMapFacade(this, instanceKey, options);
    }

    cleanupOrphanCandidates(limit = MAX_ORPHAN_BATCH_SIZE) {
        this.assertWritable();
        const batchSize = positiveInteger(limit, MAX_ORPHAN_BATCH_SIZE, MAX_ORPHAN_BATCH_SIZE);
        let deleted = 0;
        let changes;
        do {
            changes = this.statements.deleteCandidateOrphanAttributes.run({ limit: batchSize }).changes;
            deleted += changes;
        } while (changes >= batchSize);
        this.statements.clearOrphanCandidates.run();
        return deleted;
    }

    sweepOrphanAttributes(limit = DEFAULT_ORPHAN_SWEEP_SIZE) {
        this.assertWritable();
        return this.statements.deleteOrphanAttributes.run({
            limit: positiveInteger(limit, DEFAULT_ORPHAN_SWEEP_SIZE, MAX_ORPHAN_BATCH_SIZE)
        }).changes;
    }

    getStatus() {
        this.ensureOpen();
        const fileSize = this.dbPath !== ':memory:' && fs.existsSync(this.dbPath) ? fs.statSync(this.dbPath).size : 0;
        const walPath = `${this.dbPath}-wal`;
        const walSize = this.dbPath !== ':memory:' && fs.existsSync(walPath) ? fs.statSync(walPath).size : 0;
        return {
            ready: true,
            dbPath: this.dbPath,
            schemaVersion: this.db.pragma('user_version', { simple: true }),
            journalMode: this.db.pragma('journal_mode', { simple: true }),
            instances: Number(this.statements.countInstances.get().count || 0),
            routes: Number(this.statements.sumRoutes.get().count || 0),
            attributes: Number(this.statements.countAttributes.get().count || 0),
            fileSize,
            walSize,
            totalSize: fileSize + walSize
        };
    }

    checkpoint(mode = 'PASSIVE') {
        this.ensureOpen();
        if (this.readOnly || this.dbPath === ':memory:') {
            return null;
        }
        const normalized = String(mode).toUpperCase();
        if (!['PASSIVE', 'FULL', 'RESTART', 'TRUNCATE'].includes(normalized)) {
            throw new Error(`Unsupported SQLite checkpoint mode: ${mode}`);
        }
        return this.db.pragma(`wal_checkpoint(${normalized})`);
    }

    close() {
        if (!this.db) {
            return;
        }
        if (!this.readOnly && this.dbPath !== ':memory:') {
            this.checkpoint('PASSIVE');
        }
        this.db.close();
        this.db = null;
        this.statements = null;
        this.instances.clear();
        this.routeStatements.clear();
        this.dynamicStatements.clear();
    }
}

BgpRouteSqliteStore.SCHEMA_VERSION = SCHEMA_VERSION;
BgpRouteSqliteStore.ROUTE_TABLE_DEFINITIONS = ROUTE_TABLE_DEFINITIONS;
BgpRouteSqliteStore.BgpRouteMapFacade = BgpRouteMapFacade;

module.exports = BgpRouteSqliteStore;
module.exports.BgpRouteSqliteStore = BgpRouteSqliteStore;
module.exports.BgpRouteMapFacade = BgpRouteMapFacade;
