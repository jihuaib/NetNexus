const bgpLs = require('../../../../shared/bgpLs');
const { parseBgpLsNlri } = require('../addressFamily/bgpLs');
const { rdStringToBytes } = require('../bgpEncoding');
const { unsigned, tlv, ipBytes } = require('../bgpLsEncoding');
const { encodePolicyNlri, policyAttributes } = require('../bgpLsPolicy');

function routerBytes(protocolId, routerId) {
    return protocolId <= 2 ? Buffer.from(routerId.replace(/\./g, ''), 'hex') : ipBytes(routerId);
}

function nodeDescriptor(route, routerId) {
    const fields = [];
    if (route.asn !== undefined) fields.push(tlv(512, unsigned(route.asn)));
    if (route.bgpLsId !== undefined) fields.push(tlv(513, unsigned(route.bgpLsId)));
    if (route.areaId !== undefined) fields.push(tlv(514, ipBytes(route.areaId)));
    // RFC 9086 §4.2 identifies the local BGP speaker by its AS and BGP Router-ID.
    fields.push(tlv(route.protocolId === 7 ? 516 : 515, routerBytes(route.protocolId, routerId)));
    return Buffer.concat(fields);
}

// RFC 9552 §5.2. Both NLRI descriptors and their nested TLVs are emitted in canonical order.
function encodeNormalized(route) {
    if (route.routeType === 5) return tlv(5, encodePolicyNlri(route));
    const fields = [];
    if (route.vpn) fields.push(rdStringToBytes(route.rd));
    fields.push(unsigned(route.protocolId, 1), Buffer.from(route.identifier.slice(2), 'hex'));
    fields.push(tlv(256, nodeDescriptor(route, route.routerId)));
    if (route.routeType === 2) {
        fields.push(tlv(257, nodeDescriptor(route, route.remoteRouterId)));
        if (route.linkMode === 'id') {
            fields.push(tlv(258, Buffer.concat([unsigned(route.localLinkId), unsigned(route.remoteLinkId)])));
        } else {
            const type = route.linkMode === 'ipv4' ? 259 : 261;
            fields.push(tlv(type, ipBytes(route.interfaceAddress)), tlv(type + 1, ipBytes(route.neighborAddress)));
        }
    } else if (route.routeType === 6) {
        if (route.mtId !== undefined) fields.push(tlv(263, unsigned(route.mtId, 2)));
        fields.push(tlv(518, ipBytes(route.lsSid)));
    } else if (route.routeType >= 3) {
        if (route.ospfRouteType !== undefined) fields.push(tlv(264, unsigned(route.ospfRouteType, 1)));
        const prefix = ipBytes(route.ip).subarray(0, Math.ceil(route.mask / 8));
        fields.push(tlv(265, Buffer.concat([unsigned(route.mask, 1), prefix])));
    }
    return tlv(route.routeType, Buffer.concat(fields));
}

function validateRawNlri({ routeType, rawNlri, vpn, pathId }) {
    if (Number(pathId ?? 0) !== 0) throw new Error('BGP-LS 尚不支持 ADD-PATH');
    if (
        !Number.isInteger(routeType) ||
        routeType < 0 ||
        routeType > 0xffff ||
        typeof rawNlri !== 'string' ||
        rawNlri.length > 2 * 0xffff ||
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
    if (row.routeType === 5) return policyAttributes(row);
    const attrs = [];
    const add = (type, ...values) => attrs.push({ type, value: Buffer.concat(values).toString('hex') });
    if (row.msd) add(row.routeType === 1 ? 266 : 267, Buffer.from(row.msd.split(/[:,]/).map(Number)));
    if (row.nodeName !== undefined) add(1026, Buffer.from(row.nodeName, 'ascii'));
    if (row.capabilityFlags !== undefined) add(1038, unsigned(row.capabilityFlags, 2), Buffer.alloc(2));
    if (row.igpMetric !== undefined) {
        const width = row.protocolId === 3 || row.protocolId === 6 ? 2 : 3;
        add(1095, unsigned(row.igpMetric, width));
    }
    // RFC 9514 §8 embeds SID Structure inside End.X, but alongside Endpoint Behavior for a SID NLRI.
    const structure = row.sidStructure && Buffer.from(row.sidStructure.split('/').map(Number));
    if (row.endXSid) {
        const lan = row.endXMode === 'lan';
        const type = lan ? (row.protocolId <= 2 ? 1107 : 1108) : 1106;
        const fields = [unsigned(row.endXBehavior, 2), Buffer.from([row.sidFlags, row.algorithm, row.weight, 0])];
        if (lan) fields.push(routerBytes(row.protocolId, row.remoteRouterId));
        fields.push(ipBytes(row.endXSid));
        if (structure) fields.push(tlv(1252, structure));
        add(type, ...fields);
    }
    if (row.prefixMetric !== undefined) add(1155, unsigned(row.prefixMetric));
    if (row.locatorMetric !== undefined)
        add(1162, Buffer.from([row.locatorFlags, row.algorithm, 0, 0]), unsigned(row.locatorMetric));
    if (row.routeType === 6) {
        add(1250, unsigned(row.endpointBehavior, 2), Buffer.from([row.sidFlags, row.algorithm]));
        if (row.protocolId === 7)
            add(1251, Buffer.from([row.peerFlags, row.weight, 0, 0]), unsigned(row.peerAs), ipBytes(row.peerBgpId));
        if (structure) add(1252, structure);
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
    if (route.routeType !== 6) return;
    const requireTlv = (type, length) => {
        const matches = route.bgpLs?.filter(tlv => tlv.type === type) || [];
        if (matches.length !== 1 || matches[0].value?.length !== length * 2)
            throw new Error(`SRv6 SID 通告需要一个 ${length} 字节的 BGP-LS TLV ${type}`);
    };
    requireTlv(1250, 4);
    if (route.protocolId === 7) requireTlv(1251, 12);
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
