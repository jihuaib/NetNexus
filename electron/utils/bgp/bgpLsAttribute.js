const { MULTI_TOPOLOGY_ID_MASK } = require('./bgpWire');
const { TLV, MSD } = require('../../../shared/bgpLinkState.json');
const { BGP_MAX_PKT_SIZE } = require('../../const/bgpConst');
const { formatIpAddressList } = require('./addressFamily/common');
const { getSrv6EndpointBehaviorName } = require('./addressFamily/evpn');
const { describePolicyAttribute } = require('./bgpLsPolicy');

// BGP-LS Attribute (RFC 9552 §5.3). Keep the wire value even for recognized
// TLVs, so display formatting never affects the advertised bytes.
const names = {
    [TLV.MULTI_TOPOLOGY]: 'Multi-Topology ID',
    [TLV.NODE_MSD]: 'Node MSD',
    [TLV.LINK_MSD]: 'Link MSD',
    [TLV.NODE_FLAGS]: 'Node Flag Bits',
    [TLV.OPAQUE_NODE]: 'Opaque Node Attribute',
    [TLV.NODE_NAME]: 'Node Name',
    [TLV.ISIS_AREA_ID]: 'IS-IS Area Identifier',
    [TLV.IPV4_ROUTER_ID]: 'IPv4 Router-ID of Local Node',
    [TLV.IPV6_ROUTER_ID]: 'IPv6 Router-ID of Local Node',
    [TLV.REMOTE_IPV4_ROUTER_ID]: 'IPv4 Router-ID of Remote Node',
    [TLV.REMOTE_IPV6_ROUTER_ID]: 'IPv6 Router-ID of Remote Node',
    [TLV.SRV6_CAPABILITIES]: 'SRv6 Capabilities',
    [TLV.ADMIN_GROUP]: 'Administrative Group',
    [TLV.MAX_LINK_BANDWIDTH]: 'Maximum Link Bandwidth',
    [TLV.MAX_RESERVABLE_BANDWIDTH]: 'Maximum Reservable Link Bandwidth',
    [TLV.UNRESERVED_BANDWIDTH]: 'Unreserved Bandwidth',
    [TLV.TE_METRIC]: 'TE Default Metric',
    [TLV.LINK_PROTECTION]: 'Link Protection Type',
    [TLV.MPLS_PROTOCOL_MASK]: 'MPLS Protocol Mask',
    [TLV.IGP_METRIC]: 'IGP Metric',
    [TLV.SHARED_RISK_LINK_GROUP]: 'Shared Risk Link Group',
    [TLV.OPAQUE_LINK]: 'Opaque Link Attribute',
    [TLV.LINK_NAME]: 'Link Name',
    [TLV.SRV6_END_X]: 'SRv6 End.X SID',
    [TLV.ISIS_LAN_END_X]: 'IS-IS SRv6 LAN End.X SID',
    [TLV.OSPF_LAN_END_X]: 'OSPFv3 SRv6 LAN End.X SID',
    [TLV.IGP_FLAGS]: 'IGP Flags',
    [TLV.IGP_ROUTE_TAG]: 'IGP Route Tag',
    [TLV.IGP_EXTENDED_ROUTE_TAG]: 'IGP Extended Route Tag',
    [TLV.PREFIX_METRIC]: 'Prefix Metric',
    [TLV.OSPF_FORWARDING_ADDRESS]: 'OSPF Forwarding Address',
    [TLV.OPAQUE_PREFIX]: 'Opaque Prefix Attribute',
    [TLV.SRV6_LOCATOR]: 'SRv6 Locator',
    [TLV.ENDPOINT_BEHAVIOR]: 'SRv6 Endpoint Behavior',
    [TLV.PEER_NODE_SID]: 'SRv6 BGP PeerNode SID',
    [TLV.SID_STRUCTURE]: 'SRv6 SID Structure'
};

const msdTypes = {
    [MSD.BASE_MPLS_IMPOSITION]: 'Base MPLS Imposition',
    [MSD.SRH_MAX_SEGMENTS_LEFT]: 'SRH Max Segments Left',
    [MSD.SRH_MAX_END_POP]: 'SRH Max End Pop',
    [MSD.SRH_MAX_H_ENCAPS]: 'SRH Max H.Encaps',
    [MSD.SRH_MAX_END_D]: 'SRH Max End D'
};
const SRV6_O_FLAG = 0x4000;
const ISIS_METRIC_MASK = 0x3f;
const MAX_TLV_TYPE = 0xffff;
const fixedLengths = {
    [TLV.SRV6_CAPABILITIES]: 4,
    [TLV.ENDPOINT_BEHAVIOR]: 4,
    [TLV.PEER_NODE_SID]: 12,
    [TLV.SID_STRUCTURE]: 4
};
// RFC 9514 §§4–5. LAN End.X adds the neighbor's 6-byte System ID or 4-byte Router ID.
const subTlvOffsets = {
    [TLV.SRV6_END_X]: 22,
    [TLV.ISIS_LAN_END_X]: 28,
    [TLV.OSPF_LAN_END_X]: 26,
    [TLV.SRV6_LOCATOR]: 8
};

function formatValue(type, bytes, hex) {
    const length = bytes.length;
    if (type === TLV.NODE_NAME || type === TLV.LINK_NAME) return bytes.toString('utf8');
    if (
        [
            TLV.IPV4_ROUTER_ID,
            TLV.IPV6_ROUTER_ID,
            TLV.REMOTE_IPV4_ROUTER_ID,
            TLV.REMOTE_IPV6_ROUTER_ID,
            TLV.OSPF_FORWARDING_ADDRESS
        ].includes(type) &&
        [4, 16].includes(length)
    )
        return formatIpAddressList(bytes, 0, length);
    if ([TLV.TE_METRIC, TLV.PREFIX_METRIC].includes(type) && length === 4) return String(bytes.readUInt32BE());
    if (type === TLV.IGP_METRIC && length >= 1 && length <= 3)
        return String(length === 1 ? bytes[0] & ISIS_METRIC_MASK : bytes.readUIntBE(0, length));
    if (
        [TLV.MAX_LINK_BANDWIDTH, TLV.MAX_RESERVABLE_BANDWIDTH, TLV.UNRESERVED_BANDWIDTH].includes(type) &&
        length % 4 === 0
    ) {
        const rates = [];
        for (let i = 0; i < length; i += 4) rates.push(bytes.readFloatBE(i));
        return `${rates.join(', ')} B/s`;
    }
    if (
        [TLV.MULTI_TOPOLOGY, TLV.SHARED_RISK_LINK_GROUP, TLV.IGP_ROUTE_TAG, TLV.IGP_EXTENDED_ROUTE_TAG].includes(type)
    ) {
        const width = type === TLV.MULTI_TOPOLOGY ? 2 : type === TLV.IGP_EXTENDED_ROUTE_TAG ? 8 : 4;
        const values = [];
        for (let i = 0; i + width <= length; i += width) {
            if (width === 2) values.push(bytes.readUInt16BE(i) & MULTI_TOPOLOGY_ID_MASK);
            else if (width === 4) values.push(bytes.readUInt32BE(i));
            else values.push(bytes.readBigUInt64BE(i).toString());
        }
        if (values.length && length % width === 0) return values.join(', ');
    }
    return `0x${hex}`;
}

function decodeSrv6(tlv, bytes) {
    const { type, length } = tlv;
    const subTlvOffset = subTlvOffsets[type];
    if ((fixedLengths[type] && length !== fixedLengths[type]) || (subTlvOffset && length < subTlvOffset)) {
        tlv.error = `Invalid ${tlv.typeName} TLV length ${length}`;
        return;
    }
    if (type === TLV.NODE_MSD || type === TLV.LINK_MSD) {
        if (!length || length % 2) {
            tlv.error = `Invalid ${tlv.typeName} TLV length ${length}`;
            return;
        }
        tlv.msds = [];
        for (let i = 0; i < length; i += 2) {
            const code = bytes[i];
            tlv.msds.push({ type: code, typeName: msdTypes[code] || `MSD ${code}`, value: bytes[i + 1] });
        }
        tlv.display = tlv.msds.map(msd => `${msd.typeName}=${msd.value}`).join(', ');
        return;
    }
    if (type === TLV.SID_STRUCTURE) {
        const [locatorBlockLength, locatorNodeLength, functionLength, argumentLength] = bytes;
        tlv.sidStructure = { locatorBlockLength, locatorNodeLength, functionLength, argumentLength };
        tlv.display = `LB=${locatorBlockLength}, LN=${locatorNodeLength}, Fun=${functionLength}, Arg=${argumentLength}`;
        if (locatorBlockLength + locatorNodeLength + functionLength + argumentLength > 128)
            tlv.warning = 'SRv6 SID Structure lengths exceed 128 bits';
        return;
    }
    const fields = [];
    if (type === TLV.SRV6_CAPABILITIES) {
        tlv.flags = bytes.readUInt16BE();
        tlv.oFlag = Boolean(tlv.flags & SRV6_O_FLAG);
        fields.push(`Flags=0x${tlv.value.slice(0, 4)}`, `O=${Number(tlv.oFlag)}`);
    } else if (type === TLV.PEER_NODE_SID) {
        tlv.flags = bytes[0];
        tlv.weight = bytes[1];
        tlv.peerAs = bytes.readUInt32BE(4);
        tlv.peerBgpId = formatIpAddressList(bytes, 8, 4);
        fields.push(
            `Peer AS=${tlv.peerAs}`,
            `BGP ID=${tlv.peerBgpId}`,
            `Flags=0x${tlv.value.slice(0, 2)}`,
            `Weight=${tlv.weight}`
        );
    } else if (type === TLV.SRV6_LOCATOR) {
        tlv.flags = bytes[0];
        tlv.algorithm = bytes[1];
        tlv.metric = bytes.readUInt32BE(4);
        fields.push(`Flags=0x${tlv.value.slice(0, 2)}`, `Algorithm=${tlv.algorithm}`, `Metric=${tlv.metric}`);
    } else if (type === TLV.ENDPOINT_BEHAVIOR || subTlvOffset) {
        tlv.endpointBehavior = bytes.readUInt16BE();
        tlv.endpointBehaviorName = getSrv6EndpointBehaviorName(tlv.endpointBehavior);
        tlv.flags = bytes[2];
        tlv.algorithm = bytes[3];
        fields.push(
            `${tlv.endpointBehaviorName} (${tlv.endpointBehavior})`,
            `Flags=0x${tlv.value.slice(4, 6)}`,
            `Algorithm=${tlv.algorithm}`
        );
        if (subTlvOffset) {
            tlv.weight = bytes[4];
            if (type === TLV.ISIS_LAN_END_X)
                tlv.neighborId = bytes.subarray(6, 12).toString('hex').match(/..../g).join('.');
            if (type === TLV.OSPF_LAN_END_X) tlv.neighborId = formatIpAddressList(bytes, 6, 4);
            if (tlv.neighborId) fields.push(`Neighbor=${tlv.neighborId}`);
            tlv.sid = formatIpAddressList(bytes, subTlvOffset - 16, 16);
            fields.push(`Weight=${tlv.weight}`, `SID=${tlv.sid}`);
        }
    }
    if (subTlvOffset && length > subTlvOffset) {
        const nested = parseBgpLsAttribute(bytes.subarray(subTlvOffset), type);
        tlv.subTlvs = nested.tlvs;
        tlv.subTlvOffset = subTlvOffset;
        if (nested.errors.length) tlv.error = `${tlv.typeName}: ${nested.errors.join('; ')}`;
        if (nested.warnings.length) tlv.warning = nested.warnings.join('; ');
        for (const sub of tlv.subTlvs) fields.push(`${sub.typeName} [${sub.display}]`);
    }
    if (fields.length) tlv.display = fields.join(', ');
}

function describeBgpLsTlv(type, bytes, parentType) {
    const value = bytes.toString('hex');
    // Only SID Structure is defined under End.X. Do not reinterpret unknown
    // sub-TLVs as top-level attributes or recurse into arbitrary wire data.
    if (parentType !== undefined && (parentType === TLV.SRV6_LOCATOR || type !== TLV.SID_STRUCTURE))
        return { type, typeName: `Unknown (${type})`, length: bytes.length, value, display: `0x${value}` };
    const typeName = names[type] || `Unknown (${type})`;
    const tlv = { type, typeName, length: bytes.length, value, display: formatValue(type, bytes, value) };
    if (type >= TLV.SR_POLICY_FIRST && type <= TLV.SR_POLICY_LAST)
        Object.assign(tlv, describePolicyAttribute(type, bytes));
    if (type === TLV.NODE_MSD || type === TLV.LINK_MSD || fixedLengths[type] || subTlvOffsets[type])
        decodeSrv6(tlv, bytes);
    return tlv;
}

function parseBgpLsAttribute(buffer, parentType) {
    const tlvs = [];
    const errors = [];
    const warnings = [];
    let position = 0;
    while (position < buffer.length) {
        if (position + 4 > buffer.length) {
            errors.push('BGP-LS attribute TLV header is truncated');
            break;
        }
        const type = buffer.readUInt16BE(position);
        const length = buffer.readUInt16BE(position + 2);
        position += 4;
        if (position + length > buffer.length) {
            errors.push(`BGP-LS TLV ${type} length exceeds remaining attribute`);
            break;
        }
        const tlv = describeBgpLsTlv(type, buffer.subarray(position, position + length), parentType);
        if (tlv.error) errors.push(tlv.error);
        if (tlv.warning) warnings.push(tlv.warning);
        tlvs.push(tlv);
        position += length;
    }
    return { tlvs, errors, warnings };
}

function encodeBgpLsAttribute(tlvs) {
    const chunks = [];
    let total = 0;
    for (const { type, value } of [...tlvs].sort((a, b) => a.type - b.type)) {
        if (!Number.isInteger(type) || type < 0 || type > MAX_TLV_TYPE) throw new Error('BGP-LS TLV 类型无效');
        if (typeof value !== 'string' || !/^(?:[0-9a-f]{2})*$/i.test(value))
            throw new Error(`BGP-LS TLV ${type} 的值必须为十六进制字节`);
        const length = value.length / 2;
        total += 4 + length;
        if (total > BGP_MAX_PKT_SIZE) throw new Error(`BGP-LS 属性超过 ${BGP_MAX_PKT_SIZE} 字节`);
        const header = Buffer.alloc(4);
        header.writeUInt16BE(type);
        header.writeUInt16BE(length, 2);
        chunks.push(header, Buffer.from(value, 'hex'));
    }
    return Buffer.concat(chunks);
}

module.exports = { describeBgpLsTlv, parseBgpLsAttribute, encodeBgpLsAttribute };
