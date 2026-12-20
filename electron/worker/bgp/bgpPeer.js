const {
    MAX_AS2,
    OCTET_BITS,
    MPLS_LABEL_SHIFT,
    MPLS_BOTTOM_OF_STACK,
    QP_TLV,
    PREFIX_SID_TLV,
    SID_INFORMATION_SUB_TLV,
    SID_STRUCTURE_SUB_SUB_TLV
} = require('../../utils/bgp/bgpWire');
const BgpConst = require('../../const/bgpConst');
const { encodeVpnNlri, encodeEvpnNlri, encodeVpnNextHop } = require('../../utils/bgp/simulator/bgpVpnEvpn');
const { encodeBgpLsNlri } = require('../../utils/bgp/simulator/bgpLs');
const { encodeBgpLsAttribute } = require('../../utils/bgp/bgpLsAttribute');
const { encodeSrPolicyNlri, encodeSrPolicyTunnel } = require('../../utils/bgp/addressFamily/srPolicy');
const { writeUInt32, ipToBytes, writeUInt16, writeUInt24 } = require('../../utils/ipUtils');
const { getIpType, getAddrFamilyType } = require('../../utils/bgp/bgpUtils');
const { isConfederation } = require('../../utils/bgp/bgpAsPath');
const {
    isConfederationExternal,
    outboundAsPath,
    prepareConfederationAttributes
} = require('../../utils/bgp/simulator/bgpOutboundAsPath');
const { extCommunitiesToBytes } = require('../../utils/bgp/bgpEncoding');
const { encodeUnreachabilityNlri } = require('../../utils/bgp/addressFamily/unreachability');
const { encodeMdtNlri } = require('../../utils/bgp/addressFamily/mdt');
const { encodeMvpnNlri } = require('../../utils/bgp/addressFamily/mvpn');

const logger = require('../../log/logger');
const CommonUtils = require('../../utils/commonUtils');
const { canonicalizeAttr, isImmutableCanonicalAttr } = require('./bgpPathAttrStore');
const BgpRoute = require('./bgpRoute');
const { ATTRIBUTE_DEFAULTS } = require('../../utils/bgp/bgpAttributeRegistry');
const { encodeExtendedCommunities } = require('../../../shared/bgpExtendedCommunities');

const MAX_ASNS_PER_SEGMENT = 255;
const MAX_SHORT_ATTRIBUTE_BYTES = 255;
const MAX_QP_NLRI_BYTES = 255;
const MAX_DQPN_ONE_OCTET = 0xff;
const MAX_DQPN_TWO_OCTETS = 0xffff;
const MAX_DQPN = 0xffffff;
const VPN_IPV6_NEXT_HOP_BYTES = BgpConst.BGP_RD_LEN + BgpConst.IPV6_HOST_BYTE_LEN;
const MP_REACH_RESERVED = 0;
const SID_RESERVED = 0;
const SID_FLAGS_NONE = 0;

const MAX_PENDING_ROUTE_STREAM_ROUTES = 2000;
const MAX_CONFIGURED_ATTRIBUTE_CACHE_ENTRIES = 64;

function encodeAsPathSegments(segments, use4ByteAsn) {
    const bytes = [];
    for (const { type, asNumbers } of segments) {
        for (let index = 0; index < asNumbers.length; index += MAX_ASNS_PER_SEGMENT) {
            const segment = asNumbers.slice(index, index + MAX_ASNS_PER_SEGMENT);
            bytes.push(type, segment.length);
            for (const asn of segment)
                bytes.push(
                    ...(use4ByteAsn ? writeUInt32(asn) : writeUInt16(asn > MAX_AS2 ? BgpConst.BGP_AS_TRANS : asn))
                );
        }
    }
    return bytes;
}

function parseRouteCommunities(communities) {
    if (!Array.isArray(communities) || communities.length === 0) return null;
    const communityBytes = [];
    for (const comm of communities) {
        if (typeof comm === 'string' && comm.includes(':')) {
            const [asn, value] = comm.split(':').map(x => parseInt(x, 10));
            if (!isNaN(asn) && !isNaN(value)) {
                communityBytes.push(...writeUInt16(asn));
                communityBytes.push(...writeUInt16(value));
            }
        }
    }
    return communityBytes.length === 0 ? null : Buffer.from(communityBytes);
}

function encodeQpDqpn(dqpn) {
    if (!Number.isInteger(dqpn) || dqpn < 0 || dqpn > MAX_DQPN) {
        throw new Error(`DQPN ${dqpn} exceeds supported 24-bit range`);
    }

    const bytes =
        dqpn <= MAX_DQPN_ONE_OCTET ? [dqpn] : dqpn <= MAX_DQPN_TWO_OCTETS ? writeUInt16(dqpn) : writeUInt24(dqpn);
    return { bitLength: bytes.length * OCTET_BITS, bytes };
}

function normalizeMplsLabel(label) {
    const value = Number(label);
    if (!Number.isInteger(value) || value < 0 || value > BgpConst.BGP_MPLS_LABEL_MAX) {
        throw new Error(`MPLS label ${label} exceeds supported 20-bit range`);
    }

    return value;
}

function encodeMplsLabel(label, bottom = true) {
    const value = (normalizeMplsLabel(label) << MPLS_LABEL_SHIFT) | (bottom ? MPLS_BOTTOM_OF_STACK : 0);
    return writeUInt24(value);
}

class BgpPeer {
    constructor(session, instance) {
        this.peerState = BgpConst.BGP_PEER_STATE.IDLE;
        this.session = session;
        this.instance = instance;
        this.configuredAttributeEncodingCache = new Map();
        this.immutableConfiguredAttributeEncodings = new WeakMap();
        this.immutableOutboundAttributeKeys = new WeakMap();
        this.ipv6NextHopEncodingCache = new Map();
    }

    changePeerState(state) {
        if (state !== BgpConst.BGP_PEER_STATE.IDLE) {
            if (this.peerState === BgpConst.BGP_PEER_STATE.NO_NEG) {
                return;
            }
        }

        logger.info(
            `peer ${this.session.peerIp} fsm state ${BgpConst.BGP_PEER_STATE_NAME[this.peerState]} -> ${BgpConst.BGP_PEER_STATE_NAME[state]}`
        );

        this.peerState = state;
        if (state === BgpConst.BGP_PEER_STATE.ESTABLISHED) {
            this.resyncRequested = false;
        }

        const peerInfo = this.getPeerInfo();

        // 发送状态变更事件
        this.session.messageHandler.sendEvent(BgpConst.BGP_EVT_TYPES.BGP_PEER_CHANGE, { data: peerInfo });
    }

    resetPeer() {
        logger.info(
            `peer ${this.session.peerIp} fsm state ${BgpConst.BGP_PEER_STATE_NAME[this.peerState]} -> ${BgpConst.BGP_PEER_STATE_NAME[BgpConst.BGP_PEER_STATE.IDLE]}`
        );

        this.peerState = BgpConst.BGP_PEER_STATE.IDLE;

        const peerInfo = this.getPeerInfo();

        // 发送状态变更事件
        this.session.messageHandler.sendEvent(BgpConst.BGP_EVT_TYPES.BGP_PEER_CHANGE, { data: peerInfo });
    }

    getAddPathNegotiationInfo() {
        if (!this.isIpUnicastFamily()) {
            return {
                addPathSendEnabled: false,
                addPathReceiveEnabled: false
            };
        }

        const addPathSendEnabled =
            typeof this.session.isAddPathSendEnabled === 'function' &&
            this.session.isAddPathSendEnabled(this.instance.afi, this.instance.safi);
        const addPathReceiveEnabled =
            typeof this.session.isAddPathReceiveEnabled === 'function' &&
            this.session.isAddPathReceiveEnabled(this.instance.afi, this.instance.safi);

        return {
            addPathSendEnabled,
            addPathReceiveEnabled
        };
    }

    getPeerInfo() {
        const addressFamily = getAddrFamilyType(this.instance.afi, this.instance.safi);
        const addPathInfo = this.getAddPathNegotiationInfo();
        return {
            vrfIndex: this.instance.vrfIndex,
            localIp: this.session.localIp,
            localAs: this.session.localAs,
            advertisedAs: this.session.advertisedAs ?? this.session.localAs,
            confederationId: this.session.confederationId || 0,
            peerIp: this.session.peerIp,
            peerAs: this.session.peerAs,
            routerId: this.session.routerId,
            peerState: BgpConst.BGP_PEER_STATE_NAME[this.peerState],
            addressFamily: addressFamily,
            peerType: this.session.peerType,
            ...addPathInfo
        };
    }

    getQpNextHop(route) {
        const routeAttr = this.getRouteAttr(route);
        return `${routeAttr.nextHop || this.session.localIp}`;
    }

    getRouteAttr(route) {
        return this.instance.getRouteAttr(route) || {};
    }

    isIpUnicastFamily() {
        return (
            (this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 ||
                this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6) &&
            (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST ||
                (this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 &&
                    this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST))
        );
    }

    shouldSendAddPath() {
        return (
            this.isIpUnicastFamily() &&
            typeof this.session.isAddPathSendEnabled === 'function' &&
            this.session.isAddPathSendEnabled(this.instance.afi, this.instance.safi)
        );
    }

    getRoutePathId(route) {
        return BgpRoute.normalizePathId(route?.pathId);
    }

    getRouteUnicastPrefixKey(route) {
        if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST) {
            return BgpRoute.makeKey(route?.ip, route?.mask);
        }
        return BgpRoute.makeUnicastPrefixKey(route?.rd, route?.ip, route?.mask);
    }

    buildIpPrefixNlri(route, includePathId = false) {
        const prefixBytes = ipToBytes(route.ip);
        const prefixLength = Math.ceil(route.mask / OCTET_BITS);
        const nlri = [];
        if (includePathId) {
            nlri.push(...writeUInt32(this.getRoutePathId(route)));
        }
        nlri.push(route.mask);
        nlri.push(...prefixBytes.slice(0, prefixLength));
        return nlri;
    }

    getOutboundRoutes() {
        const routes = Array.from(this.instance.routeMap.values());
        if (!this.isIpUnicastFamily() || this.shouldSendAddPath()) {
            return routes;
        }

        const selectedRoutes = new Map();
        routes.forEach(route => {
            const prefixKey = this.getRouteUnicastPrefixKey(route);
            const selectedRoute = selectedRoutes.get(prefixKey);
            if (!selectedRoute || this.getRoutePathId(route) < this.getRoutePathId(selectedRoute)) {
                selectedRoutes.set(prefixKey, route);
            }
        });
        return Array.from(selectedRoutes.values());
    }

    getWithdrawnRoutes(routes) {
        if (!this.isIpUnicastFamily() || this.shouldSendAddPath()) {
            return routes;
        }

        const withdrawnRoutes = new Map();
        routes.forEach(route => {
            const prefixKey = this.getRouteUnicastPrefixKey(route);
            const remaining = this.instance.routeMap.queryPrefix(route.ip, {
                prefixLength: route.mask,
                rd:
                    this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST
                        ? undefined
                        : BgpRoute.normalizeRd(route.rd),
                pageSize: 1,
                includeTotal: false
            });
            const hasRemainingRoute = remaining.list.length > 0;
            if ((route._forceWithdraw || !hasRemainingRoute) && !withdrawnRoutes.has(prefixKey)) {
                withdrawnRoutes.set(prefixKey, route);
            }
        });
        return Array.from(withdrawnRoutes.values());
    }

    getOriginValue(origin) {
        if (origin === undefined || origin === null || origin === '') {
            return ATTRIBUTE_DEFAULTS.origin.value;
        }

        if (typeof origin === 'string') {
            return { IGP: 0, EGP: 1, INCOMPLETE: 2 }[origin] ?? ATTRIBUTE_DEFAULTS.origin.value;
        }

        return origin;
    }

    usesFourOctetAs() {
        const local = this.session.localCapFlags;
        // Offline encoders can supply just the effective local capability mask.
        const remote = this.session.peerCapFlags ?? local;
        return Boolean(local & remote & BgpConst.BGP_CAP_FLAGS.FOUR_OCTET_AS);
    }

    buildAsPathAttribute(routeAttr) {
        const segments = outboundAsPath(this.session, routeAttr);
        const fourOctet = this.usesFourOctetAs();
        const flags = BgpConst.BGP_PATH_ATTR_FLAGS;
        const types = BgpConst.BGP_PATH_ATTR;
        const path = this.buildPathAttribute(
            types.AS_PATH,
            flags.TRANSITIVE,
            encodeAsPathSegments(segments, fourOctet)
        );
        if (fourOctet) return path;
        // RFC 6793 §4.2.2 excludes confederation segments from AS4_PATH.
        const as4Segments = segments.filter(segment => !isConfederation(segment));
        if (as4Segments.some(segment => segment.asNumbers.some(asn => asn > MAX_AS2))) {
            path.push(
                ...this.buildPathAttribute(
                    types.AS4_PATH,
                    flags.OPTIONAL | flags.TRANSITIVE,
                    encodeAsPathSegments(as4Segments, true)
                )
            );
        }
        return path;
    }

    buildLocalPrefAttribute(routeAttr) {
        const peers = BgpConst.BGP_PEER_TYPE;
        const internal =
            this.session.peerType === peers.PEER_TYPE_IBGP ||
            this.session.peerType === peers.PEER_TYPE_CONFED_IBGP ||
            this.session.peerType === peers.PEER_TYPE_CONFED_EBGP;
        if (routeAttr.attributePolicy === 'configured') {
            if (!routeAttr.configuredAttributes?.includes('localPref') || isConfederationExternal(this.session))
                return [];
        } else if (!internal) return [];

        return this.buildPathAttribute(
            BgpConst.BGP_PATH_ATTR.LOCAL_PREF,
            BgpConst.BGP_PATH_ATTR_FLAGS.TRANSITIVE,
            writeUInt32(routeAttr.localPref ?? ATTRIBUTE_DEFAULTS.localPref.value)
        );
    }

    getDefaultSrv6EndpointBehavior() {
        return this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4
            ? ATTRIBUTE_DEFAULTS.srv6.endpointBehavior
            : BgpConst.BGP_SRV6_ENDPOINT_BEHAVIOR.END_DT6;
    }

    buildSrv6PrefixSidAttribute(routeAttr) {
        if (!routeAttr.srv6Sid) {
            return [];
        }

        return this.buildPathAttribute(
            BgpConst.BGP_PATH_ATTR.PREFIX_SID,
            BgpConst.BGP_PATH_ATTR_FLAGS.OPTIONAL | BgpConst.BGP_PATH_ATTR_FLAGS.TRANSITIVE,
            this.buildSrv6ServiceTlv('l3', routeAttr)
        );
    }

    buildSrv6ServiceTlv(serviceType, routeAttr) {
        const sidBytes = ipToBytes(`${routeAttr.srv6Sid}`);
        if (sidBytes.length !== BgpConst.IPV6_HOST_BYTE_LEN) {
            throw new Error(`SRv6 SID must be IPv6 address: ${routeAttr.srv6Sid}`);
        }

        const endpointBehavior = routeAttr.srv6EndpointBehavior ?? this.getDefaultSrv6EndpointBehavior();
        const structureFields = [
            'locatorBlockLength',
            'locatorNodeLength',
            'functionLength',
            'argumentLength',
            'transpositionLength',
            'transpositionOffset'
        ];
        const structureValues =
            routeAttr.attributePolicy === 'configured'
                ? structureFields.map(key => {
                      const value = routeAttr.srv6SidStructure?.[key];
                      if (!Number.isInteger(value) || value < 0 || value > BgpConst.IPV6_HOST_LEN)
                          throw new Error(`SRv6 SID结构字段 ${key} 无效`);
                      return value;
                  })
                : structureFields.map(key => ATTRIBUTE_DEFAULTS.srv6[key]);
        const sidStructureSubSubTlv = [
            SID_STRUCTURE_SUB_SUB_TLV,
            ...writeUInt16(structureValues.length),
            ...structureValues
        ];
        const sidInformationValue = [
            SID_RESERVED,
            ...sidBytes,
            SID_FLAGS_NONE,
            ...writeUInt16(endpointBehavior),
            SID_RESERVED,
            ...sidStructureSubSubTlv
        ];
        const sidInformationSubTlv = [
            SID_INFORMATION_SUB_TLV,
            ...writeUInt16(sidInformationValue.length),
            ...sidInformationValue
        ];
        const serviceTlvValue = [SID_RESERVED, ...sidInformationSubTlv];
        return [
            serviceType === 'l2' ? PREFIX_SID_TLV.SRV6_L2_SERVICE : PREFIX_SID_TLV.SRV6_L3_SERVICE,
            ...writeUInt16(serviceTlvValue.length),
            ...serviceTlvValue
        ];
    }

    buildEvpnSrv6PrefixSidAttribute(entries) {
        return this.buildPathAttribute(
            BgpConst.BGP_PATH_ATTR.PREFIX_SID,
            BgpConst.BGP_PATH_ATTR_FLAGS.OPTIONAL | BgpConst.BGP_PATH_ATTR_FLAGS.TRANSITIVE,
            entries.flatMap(entry =>
                this.buildSrv6ServiceTlv(entry.type === 'srv6L2' ? 'l2' : 'l3', {
                    attributePolicy: 'configured',
                    srv6Sid: entry.value,
                    srv6EndpointBehavior: entry.srv6EndpointBehavior,
                    srv6SidStructure: entry.srv6SidStructure
                })
            )
        );
    }

    getConfiguredIpv4NextHop() {
        if (getIpType(this.session.localIp) === BgpConst.IP_TYPE.IPV4) return this.session.localIp;
        if (getIpType(this.session.routerId) === BgpConst.IP_TYPE.IPV4) return this.session.routerId;
        throw new Error('NEXT_HOP自动模式需要IPv4本地地址或Router ID，请配置固定值');
    }

    buildAggregatorAttribute({ as, ip }) {
        const flags = BgpConst.BGP_PATH_ATTR_FLAGS.OPTIONAL | BgpConst.BGP_PATH_ATTR_FLAGS.TRANSITIVE;
        const types = BgpConst.BGP_PATH_ATTR;
        const address = ipToBytes(ip);
        if (this.usesFourOctetAs())
            return this.buildPathAttribute(types.AGGREGATOR, flags, [...writeUInt32(as), ...address]);
        if (as <= MAX_AS2) return this.buildPathAttribute(types.AGGREGATOR, flags, [...writeUInt16(as), ...address]);

        // RFC 6793 §4.2.2 preserves a non-mappable ASN across a two-octet peer.
        return [
            ...this.buildPathAttribute(types.AGGREGATOR, flags, [...writeUInt16(BgpConst.BGP_AS_TRANS), ...address]),
            ...this.buildPathAttribute(types.AS4_AGGREGATOR, flags, [...writeUInt32(as), ...address])
        ];
    }

    buildConfiguredPathAttribute(entry) {
        const flags = BgpConst.BGP_PATH_ATTR_FLAGS;
        const types = BgpConst.BGP_PATH_ATTR;
        const configured = { attributePolicy: 'configured', configuredAttributes: [entry.type] };
        switch (entry.type) {
            case 'origin':
                return this.buildPathAttribute(types.ORIGIN, flags.TRANSITIVE, [entry.value]);
            case 'asPath':
                return this.buildAsPathAttribute({
                    asPath: entry.value,
                    segments: entry.segments,
                    segmentType: entry.segmentType,
                    prependLocalAs: entry.prependLocalAs
                });
            case 'nextHop':
                return this.buildPathAttribute(
                    types.NEXT_HOP,
                    flags.TRANSITIVE,
                    ipToBytes(entry.value || this.getConfiguredIpv4NextHop())
                );
            case 'med':
                return this.buildPathAttribute(types.MED, flags.OPTIONAL, writeUInt32(entry.value));
            case 'localPref':
                return this.buildLocalPrefAttribute({ ...configured, localPref: entry.value });
            case 'atomicAggregate':
                return this.buildPathAttribute(types.ATOMIC_AGGREGATE, flags.TRANSITIVE, []);
            case 'aggregator':
                return this.buildAggregatorAttribute(entry.value);
            case 'originatorId':
                return this.buildPathAttribute(types.ORIGINATOR_ID, flags.OPTIONAL, ipToBytes(entry.value));
            case 'clusterList':
                return this.buildPathAttribute(types.CLUSTER_LIST, flags.OPTIONAL, entry.value.flatMap(ipToBytes));
            case 'communities':
                return this.buildPathAttribute(
                    types.COMMUNITY,
                    flags.OPTIONAL | flags.TRANSITIVE,
                    Array.from(parseRouteCommunities(entry.value) || [])
                );
            case 'extendedCommunities':
                return this.buildPathAttribute(
                    types.EXTENDED_COMMUNITIES,
                    flags.OPTIONAL | flags.TRANSITIVE,
                    encodeExtendedCommunities(entry.value)
                );
            // Previously generated snapshots may still contain an RT descriptor.
            case 'rt': {
                const bytes = Buffer.concat(
                    String(entry.value || '')
                        .trim()
                        .split(/\s+/)
                        .filter(Boolean)
                        .map(value => extCommunitiesToBytes(BgpConst.EXT_COMMUNITY_SUB_TYPE.RT, value))
                );
                return this.buildPathAttribute(
                    types.EXTENDED_COMMUNITIES,
                    flags.OPTIONAL | flags.EXTENDED_LENGTH | flags.TRANSITIVE,
                    bytes
                );
            }
            case 'srPolicy':
                return Array.from(encodeSrPolicyTunnel(entry.value));
            case 'bgpLs':
                return this.buildPathAttribute(types.BGP_LS, flags.OPTIONAL, encodeBgpLsAttribute(entry.value));
            case 'custom':
                return Array.from(this.session.processCustomPkt(entry.value));
            case 'raw':
                return this.buildPathAttribute(entry.attr.typeCode, entry.attr.flags, entry.attr.value);
            case 'srv6':
                return this.buildSrv6PrefixSidAttribute({
                    ...configured,
                    srv6Sid: entry.value,
                    srv6EndpointBehavior: entry.srv6EndpointBehavior,
                    srv6SidStructure: entry.srv6SidStructure
                });
            default:
                throw new Error(`Unsupported configured path attribute: ${entry.type}`);
        }
    }

    buildRoutePathAttributes(route, options = {}) {
        const routeAttr = this.getRouteAttr(route);
        if (routeAttr.attributePolicy === 'configured') {
            let entries = routeAttr.pathAttributes || [];
            if (routeAttr.bgpLs?.length && !entries.some(entry => entry.type === 'bgpLs')) {
                entries = [...entries, { type: 'bgpLs', value: routeAttr.bgpLs }];
            }
            // Key by the actual descriptors and all peer values used by their
            // encoders: route attributes and session configuration are mutable.
            // Preserve descriptor order, including repeated attribute types.
            const sessionKey = JSON.stringify([
                this.session.localAs,
                this.session.advertisedAs,
                this.session.confederationId,
                this.session.peerType,
                this.session.localCapFlags,
                this.session.peerCapFlags,
                this.session.localIp,
                this.session.routerId,
                this.instance.afi
            ]);
            const immutable = isImmutableCanonicalAttr(routeAttr);
            const immutableCached = immutable && this.immutableConfiguredAttributeEncodings.get(routeAttr);
            if (immutableCached?.sessionKey === sessionKey) return immutableCached.encoded.slice();
            const cacheKey = `${sessionKey}:${JSON.stringify(entries)}`;
            const cached = this.configuredAttributeEncodingCache.get(cacheKey);
            if (cached) {
                if (immutable)
                    this.immutableConfiguredAttributeEncodings.set(routeAttr, { sessionKey, encoded: cached });
                return cached.slice();
            }
            entries = prepareConfederationAttributes(this.session, entries);
            const services = entries.filter(entry => ['srv6L2', 'srv6L3'].includes(entry.type));
            const encoded = entries.flatMap(entry =>
                services.includes(entry)
                    ? entry === services[0]
                        ? this.buildEvpnSrv6PrefixSidAttribute(services)
                        : []
                    : this.buildConfiguredPathAttribute(entry)
            );
            if (
                this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY &&
                !routeAttr.configuredAttributes?.includes('localPref')
            )
                encoded.push(...this.buildLocalPrefAttribute({}));
            if (encoded.length <= BgpConst.BGP_MAX_PKT_SIZE) {
                if (this.configuredAttributeEncodingCache.size >= MAX_CONFIGURED_ATTRIBUTE_CACHE_ENTRIES)
                    this.configuredAttributeEncodingCache.delete(
                        this.configuredAttributeEncodingCache.keys().next().value
                    );
                this.configuredAttributeEncodingCache.set(cacheKey, encoded);
                if (immutable) this.immutableConfiguredAttributeEncodings.set(routeAttr, { sessionKey, encoded });
            }
            // MP_REACH is appended by the packet builder; cached bytes must
            // remain isolated from that append and from callers' mutations.
            return encoded.slice();
        }
        const origin = [this.getOriginValue(routeAttr.origin)];
        const med = routeAttr.med ?? ATTRIBUTE_DEFAULTS.med.value;
        const pathAttr = [
            ...this.buildPathAttribute(BgpConst.BGP_PATH_ATTR.ORIGIN, BgpConst.BGP_PATH_ATTR_FLAGS.TRANSITIVE, origin),
            ...this.buildAsPathAttribute(routeAttr)
        ];

        if (options.includeIpv4NextHop) {
            const nextHop = routeAttr.nextHop || this.session.localIp;
            pathAttr.push(
                ...this.buildPathAttribute(
                    BgpConst.BGP_PATH_ATTR.NEXT_HOP,
                    BgpConst.BGP_PATH_ATTR_FLAGS.TRANSITIVE,
                    ipToBytes(nextHop)
                )
            );
        }

        if (routeAttr.attributePolicy !== 'configured' || routeAttr.configuredAttributes?.includes('med')) {
            pathAttr.push(
                ...this.buildPathAttribute(
                    BgpConst.BGP_PATH_ATTR.MED,
                    BgpConst.BGP_PATH_ATTR_FLAGS.OPTIONAL,
                    writeUInt32(med)
                )
            );
        }
        pathAttr.push(...this.buildLocalPrefAttribute(routeAttr));

        const communityBytes = parseRouteCommunities(routeAttr.communities);
        if (communityBytes) {
            pathAttr.push(
                ...this.buildPathAttribute(
                    BgpConst.BGP_PATH_ATTR.COMMUNITY,
                    BgpConst.BGP_PATH_ATTR_FLAGS.OPTIONAL | BgpConst.BGP_PATH_ATTR_FLAGS.TRANSITIVE,
                    Array.from(communityBytes)
                )
            );
        }

        if (routeAttr.customAttr?.trim()) {
            const entries = prepareConfederationAttributes(this.session, [
                { type: 'custom', value: routeAttr.customAttr }
            ]);
            for (const entry of entries) pathAttr.push(...this.buildConfiguredPathAttribute(entry));
        }

        const extendedCommunities = [
            ...(routeAttr.extendedCommunities || []),
            ...(routeAttr.rt?.trim()
                ? routeAttr.rt
                      .trim()
                      .split(/\s+/)
                      .map(rt => `rt:${rt}`)
                : [])
        ];
        if (extendedCommunities.length) {
            pathAttr.push(
                ...this.buildPathAttribute(
                    BgpConst.BGP_PATH_ATTR.EXTENDED_COMMUNITIES,
                    BgpConst.BGP_PATH_ATTR_FLAGS.OPTIONAL |
                        BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH |
                        BgpConst.BGP_PATH_ATTR_FLAGS.TRANSITIVE,
                    encodeExtendedCommunities(extendedCommunities)
                )
            );
        }

        if (routeAttr.bgpLs?.length) {
            pathAttr.push(...this.buildConfiguredPathAttribute({ type: 'bgpLs', value: routeAttr.bgpLs }));
        }
        pathAttr.push(...this.buildSrv6PrefixSidAttribute(routeAttr));

        return pathAttr;
    }

    buildPathAttribute(type, flags, value) {
        const attr = [];
        if (value.length > MAX_SHORT_ATTRIBUTE_BYTES) flags |= BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH;
        attr.push(flags);
        attr.push(type);
        if (value.length > MAX_SHORT_ATTRIBUTE_BYTES || flags & BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH) {
            attr.push(...writeUInt16(value.length));
        } else {
            attr.push(value.length);
        }
        attr.push(...value);
        return attr;
    }

    getOutboundRouteAttrGroupKey(route) {
        const source = this.getRouteAttr(route);
        const immutable = isImmutableCanonicalAttr(source);
        const defaultBehavior =
            source.attributePolicy !== 'configured' && source.srv6Sid ? this.getDefaultSrv6EndpointBehavior() : null;
        const cached = immutable && this.immutableOutboundAttributeKeys.get(source);
        let attributes;
        if (cached?.defaultBehavior === defaultBehavior) {
            attributes = cached.attributes;
        } else {
            const attr = canonicalizeAttr(source);
            if (attr.attributePolicy !== 'configured') {
                if (!attr.srv6Sid) {
                    attr.srv6EndpointBehavior = null;
                } else if (attr.srv6EndpointBehavior === null) {
                    attr.srv6EndpointBehavior = defaultBehavior;
                }
            }
            attributes = JSON.stringify(attr);
            if (immutable) this.immutableOutboundAttributeKeys.set(source, { defaultBehavior, attributes });
        }
        const isClassic =
            this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 &&
            this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST &&
            !this.shouldUseMpNlri(route);
        const mpNextHop = isClassic ? null : Buffer.from(this.getMpReachNextHopBytes(route)).toString('hex');
        return `{"attributes":${attributes},"nlriEncoding":"${isClassic ? 'classic' : 'mpReach'}","mpNextHop":${JSON.stringify(mpNextHop)}}`;
    }

    getOutboundRouteGroups() {
        const groups = new Map();
        this.getOutboundRoutes().forEach(route => {
            const key = this.getOutboundRouteAttrGroupKey(route);
            if (!groups.has(key)) {
                groups.set(key, []);
            }
            groups.get(key).push(route);
        });
        return Array.from(groups.values());
    }

    getRouteNextHopIp(route) {
        const routeAttr = this.getRouteAttr(route);
        return routeAttr.nextHop || this.session.localIp;
    }

    getIpv6NlriNextHopBytes(nextHopIp) {
        const key = `${nextHopIp}`;
        const cached = this.ipv6NextHopEncodingCache.get(key);
        if (cached) return cached.slice();
        const nextHopBytes = ipToBytes(key);
        const encoded = nextHopBytes.length === BgpConst.IP_HOST_BYTE_LEN ? ipToBytes(`::ffff:${key}`) : nextHopBytes;
        if (this.ipv6NextHopEncodingCache.size >= MAX_CONFIGURED_ATTRIBUTE_CACHE_ENTRIES)
            this.ipv6NextHopEncodingCache.delete(this.ipv6NextHopEncodingCache.keys().next().value);
        this.ipv6NextHopEncodingCache.set(key, encoded);
        return encoded.slice();
    }

    getMpReachNextHopBytes(route) {
        if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY)
            return this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4
                ? ipToBytes(route.mpNextHop || this.getConfiguredIpv4NextHop())
                : this.getIpv6NlriNextHopBytes(route.mpNextHop || this.session.localIp);
        const routeAttr = this.getRouteAttr(route);
        if (this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_BGP_LS) {
            const address = ipToBytes(route.mpNextHop || this.session.localIp);
            // The SAFI 72 next-hop RD is always zero, independent of the NLRI's RD.
            return this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_BGP_LS_VPN
                ? [...Buffer.alloc(BgpConst.BGP_RD_LEN), ...address]
                : address;
        }
        if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY)
            return ipToBytes(route.mpNextHop || this.session.localIp);
        if (
            this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 &&
            [BgpConst.BGP_SAFI_TYPE.SAFI_MDT, BgpConst.BGP_SAFI_TYPE.SAFI_MULTICAST].includes(this.instance.safi)
        )
            return ipToBytes(route.mpNextHop || this.getConfiguredIpv4NextHop());
        if (routeAttr.mrtMpNextHopBytes) return Array.from(Buffer.from(routeAttr.mrtMpNextHopBytes, 'hex'));
        if (
            [BgpConst.BGP_SAFI_TYPE.SAFI_VPN, BgpConst.BGP_SAFI_TYPE.SAFI_EVPN].includes(this.instance.safi) &&
            routeAttr.attributePolicy === 'configured' &&
            (route?.mpNextHop === undefined || route?.mpNextHop === null)
        )
            throw new Error('VPN/EVPN路由需要MP Next Hop节点');
        if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_EVPN && route.encapsulationType === 'srv6') {
            const bytes = ipToBytes(`${route.mpNextHop || this.session.localIp}`);
            if (bytes.length !== BgpConst.IPV6_HOST_BYTE_LEN)
                throw new Error('EVPN SRv6的MP Next Hop必须为IPv6地址；IPv4邻居请配置IPv6固定下一跳');
            return bytes;
        }
        if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_VPN) {
            return Array.from(encodeVpnNextHop(route.mpNextHop || this.session.localIp, this.instance.afi));
        }
        if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_MVPN) {
            if (routeAttr.attributePolicy !== 'configured') return ipToBytes(this.session.localIp);
            if (route.mpNextHop === undefined || route.mpNextHop === null) return [];
            return ipToBytes(route.mpNextHop || this.session.localIp);
        }
        if (routeAttr.attributePolicy === 'configured') {
            if (route?.mpNextHop === undefined || route?.mpNextHop === null) return [];
            const nextHop = route.mpNextHop || this.session.localIp;
            return this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6 ||
                this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP
                ? this.getIpv6NlriNextHopBytes(nextHop)
                : ipToBytes(`${nextHop}`);
        }
        if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP) {
            return ipToBytes(`${this.getQpNextHop(route)}`);
        }

        if (this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6) {
            return this.getIpv6NlriNextHopBytes(route.mpNextHop || this.session.localIp);
        }

        return ipToBytes(`${route.mpNextHop || this.session.localIp}`);
    }

    getFamilyNlriEncoder(withdraw = false) {
        switch (this.instance.safi) {
            case BgpConst.BGP_SAFI_TYPE.SAFI_VPN:
                return route => encodeVpnNlri(route, this.instance.afi, { withdraw });
            case BgpConst.BGP_SAFI_TYPE.SAFI_EVPN:
                return encodeEvpnNlri;
            case BgpConst.BGP_SAFI_TYPE.SAFI_BGP_LS:
            case BgpConst.BGP_SAFI_TYPE.SAFI_BGP_LS_VPN:
                return encodeBgpLsNlri;
            case BgpConst.BGP_SAFI_TYPE.SAFI_UNREACHABILITY:
                return route => encodeUnreachabilityNlri(route, this.instance.afi, { withdraw });
            case BgpConst.BGP_SAFI_TYPE.SAFI_MULTICAST:
                return route => this.buildIpPrefixNlri(route, false);
            case BgpConst.BGP_SAFI_TYPE.SAFI_MDT:
                return encodeMdtNlri;
            case BgpConst.BGP_SAFI_TYPE.SAFI_MVPN:
                return route => this.buildMvpnNlri(route);
            case BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY:
                return route => encodeSrPolicyNlri(route, this.instance.afi);
            default:
                return null;
        }
    }

    buildMpReachNlriAttribute(routes, routeIndex, msgLen) {
        const attr = [];
        attr.push(BgpConst.BGP_PATH_ATTR_FLAGS.OPTIONAL | BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH);
        attr.push(BgpConst.BGP_PATH_ATTR.MP_REACH_NLRI);
        msgLen += 2;

        // 记录长度位置，稍后更新
        const lengthPos = attr.length;
        attr.push(0x00, 0x00); // 占位长度
        msgLen += 2;

        // AFI and SAFI
        attr.push(...writeUInt16(this.instance.afi));
        attr.push(this.instance.safi);
        msgLen += 3;

        // Next Hop
        let route = routes[routeIndex];
        const nextHopBytes = this.getMpReachNextHopBytes(route);
        const nextHopKey = Buffer.from(nextHopBytes).toString('hex');
        const firstRouteIndex = routeIndex;
        attr.push(nextHopBytes.length);
        attr.push(...nextHopBytes);
        msgLen += 1 + nextHopBytes.length;

        // Reserved
        attr.push(MP_REACH_RESERVED);
        msgLen += 1;

        // NLRI
        let nlriBuf = [];

        const encodeNlri = this.getFamilyNlriEncoder();
        if (encodeNlri) {
            while (routeIndex < routes.length) {
                if (
                    routeIndex > firstRouteIndex &&
                    Buffer.from(this.getMpReachNextHopBytes(route)).toString('hex') !== nextHopKey
                )
                    break;
                const nlri = encodeNlri(route);
                if (msgLen + nlriBuf.length + nlri.length > BgpConst.BGP_MAX_PKT_SIZE) break;
                nlriBuf.push(...nlri);
                route = routes[++routeIndex];
            }
            attr.push(...nlriBuf);
        } else if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP) {
            // QP NLRI: [总长度][DQPN TLV][Prefix TLV]
            while (routeIndex < routes.length) {
                if (
                    nlriBuf.length > 0 &&
                    Buffer.from(this.getMpReachNextHopBytes(route)).toString('hex') !== nextHopKey
                ) {
                    break;
                }

                const qpNlri = this.buildQpNlri(route);
                if (msgLen + nlriBuf.length + qpNlri.length > BgpConst.BGP_MAX_PKT_SIZE) {
                    if (nlriBuf.length > 0) {
                        break;
                    }
                }
                nlriBuf.push(...qpNlri);

                routeIndex++;
                if (routeIndex < routes.length) {
                    route = routes[routeIndex];
                } else {
                    break;
                }
            }
            attr.push(...nlriBuf);
            msgLen += nlriBuf.length;
        } else if (
            this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 &&
            this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST
        ) {
            while (routeIndex < routes.length) {
                if (
                    routeIndex > firstRouteIndex &&
                    Buffer.from(this.getMpReachNextHopBytes(route)).toString('hex') !== nextHopKey
                )
                    break;
                const labelNlri = this.buildLabeledUnicastNlri(route, this.shouldSendAddPath());
                if (msgLen + nlriBuf.length + labelNlri.length > BgpConst.BGP_MAX_PKT_SIZE) {
                    if (nlriBuf.length > 0) {
                        break;
                    }
                }
                nlriBuf.push(...labelNlri);

                routeIndex++;
                if (routeIndex < routes.length) {
                    route = routes[routeIndex];
                } else {
                    break;
                }
            }
            attr.push(...nlriBuf);
            msgLen += nlriBuf.length;
        } else {
            const includePathId = this.shouldSendAddPath();
            let routeNlri = this.buildIpPrefixNlri(route, includePathId);
            let nlriLen = routeNlri.length;
            while (msgLen + nlriLen <= BgpConst.BGP_MAX_PKT_SIZE && routeIndex < routes.length) {
                if (
                    routeIndex > firstRouteIndex &&
                    Buffer.from(this.getMpReachNextHopBytes(route)).toString('hex') !== nextHopKey
                )
                    break;
                attr.push(...routeNlri);

                routeIndex++;
                msgLen += nlriLen;
                if (routeIndex < routes.length) {
                    route = routes[routeIndex];
                    routeNlri = this.buildIpPrefixNlri(route, includePathId);
                    nlriLen = routeNlri.length;
                } else {
                    break;
                }
            }
        }

        // 更新长度
        const length = attr.length - lengthPos - 2;
        const lengthBuf = Buffer.alloc(2);
        lengthBuf.writeUInt16BE(length, 0);
        attr[lengthPos] = lengthBuf[0];
        attr[lengthPos + 1] = lengthBuf[1];

        return { index: routeIndex, attr: attr };
    }

    buildMpUnreachNlriAttribute(routes, msgLen, routeIndex) {
        const attr = [];
        attr.push(BgpConst.BGP_PATH_ATTR_FLAGS.OPTIONAL | BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH);
        attr.push(BgpConst.BGP_PATH_ATTR.MP_UNREACH_NLRI);
        msgLen += 2;

        // 记录长度位置，稍后更新
        const lengthPos = attr.length;
        attr.push(0x00, 0x00); // 占位长度
        msgLen += 2;

        // AFI and SAFI
        attr.push(...writeUInt16(this.instance.afi));
        attr.push(this.instance.safi);
        msgLen += 3;

        // NLRI
        let route = routes[routeIndex];

        const encodeNlri = this.getFamilyNlriEncoder(true);
        if (encodeNlri) {
            const nlriBuf = [];
            while (routeIndex < routes.length) {
                const nlri = encodeNlri(route);
                if (msgLen + nlriBuf.length + nlri.length > BgpConst.BGP_MAX_PKT_SIZE) break;
                nlriBuf.push(...nlri);
                route = routes[++routeIndex];
            }
            attr.push(...nlriBuf);
        } else if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP) {
            // QP Withdraw NLRI: [总长度][DQPN TLV][Prefix TLV]
            let nlriBuf = [];
            while (routeIndex < routes.length) {
                const qpNlri = this.buildQpNlri(route);
                if (msgLen + nlriBuf.length + qpNlri.length > BgpConst.BGP_MAX_PKT_SIZE) {
                    if (nlriBuf.length > 0) {
                        break;
                    }
                }
                nlriBuf.push(...qpNlri);

                routeIndex++;
                if (routeIndex < routes.length) {
                    route = routes[routeIndex];
                } else {
                    break;
                }
            }
            attr.push(...nlriBuf);
            msgLen += nlriBuf.length;
        } else if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST) {
            let nlriBuf = [];
            while (routeIndex < routes.length) {
                const labelNlri = this.buildLabeledUnicastNlri(route, this.shouldSendAddPath());
                if (msgLen + nlriBuf.length + labelNlri.length > BgpConst.BGP_MAX_PKT_SIZE) {
                    if (nlriBuf.length > 0) {
                        break;
                    }
                }
                nlriBuf.push(...labelNlri);

                routeIndex++;
                if (routeIndex < routes.length) {
                    route = routes[routeIndex];
                } else {
                    break;
                }
            }
            attr.push(...nlriBuf);
            msgLen += nlriBuf.length;
        } else {
            const includePathId = this.shouldSendAddPath();
            let routeNlri = this.buildIpPrefixNlri(route, includePathId);
            let nlriLen = routeNlri.length;
            while (msgLen + nlriLen <= BgpConst.BGP_MAX_PKT_SIZE && routeIndex < routes.length) {
                attr.push(...routeNlri);

                routeIndex++;
                msgLen += nlriLen;
                if (routeIndex < routes.length) {
                    route = routes[routeIndex];
                    routeNlri = this.buildIpPrefixNlri(route, includePathId);
                    nlriLen = routeNlri.length;
                } else {
                    break;
                }
            }
        }

        // 更新长度
        const length = attr.length - lengthPos - 2;
        const lengthBuf = Buffer.alloc(2);
        lengthBuf.writeUInt16BE(length, 0);
        attr[lengthPos] = lengthBuf[0];
        attr[lengthPos + 1] = lengthBuf[1];

        return { index: routeIndex, attr: attr };
    }

    buildUpdateMpMsg(routes, routeIndex) {
        try {
            // 构建撤销路由缓冲区
            const withdrawnRoutesBuf = Buffer.alloc(2);
            withdrawnRoutesBuf.writeUInt16BE(0, 0);

            const route = routes[routeIndex];

            const pathAttr = this.buildRoutePathAttributes(route);

            const msgLen = BgpConst.BGP_HEAD_LEN + withdrawnRoutesBuf.length + 2 + pathAttr.length; // 固定长度

            const mpNlriAttrResult = this.buildMpReachNlriAttribute(routes, routeIndex, msgLen);
            pathAttr.push(...mpNlriAttrResult.attr);

            // 构建路径属性缓冲区
            const pathAttrBuf = Buffer.alloc(pathAttr.length + 2);
            pathAttrBuf.writeUInt16BE(pathAttr.length, 0);
            pathAttrBuf.set(pathAttr, 2);

            // 构建消息头
            const bufHeader = this.session.buildBgpMessageHeader(
                BgpConst.BGP_HEAD_LEN + withdrawnRoutesBuf.length + pathAttrBuf.length,
                BgpConst.BGP_PACKET_TYPE.UPDATE
            );

            const buffer = Buffer.concat([bufHeader, withdrawnRoutesBuf, pathAttrBuf]);
            return {
                status: true,
                index: mpNlriAttrResult.index,
                buffer: buffer
            };
        } catch (error) {
            logger.error(`Error building IPv6 UPDATE message: ${error.message}`);
            return {
                status: false,
                index: routeIndex,
                buffer: null
            };
        }
    }

    buildUpdateMsgIpv4(routes, routeIndex) {
        try {
            // 构建撤销路由缓冲区
            const withdrawnRoutesBuf = Buffer.alloc(2);
            withdrawnRoutesBuf.writeUInt16BE(0, 0);

            const route = routes[routeIndex];
            const pathAttr = this.buildRoutePathAttributes(route, { includeIpv4NextHop: true });
            // 构建路径属性缓冲区
            const pathAttrBuf = Buffer.alloc(pathAttr.length + 2);
            pathAttrBuf.writeUInt16BE(pathAttr.length, 0);
            pathAttrBuf.set(pathAttr, 2);

            // 构建NLRI
            const nlri = [];
            let msgLen = BgpConst.BGP_HEAD_LEN + withdrawnRoutesBuf.length + pathAttrBuf.length;

            let curRoute = routes[routeIndex];
            const includePathId = this.shouldSendAddPath();
            let routeNlri = this.buildIpPrefixNlri(curRoute, includePathId);
            let nlriLen = routeNlri.length;
            while (msgLen + nlriLen <= BgpConst.BGP_MAX_PKT_SIZE && routeIndex < routes.length) {
                nlri.push(...routeNlri);

                routeIndex++;
                msgLen += nlriLen;
                if (routeIndex < routes.length) {
                    curRoute = routes[routeIndex];
                    routeNlri = this.buildIpPrefixNlri(curRoute, includePathId);
                    nlriLen = routeNlri.length;
                } else {
                    break;
                }
            }

            const nlriBuf = Buffer.alloc(nlri.length);
            nlriBuf.set(nlri);

            // 构建消息头
            const bufHeader = this.session.buildBgpMessageHeader(
                BgpConst.BGP_HEAD_LEN + withdrawnRoutesBuf.length + pathAttrBuf.length + nlriBuf.length,
                BgpConst.BGP_PACKET_TYPE.UPDATE
            );

            const buffer = Buffer.concat([bufHeader, withdrawnRoutesBuf, pathAttrBuf, nlriBuf]);
            return {
                status: true,
                index: routeIndex,
                buffer: buffer
            };
        } catch (error) {
            logger.error(`Error building IPv4 UPDATE message: ${error.message}`);
            return {
                status: false,
                index: routeIndex,
                buffer: null
            };
        }
    }

    buildWithdrawMsgIpv4(routes, routeIndex) {
        try {
            const pathAttrBuf = Buffer.alloc(2);
            pathAttrBuf.writeUInt16BE(0, 0);

            const withdrawNlri = [];
            let msgLen = BgpConst.BGP_HEAD_LEN + pathAttrBuf.length + 2; // 固定长度

            let route = routes[routeIndex];
            const includePathId = this.shouldSendAddPath();
            let routeNlri = this.buildIpPrefixNlri(route, includePathId);
            let nlriLen = routeNlri.length;
            while (msgLen + nlriLen <= BgpConst.BGP_MAX_PKT_SIZE && routeIndex < routes.length) {
                withdrawNlri.push(...routeNlri);

                routeIndex++;
                msgLen += nlriLen;
                if (routeIndex < routes.length) {
                    route = routes[routeIndex];
                    routeNlri = this.buildIpPrefixNlri(route, includePathId);
                    nlriLen = routeNlri.length;
                } else {
                    break;
                }
            }

            const withdrawNlriBuf = Buffer.alloc(withdrawNlri.length + 2);
            withdrawNlriBuf.writeUInt16BE(withdrawNlri.length, 0);
            withdrawNlriBuf.set(withdrawNlri, 2);

            const bufHeader = this.session.buildBgpMessageHeader(
                BgpConst.BGP_HEAD_LEN + withdrawNlriBuf.length + pathAttrBuf.length,
                BgpConst.BGP_PACKET_TYPE.UPDATE
            );

            const buffer = Buffer.concat([bufHeader, withdrawNlriBuf, pathAttrBuf]);
            return {
                status: true,
                index: routeIndex,
                buffer: buffer
            };
        } catch (error) {
            logger.error(`Error building IPv4 WITHDRAW message: ${error.message}`);
            return {
                status: false,
                index: routeIndex,
                buffer: null
            };
        }
    }

    buildWithdrawMpMsg(routes, routeIndex) {
        try {
            // 构建撤销路由缓冲区
            const withdrawnRoutesBuf = Buffer.alloc(2);
            withdrawnRoutesBuf.writeUInt16BE(0, 0);

            // RFC 9830 section 2.1 requires mandatory attributes on SR Policy withdrawals as well.
            const mandatory =
                this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_SR_POLICY
                    ? [
                          ...this.buildConfiguredPathAttribute({ type: 'origin', value: 0 }),
                          ...this.buildAsPathAttribute({}),
                          ...this.buildLocalPrefAttribute({})
                      ]
                    : [];
            const msgLen = BgpConst.BGP_HEAD_LEN + withdrawnRoutesBuf.length + 2 + mandatory.length;

            // 构建路径属性
            const mpUnReachAttrResult = this.buildMpUnreachNlriAttribute(routes, msgLen, routeIndex);

            // 构建路径属性缓冲区
            const pathAttrBuf = Buffer.alloc(mandatory.length + mpUnReachAttrResult.attr.length + 2);
            pathAttrBuf.writeUInt16BE(pathAttrBuf.length - 2, 0);
            pathAttrBuf.set(mandatory, 2);
            pathAttrBuf.set(mpUnReachAttrResult.attr, 2 + mandatory.length);

            // 构建消息头
            const bufHeader = this.session.buildBgpMessageHeader(
                BgpConst.BGP_HEAD_LEN + withdrawnRoutesBuf.length + pathAttrBuf.length,
                BgpConst.BGP_PACKET_TYPE.UPDATE
            );

            const buffer = Buffer.concat([bufHeader, withdrawnRoutesBuf, pathAttrBuf]);

            return {
                status: true,
                index: mpUnReachAttrResult.index,
                buffer: buffer
            };
        } catch (error) {
            logger.error(`Error building IPv6 WITHDRAW message: ${error.message}`);
            return {
                status: false,
                index: routeIndex,
                buffer: null
            };
        }
    }

    sendBuiltRouteLoop(routes, builder, routeIndex = 0) {
        while (routeIndex < routes.length) {
            const result = builder(routes, routeIndex);
            if (!result.status || result.index <= routeIndex || result.buffer.length > BgpConst.BGP_MAX_PKT_SIZE)
                return null;
            routeIndex = result.index;
            const pending = this.session.sendRoute(result.buffer);
            if (pending && typeof pending.then === 'function') {
                return pending.then(() => this.sendBuiltRouteLoop(routes, builder, routeIndex));
            }
        }
        return null;
    }

    shouldUseMpNlri(route) {
        return (
            route?.nlriEncoding === 'mpReach' ||
            CommonUtils.BIT_TEST(this.session.localCapFlags, BgpConst.BGP_CAP_FLAGS.EXTENDED_NEXT_HOP_ENCODING)
        );
    }

    getRouteGroupBuilder(route) {
        const ipType = getIpType(this.session.peerIp);
        if (
            route &&
            this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 &&
            this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_VPN &&
            this.getMpReachNextHopBytes(route).length === VPN_IPV6_NEXT_HOP_BYTES &&
            !this.session.isExtendedNextHopEnabled?.(
                this.instance.afi,
                this.instance.safi,
                BgpConst.BGP_AFI_TYPE.AFI_IPV6
            )
        )
            return null;
        if (this.getFamilyNlriEncoder()) return this.buildUpdateMpMsg.bind(this);

        if (
            this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 &&
            this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST
        ) {
            if (this.shouldUseMpNlri(route)) {
                return this.buildUpdateMpMsg.bind(this);
            } else if (ipType === BgpConst.IP_TYPE.IPV4) {
                // 没使能EXTENDED_NEXT_HOP_ENCODING的话，需要ipv4邻居才发送
                return this.buildUpdateMsgIpv4.bind(this);
            }
        } else if (
            this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6 &&
            this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST
        ) {
            return this.buildUpdateMpMsg.bind(this);
        } else if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST) {
            return this.buildUpdateMpMsg.bind(this);
        } else if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP) {
            return this.buildUpdateMpMsg.bind(this);
        }
        return null;
    }

    sendRouteGroup(routes) {
        if (!routes || routes.length === 0) return null;
        const builder = this.getRouteGroupBuilder(routes[0]);
        return builder ? this.sendBuiltRouteLoop(routes, builder) : null;
    }

    getSelectedRoutesForBatch(routes) {
        if (!this.isIpUnicastFamily() || this.shouldSendAddPath()) return routes;
        const selected = new Map();
        routes.forEach(route => {
            const prefixKey = this.getRouteUnicastPrefixKey(route);
            const current = selected.get(prefixKey);
            if (!current || this.getRoutePathId(route) < this.getRoutePathId(current)) {
                selected.set(prefixKey, route);
            }
        });
        const result = [];
        for (const route of selected.values()) {
            if (this.getRoutePathId(route) === 0) {
                result.push(route);
                continue;
            }
            const best = this.instance.routeMap.queryPrefix(route.ip, {
                prefixLength: route.mask,
                rd:
                    this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST
                        ? undefined
                        : BgpRoute.normalizeRd(route.rd),
                bestPathOnly: true,
                pageSize: 1,
                includeTotal: false
            }).list[0];
            if (best) result.push(best);
        }
        return result;
    }

    sendRouteBatchNow(routes) {
        if (this.peerState !== BgpConst.BGP_PEER_STATE.ESTABLISHED) {
            return null;
        }
        const groups = new Map();
        this.getSelectedRoutesForBatch(routes).forEach(route => {
            const key = this.getOutboundRouteAttrGroupKey(route);
            if (!groups.has(key)) groups.set(key, []);
            groups.get(key).push(route);
        });
        const routeGroups = Array.from(groups.values());
        const sendNext = index => {
            while (index < routeGroups.length) {
                const pending = this.sendRouteGroup(routeGroups[index]);
                index += 1;
                if (pending && typeof pending.then === 'function') {
                    return pending.then(() => sendNext(index));
                }
            }
            return null;
        };
        return sendNext(0);
    }

    abandonRouteBatchStream(state, needsResend = false) {
        state.abandoned = true;
        state.needsResend = state.needsResend || needsResend;
        state.pendingGroups.clear();
        state.pendingPrefixes?.clear();
        state.pendingRouteCount = 0;
    }

    unindexPendingRouteBatchStreamRoutes(state, routes) {
        if (!state.pendingPrefixes) return;
        routes.forEach(route => {
            const prefixKey = this.getRouteUnicastPrefixKey(route);
            if (state.pendingPrefixes.get(prefixKey)?.route === route) {
                state.pendingPrefixes.delete(prefixKey);
            }
        });
    }

    sendCompleteRouteBatchStreamPackets(state, routes) {
        while (routes.length > 0) {
            const result = state.builder(routes, 0);
            if (!result.status || result.index <= 0 || result.buffer.length > BgpConst.BGP_MAX_PKT_SIZE) {
                this.requestPeerResync('route batch stream packetization failed');
                this.abandonRouteBatchStream(state);
                return null;
            }

            // The builder consumed every available route, so this may still be
            // a partial UPDATE. Keep it until another chunk supplies the
            // look-ahead route, or until the API operation explicitly ends.
            if (result.index >= routes.length) return null;

            const consumedRoutes = routes.splice(0, result.index);
            this.unindexPendingRouteBatchStreamRoutes(state, consumedRoutes);
            state.pendingRouteCount -= consumedRoutes.length;
            const pending = this.session.sendRoute(result.buffer);
            if (pending && typeof pending.then === 'function') {
                if (state.abandonOnBackpressure) {
                    const tracked = this.trackRouteSend(pending);
                    this.abandonRouteBatchStream(state, true);
                    return tracked;
                }
                return pending.then(() => this.sendCompleteRouteBatchStreamPackets(state, routes));
            }
        }
        return null;
    }

    flushOldestRouteBatchStreamGroup(state) {
        const oldest = state.pendingGroups.entries().next();
        if (oldest.done) return null;
        const [key, routes] = oldest.value;
        state.pendingGroups.delete(key);
        state.pendingRouteCount -= routes.length;
        this.unindexPendingRouteBatchStreamRoutes(state, routes);
        const pending = this.sendBuiltRouteLoop(routes, state.builder);
        if (pending && typeof pending.then === 'function') {
            if (state.abandonOnBackpressure) {
                const tracked = this.trackRouteSend(pending);
                this.abandonRouteBatchStream(state, true);
                return tracked;
            }
            return pending;
        }
        return null;
    }

    appendRouteBatchStreamGroup(state, key, group) {
        if (!this.getRouteGroupBuilder(group[0])) return null;
        const pendingRoutes = state.pendingGroups.get(key) || [];
        group.forEach(route => {
            if (state.pendingPrefixes) {
                const prefixKey = this.getRouteUnicastPrefixKey(route);
                const previous = state.pendingPrefixes.get(prefixKey);
                if (previous) {
                    const previousRoutes = state.pendingGroups.get(previous.groupKey);
                    const previousIndex = previousRoutes?.indexOf(previous.route) ?? -1;
                    if (previousIndex >= 0) {
                        previousRoutes.splice(previousIndex, 1);
                        state.pendingRouteCount -= 1;
                        if (previousRoutes.length === 0) {
                            state.pendingGroups.delete(previous.groupKey);
                        }
                    }
                    state.pendingPrefixes.delete(prefixKey);
                }
                state.pendingPrefixes.set(prefixKey, { groupKey: key, route });
            }
            pendingRoutes.push(route);
            state.pendingRouteCount += 1;
        });

        // Refresh insertion order so the global bound evicts the least
        // recently extended attribute group first.
        state.pendingGroups.delete(key);
        state.pendingGroups.set(key, pendingRoutes);

        const enforceBound = () => {
            while (state.pendingRouteCount > MAX_PENDING_ROUTE_STREAM_ROUTES) {
                const flushPending = this.flushOldestRouteBatchStreamGroup(state);
                if (flushPending) {
                    if (state.abandoned) return flushPending;
                    return flushPending.then(enforceBound);
                }
                if (state.abandoned) return null;
            }
            return null;
        };

        const pending = this.sendCompleteRouteBatchStreamPackets(state, pendingRoutes);
        if (pending) {
            if (state.abandoned) return pending;
            return pending.then(enforceBound);
        }
        if (state.abandoned) return null;
        return enforceBound();
    }

    writeRouteBatchStream(state, routes) {
        if (state.ended || state.abandoned || !routes || routes.length === 0) return null;

        const groups = new Map();
        this.getSelectedRoutesForBatch(routes).forEach(route => {
            const key = this.getOutboundRouteAttrGroupKey(route);
            if (!groups.has(key)) groups.set(key, []);
            groups.get(key).push(route);
        });

        const groupEntries = Array.from(groups.entries());
        const sendNext = index => {
            while (index < groupEntries.length) {
                const [key, group] = groupEntries[index];
                const pending = this.appendRouteBatchStreamGroup(state, key, group);
                index += 1;
                if (pending) {
                    if (state.abandoned) return pending;
                    return pending.then(() => sendNext(index));
                }
                if (state.abandoned) return null;
            }
            return null;
        };
        return sendNext(0);
    }

    endRouteBatchStream(state) {
        if (state.ended) return this.activeSendPromise;
        state.ended = true;

        if (state.abandoned) {
            if (!state.needsResend) return this.activeSendPromise;
            if (this.activeSendPromise) {
                this.resendRequested = true;
                return this.activeSendPromise;
            }
            return this.sendRoute();
        }

        const routeGroups = Array.from(state.pendingGroups.values());
        state.pendingGroups.clear();
        state.pendingPrefixes?.clear();
        state.pendingRouteCount = 0;
        const sendNext = index => {
            while (index < routeGroups.length) {
                const pending = this.sendBuiltRouteLoop(routeGroups[index], state.builder);
                index += 1;
                if (pending && typeof pending.then === 'function') {
                    return pending.then(() => sendNext(index));
                }
            }
            return null;
        };
        const pending = sendNext(0);
        return state.trackSends ? this.trackRouteSend(pending) : pending;
    }

    createRouteBatchStream(options = {}) {
        const state = {
            builder: (routes, index) => {
                const builder = this.getRouteGroupBuilder(routes[index]);
                return builder ? builder(routes, index) : { status: false, index, buffer: null };
            },
            pendingGroups: new Map(),
            pendingPrefixes: this.isIpUnicastFamily() && !this.shouldSendAddPath() ? new Map() : null,
            pendingRouteCount: 0,
            abandoned: false,
            needsResend: false,
            ended: false,
            abandonOnBackpressure: options.abandonOnBackpressure !== false,
            trackSends: options.trackSends !== false
        };

        if (
            this.peerState !== BgpConst.BGP_PEER_STATE.ESTABLISHED ||
            (!this.getRouteGroupBuilder() && !this.getRouteGroupBuilder({ nlriEncoding: 'mpReach' }))
        ) {
            state.abandoned = true;
        } else if (this.activeWithdrawPromise) {
            this.requestPeerResync('announcement stream while a withdraw stream is backpressured');
            state.abandoned = true;
        } else if (this.activeSendPromise) {
            state.abandoned = true;
            state.needsResend = true;
        }

        return {
            write: routes => this.writeRouteBatchStream(state, routes),
            end: () => this.endRouteBatchStream(state)
        };
    }

    sendRoutePage(cursor = null, routeBatchStream = null) {
        const stream =
            routeBatchStream ||
            this.createRouteBatchStream({
                abandonOnBackpressure: false,
                trackSends: false
            });
        const page = this.instance.routeMap.queryPage({
            pageSize: 2000,
            afterRouteId: cursor,
            includeTotal: false,
            bestPathOnly: this.isIpUnicastFamily() && !this.shouldSendAddPath()
        });
        if (page.list.length === 0) return stream.end();
        const pending = stream.write(page.list);
        const next = () => (page.nextCursor === null ? stream.end() : this.sendRoutePage(page.nextCursor, stream));
        return pending && typeof pending.then === 'function' ? pending.then(next) : next();
    }

    trackRouteSend(pending) {
        if (!pending || typeof pending.then !== 'function') return null;
        this.activeSendPromise = pending
            .catch(error => logger.error(`BGP route stream failed: ${error.message}`))
            .finally(() => {
                this.activeSendPromise = null;
                if (this.resendRequested) {
                    this.resendRequested = false;
                    this.sendRoute();
                }
            });
        return this.activeSendPromise;
    }

    sendRouteBatch(routes) {
        if (this.activeWithdrawPromise) {
            // Announcements must not race a backpressured withdraw stream. Do
            // not retain this batch: resetting the session makes the next
            // establishment advertise a bounded snapshot from SQLite.
            this.requestPeerResync('announcement while a withdraw stream is backpressured');
            return this.activeWithdrawPromise;
        }
        if (this.activeSendPromise) {
            // Do not retain subsequent batches while the socket is congested.
            // A bounded full-table stream will reconcile the peer afterwards.
            this.resendRequested = true;
            return this.activeSendPromise;
        }
        return this.trackRouteSend(this.sendRouteBatchNow(routes));
    }

    sendRoute() {
        if (this.peerState !== BgpConst.BGP_PEER_STATE.ESTABLISHED) return null;
        if (this.activeWithdrawPromise) {
            this.requestPeerResync('route refresh while a withdraw stream is backpressured');
            return this.activeWithdrawPromise;
        }
        if (this.activeSendPromise) {
            this.resendRequested = true;
            return this.activeSendPromise;
        }
        return this.trackRouteSend(this.sendRoutePage());
    }

    withdrawRouteNow(withdrawnRoutes) {
        if (this.peerState !== BgpConst.BGP_PEER_STATE.ESTABLISHED) {
            return null;
        }

        withdrawnRoutes = this.getWithdrawnRoutes(withdrawnRoutes || []);
        if (withdrawnRoutes.length === 0) {
            return null;
        }
        if (this.getFamilyNlriEncoder())
            return this.sendBuiltRouteLoop(withdrawnRoutes, this.buildWithdrawMpMsg.bind(this));

        if (
            this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 &&
            this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST
        ) {
            const groups = new Map();
            withdrawnRoutes.forEach(route => {
                const useMp = this.shouldUseMpNlri(route);
                if (!groups.has(useMp)) groups.set(useMp, []);
                groups.get(useMp).push(route);
            });
            const entries = Array.from(groups.entries());
            const sendNext = index => {
                while (index < entries.length) {
                    const [useMp, routes] = entries[index];
                    const builder = useMp ? this.buildWithdrawMpMsg.bind(this) : this.buildWithdrawMsgIpv4.bind(this);
                    const pending = this.sendBuiltRouteLoop(routes, builder);
                    index += 1;
                    if (pending && typeof pending.then === 'function') return pending.then(() => sendNext(index));
                }
                return null;
            };
            return sendNext(0);
        } else if (
            this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6 &&
            this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST
        ) {
            return this.sendBuiltRouteLoop(withdrawnRoutes, this.buildWithdrawMpMsg.bind(this));
        } else if (
            this.instance.afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 &&
            this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_LABEL_UNICAST
        ) {
            return this.sendBuiltRouteLoop(withdrawnRoutes, this.buildWithdrawMpMsg.bind(this));
        } else if (this.instance.safi === BgpConst.BGP_SAFI_TYPE.SAFI_QP) {
            return this.sendBuiltRouteLoop(withdrawnRoutes, this.buildWithdrawMpMsg.bind(this));
        }
        return null;
    }

    requestPeerResync(reason) {
        if (this.resyncRequested) return;
        this.resyncRequested = true;
        logger.warn(`Resetting BGP peer ${this.session.peerIp} for bounded route resync: ${reason}`);
        if (typeof this.session.resetSession === 'function') {
            this.session.resetSession();
        }
    }

    withdrawRoute(withdrawnRoutes) {
        if (this.activeSendPromise) {
            this.requestPeerResync('withdraw while an announcement stream is backpressured');
            return this.activeSendPromise;
        }
        if (this.activeWithdrawPromise) {
            this.requestPeerResync('bulk withdraw exceeded socket backpressure');
            return this.activeWithdrawPromise;
        }
        const pending = this.withdrawRouteNow(withdrawnRoutes);
        if (!pending || typeof pending.then !== 'function') return null;
        this.activeWithdrawPromise = pending
            .catch(error => logger.warn(`BGP withdraw stream stopped: ${error.message}`))
            .finally(() => {
                this.activeWithdrawPromise = null;
            });
        return this.activeWithdrawPromise;
    }

    buildLabeledUnicastNlri(route, includePathId = false) {
        const labelAbsent =
            route._labelAbsent ||
            (this.getRouteAttr(route).attributePolicy === 'configured' &&
                (route.label === null || route.label === undefined));
        const label = route.label ?? ATTRIBUTE_DEFAULTS.label.value;
        const labelBytes = labelAbsent ? [] : encodeMplsLabel(label, true);
        const prefixBytes = ipToBytes(route.ip);
        const prefixByteLength = Math.ceil(route.mask / OCTET_BITS);
        const nlriBitLength = labelBytes.length * OCTET_BITS + Number(route.mask);

        if (
            !Number.isInteger(Number(route.mask)) ||
            Number(route.mask) < 0 ||
            Number(route.mask) > BgpConst.IP_HOST_LEN
        ) {
            throw new Error(`Invalid IPv4 labeled-unicast NLRI length ${nlriBitLength}`);
        }

        return Buffer.from([
            ...(includePathId ? writeUInt32(this.getRoutePathId(route)) : []),
            nlriBitLength,
            ...labelBytes,
            ...prefixBytes.slice(0, prefixByteLength)
        ]);
    }

    buildQpNlri(route) {
        const nlri = [];
        // TLV 1: DQPN，length 字段单位为 bit，value 使用最少 1-3 字节编码
        const dqpnAbsent =
            route._dqpnAbsent ||
            (this.getRouteAttr(route).attributePolicy === 'configured' &&
                (route.dqpn === null || route.dqpn === undefined));
        if (!dqpnAbsent) {
            const dqpn = Number(route.dqpn || 0);
            const { bitLength: dqpnBitLength, bytes: dqpnBytes } = encodeQpDqpn(dqpn);
            nlri.push(QP_TLV.DQPN);
            nlri.push(dqpnBitLength); // length（bit 数）
            nlri.push(...dqpnBytes); // DQPN 值
        }

        // TLV 2: prefix，length 为 bit 数，value 为 ceil(mask/8) 字节
        const prefixBytes = ipToBytes(route.ip);
        const prefixByteLength = Math.ceil(route.mask / OCTET_BITS);
        nlri.push(QP_TLV.PREFIX);
        nlri.push(route.mask); // length（bit 数）
        nlri.push(...prefixBytes.slice(0, prefixByteLength)); // 前缀字节

        // 计算总长度（1字节长度字段 + 实际数据长度）
        const totalLength = nlri.length;

        // 检查长度是否超过255
        if (totalLength > MAX_QP_NLRI_BYTES) {
            throw new Error(`NLRIs total length ${totalLength} exceeds ${MAX_QP_NLRI_BYTES}`);
        }

        // 在最前面加上总长度（1字节）
        const result = [totalLength, ...nlri];

        return Buffer.from(result);
    }

    buildMvpnNlri(route) {
        const sourceAs =
            route.routeType === BgpConst.BGP_MVPN_ROUTE_TYPE.INTER_AS_I_PMSI_AD &&
            this.getRouteAttr(route).attributePolicy !== 'configured'
                ? route.sourceAs || this.session.localAs
                : route.sourceAs;
        return encodeMvpnNlri(route, sourceAs, this.session.localIp);
    }
}

module.exports = BgpPeer;
