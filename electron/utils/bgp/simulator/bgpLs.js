const { NLRI, PROTOCOL, TLV } = require('../../../../shared/bgpLinkState.json');
const bgpLs = require('../../../../shared/bgpLs');
const { parseBgpLsNlri } = require('../addressFamily/bgpLs');
const { rdStringToBytes } = require('../bgpEncoding');
const { unsigned, tlv, ipBytes } = require('../bgpLsEncoding');
const { encodePolicyNlri, policyAttributes } = require('../bgpLsPolicy');

const MAX_NLRI_TYPE = 0xffff;
const MAX_NLRI_BYTES = 0xffff;
const HEX_CHARS_PER_BYTE = 2;

function routerBytes(protocolId, routerId) {
    return protocolId <= PROTOCOL.ISIS_L2 ? Buffer.from(routerId.replace(/\./g, ''), 'hex') : ipBytes(routerId);
}

function nodeDescriptor(route, routerId) {
    const fields = [];
    if (route.asn !== undefined) fields.push(tlv(TLV.AUTONOMOUS_SYSTEM, unsigned(route.asn)));
    if (route.bgpLsId !== undefined) fields.push(tlv(TLV.BGP_LS_ID, unsigned(route.bgpLsId)));
    if (route.areaId !== undefined) fields.push(tlv(TLV.OSPF_AREA_ID, ipBytes(route.areaId)));
    // RFC 9086 §4.2 identifies the local BGP speaker by its AS and BGP Router-ID.
    fields.push(
        tlv(
            route.protocolId === PROTOCOL.BGP ? TLV.BGP_ROUTER_ID : TLV.IGP_ROUTER_ID,
            routerBytes(route.protocolId, routerId)
        )
    );
    return Buffer.concat(fields);
}

// RFC 9552 §5.2. Both NLRI descriptors and their nested TLVs are emitted in canonical order.
function encodeNormalized(route) {
    if (route.routeType === NLRI.SR_POLICY) return tlv(NLRI.SR_POLICY, encodePolicyNlri(route));
    const fields = [];
    if (route.vpn) fields.push(rdStringToBytes(route.rd));
    fields.push(unsigned(route.protocolId, 1), Buffer.from(route.identifier.slice(2), 'hex'));
    fields.push(tlv(TLV.LOCAL_NODE, nodeDescriptor(route, route.routerId)));
    if (route.routeType === NLRI.LINK) {
        fields.push(tlv(TLV.REMOTE_NODE, nodeDescriptor(route, route.remoteRouterId)));
        if (route.linkMode === 'id') {
            fields.push(tlv(TLV.LINK_IDS, Buffer.concat([unsigned(route.localLinkId), unsigned(route.remoteLinkId)])));
        } else {
            const ipv4 = route.linkMode === 'ipv4';
            fields.push(
                tlv(ipv4 ? TLV.IPV4_INTERFACE : TLV.IPV6_INTERFACE, ipBytes(route.interfaceAddress)),
                tlv(ipv4 ? TLV.IPV4_NEIGHBOR : TLV.IPV6_NEIGHBOR, ipBytes(route.neighborAddress))
            );
        }
    } else if (route.routeType === NLRI.SRV6_SID) {
        if (route.mtId !== undefined) fields.push(tlv(TLV.MULTI_TOPOLOGY, unsigned(route.mtId, 2)));
        fields.push(tlv(TLV.SRV6_SID_INFO, ipBytes(route.lsSid)));
    } else if (route.routeType >= NLRI.IPV4_PREFIX) {
        if (route.ospfRouteType !== undefined) fields.push(tlv(TLV.OSPF_ROUTE_TYPE, unsigned(route.ospfRouteType, 1)));
        const prefix = ipBytes(route.ip).subarray(0, Math.ceil(route.mask / 8));
        fields.push(tlv(TLV.IP_REACHABILITY, Buffer.concat([unsigned(route.mask, 1), prefix])));
    }
    return tlv(route.routeType, Buffer.concat(fields));
}

function validateRawNlri({ routeType, rawNlri, vpn, pathId }) {
    if (Number(pathId ?? 0) !== 0) throw new Error('BGP-LS 尚不支持 ADD-PATH');
    if (
        !Number.isInteger(routeType) ||
        routeType < 0 ||
        routeType > MAX_NLRI_TYPE ||
        typeof rawNlri !== 'string' ||
        rawNlri.length > HEX_CHARS_PER_BYTE * MAX_NLRI_BYTES ||
        (vpn && rawNlri.length < 16) ||
        !/^(?:[\da-f]{2})*$/i.test(rawNlri)
    )
        throw new Error('BGP-LS NLRI 无效');
}

function encodeBgpLsNlri(input) {
    if (input.rawNlri === undefined) return encodeNormalized(bgpLs.normalizeBgpLsRoute(input));
    validateRawNlri(input);
    return tlv(input.routeType, Buffer.from(input.rawNlri, 'hex'));
}

function makeBgpLsRouteKey(input) {
    // The received body's bytes include the RD and any descriptors unknown to the editor.
    if (input.rawNlri === undefined) input = normalizeBgpLsRoute(input);
    validateRawNlri(input);
    return [input.vpn ? 'bgp-ls-vpn' : 'bgp-ls', input.routeType, input.rawNlri.toLowerCase()].join('|');
}

function generatedAttributes(row) {
    if (row.routeType === NLRI.SR_POLICY) return policyAttributes(row);
    const attrs = [];
    const add = (type, ...values) => attrs.push({ type, value: Buffer.concat(values).toString('hex') });
    if (row.msd)
        add(row.routeType === NLRI.NODE ? TLV.NODE_MSD : TLV.LINK_MSD, Buffer.from(row.msd.split(/[:,]/).map(Number)));
    if (row.nodeName !== undefined) add(TLV.NODE_NAME, Buffer.from(row.nodeName, 'ascii'));
    if (row.capabilityFlags !== undefined)
        add(TLV.SRV6_CAPABILITIES, unsigned(row.capabilityFlags, 2), Buffer.alloc(2));
    if (row.igpMetric !== undefined) {
        const width = row.protocolId === PROTOCOL.OSPF_V2 || row.protocolId === PROTOCOL.OSPF_V3 ? 2 : 3;
        add(TLV.IGP_METRIC, unsigned(row.igpMetric, width));
    }
    // RFC 9514 §8 embeds SID Structure inside End.X, but alongside Endpoint Behavior for a SID NLRI.
    const structure = row.sidStructure && Buffer.from(row.sidStructure.split('/').map(Number));
    if (row.endXSid) {
        const lan = row.endXMode === 'lan';
        const type = lan
            ? row.protocolId <= PROTOCOL.ISIS_L2
                ? TLV.ISIS_LAN_END_X
                : TLV.OSPF_LAN_END_X
            : TLV.SRV6_END_X;
        const fields = [unsigned(row.endXBehavior, 2), Buffer.from([row.sidFlags, row.algorithm, row.weight, 0])];
        if (lan) fields.push(routerBytes(row.protocolId, row.remoteRouterId));
        fields.push(ipBytes(row.endXSid));
        if (structure) fields.push(tlv(TLV.SID_STRUCTURE, structure));
        add(type, ...fields);
    }
    if (row.prefixMetric !== undefined) add(TLV.PREFIX_METRIC, unsigned(row.prefixMetric));
    if (row.locatorMetric !== undefined)
        add(TLV.SRV6_LOCATOR, Buffer.from([row.locatorFlags, row.algorithm, 0, 0]), unsigned(row.locatorMetric));
    if (row.routeType === NLRI.SRV6_SID) {
        add(TLV.ENDPOINT_BEHAVIOR, unsigned(row.endpointBehavior, 2), Buffer.from([row.sidFlags, row.algorithm]));
        if (row.protocolId === PROTOCOL.BGP)
            add(
                TLV.PEER_NODE_SID,
                Buffer.from([row.peerFlags, row.weight, 0, 0]),
                unsigned(row.peerAs),
                ipBytes(row.peerBgpId)
            );
        if (structure) add(TLV.SID_STRUCTURE, structure);
    }
    return attrs;
}

function generatedRoute(row) {
    // The local RIB and received RIB use the same descriptor structure and display text.
    const { route } = parseBgpLsNlri(encodeNormalized(row), 0, row.vpn);
    const attrs = generatedAttributes(row);
    if (attrs.length) route.bgpLs = attrs;
    return route;
}

function normalizeBgpLsRoute(input) {
    if (input.rawNlri === undefined) return generatedRoute(bgpLs.normalizeBgpLsRoute(input));
    const { route } = parseBgpLsNlri(encodeBgpLsNlri(input), 0, input.vpn);
    if (!route.valid) throw new Error(route.errors.join(', '));
    if (input.bgpLs) route.bgpLs = input.bgpLs;
    return route;
}

// Validate attributes only for announcements. A withdrawn SID carries just its NLRI.
function validateSidAdvertisement(route) {
    if (route.routeType !== NLRI.SRV6_SID) return;
    const requireTlv = (type, length) => {
        const matches = route.bgpLs?.filter(tlv => tlv.type === type) || [];
        if (matches.length !== 1 || matches[0].value?.length !== length * 2)
            throw new Error(`SRv6 SID 通告需要一个 ${length} 字节的 BGP-LS TLV ${type}`);
    };
    requireTlv(TLV.ENDPOINT_BEHAVIOR, 4);
    if (route.protocolId === PROTOCOL.BGP) requireTlv(TLV.PEER_NODE_SID, 12);
}

function* iterateBgpLsRouteInputs(config) {
    if (Array.isArray(config.routes)) {
        for (const input of config.routes) yield normalizeBgpLsRoute({ ...config, ...input, vpn: config.vpn });
        return;
    }
    const sequence = bgpLs.validateBgpLsConfig(config);
    for (let index = 0; index < sequence.count; index++) yield generatedRoute(sequence.at(index));
}

module.exports = {
    encodeBgpLsNlri,
    makeBgpLsRouteKey,
    normalizeBgpLsRoute,
    iterateBgpLsRouteInputs,
    validateSidAdvertisement
};
