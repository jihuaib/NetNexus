const { BGP_AS_PATH_TYPE: TYPE, BGP_PEER_TYPE: PEER, BGP_PATH_ATTR: ATTR } = require('../../../const/bgpConst');
const { isConfederation, normalizeAsPathSegmentType, reconstructLegacyAsPath } = require('../bgpAsPath');
const { parsePathAttributes } = require('../bgpPacketParser');

function isConfederationExternal(session) {
    return Boolean(session.confederationId) && session.peerType === PEER.PEER_TYPE_EBGP;
}

function configuredSegments(asPath, segmentType) {
    const asNumbers = String(asPath || '')
        .trim()
        .split(/\s+/)
        .map(token => parseInt(token, 10))
        .filter(Number.isFinite);
    const type = normalizeAsPathSegmentType(segmentType);
    return asNumbers.length ? [{ type, asNumbers }] : [];
}

function outboundAsPath(session, routeAttr) {
    let segments = routeAttr.segments ?? configuredSegments(routeAttr.asPath, routeAttr.segmentType);
    // RFC 5065 section 4.1: strip member ASNs even when the test disables prepending.
    const external = isConfederationExternal(session);
    if (external) segments = segments.filter(segment => !isConfederation(segment));
    const memberPeer = session.peerType === PEER.PEER_TYPE_CONFED_EBGP;
    if (routeAttr.prependLocalAs === false || (!memberPeer && session.peerType !== PEER.PEER_TYPE_EBGP))
        return segments;

    const type = memberPeer ? TYPE.AS_CONFED_SEQUENCE : TYPE.AS_SEQUENCE;
    const asn = Number(external ? (session.advertisedAs ?? session.confederationId) : session.localAs);
    const first = segments[0];
    // Preserve explicit segment boundaries; legacy flat paths keep their original chunking.
    const flatPath = !session.confederationId && !routeAttr.segments;
    if (first?.type === type && (flatPath || first.asNumbers.length < 255))
        return [{ type, asNumbers: [asn, ...first.asNumbers] }, ...segments.slice(1)];
    return [{ type, asNumbers: [asn] }, ...segments];
}

// MRT stores mixed paths as raw four-octet attributes. Decode those and custom
// attribute batches before applying the same per-neighbor policy as tree nodes.
function prepareConfederationAttributes(session, entries) {
    if (!session.confederationId || !entries.some(entry => entry.type === 'custom')) return entries;
    const result = [];
    let as4Path;
    for (const entry of entries) {
        if (entry.type !== 'custom') {
            result.push(entry);
            continue;
        }
        const bytes = session.processCustomPkt(entry.value);
        const { pathAttributes, errors } = parsePathAttributes(bytes, 0, bytes.length);
        if (errors.length) throw new Error(`联盟模式无法解析自定义路径属性：${errors.join(', ')}`);
        for (const attr of pathAttributes) {
            if (attr.typeCode === ATTR.AS_PATH || attr.typeCode === ATTR.AS4_PATH) {
                if (!attr.valid) throw new Error(`联盟模式无法解析 AS 路径：${attr.errors.join(', ')}`);
                if (attr.typeCode === ATTR.AS_PATH) result.push({ type: 'asPath', segments: attr.segments });
                else as4Path = attr.segments;
            } else if (attr.typeCode !== ATTR.LOCAL_PREF || !isConfederationExternal(session)) {
                result.push({ type: 'raw', attr });
            }
        }
    }
    // AS4_PATH is regenerated for legacy neighbors only, from the reconstructed
    // path. Never forward a standalone raw AS4_PATH containing member numbers.
    if (as4Path) {
        const index = result.findIndex(entry => entry.type === 'asPath');
        if (index >= 0) {
            const entry = result[index];
            const segments = entry.segments ?? configuredSegments(entry.value, entry.segmentType);
            result[index] = { ...entry, segments: reconstructLegacyAsPath(segments, as4Path) };
        }
    }
    return result;
}

module.exports = { isConfederationExternal, outboundAsPath, prepareConfederationAttributes };
