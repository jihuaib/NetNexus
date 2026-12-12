const { BGP_MAX_PKT_SIZE } = require('../../const/bgpConst');
const { formatIpAddressList } = require('./addressFamily/common');
const { getSrv6EndpointBehaviorName } = require('./addressFamily/evpn');
const { describePolicyAttribute } = require('./bgpLsPolicy');

// BGP-LS Attribute (RFC 9552 §5.3). Keep the wire value even for recognized
// TLVs, so display formatting never affects the advertised bytes.
const names = {
    263: 'Multi-Topology ID',
    266: 'Node MSD',
    267: 'Link MSD',
    1024: 'Node Flag Bits',
    1025: 'Opaque Node Attribute',
    1026: 'Node Name',
    1027: 'IS-IS Area Identifier',
    1028: 'IPv4 Router-ID of Local Node',
    1029: 'IPv6 Router-ID of Local Node',
    1030: 'IPv4 Router-ID of Remote Node',
    1031: 'IPv6 Router-ID of Remote Node',
    1038: 'SRv6 Capabilities',
    1088: 'Administrative Group',
    1089: 'Maximum Link Bandwidth',
    1090: 'Maximum Reservable Link Bandwidth',
    1091: 'Unreserved Bandwidth',
    1092: 'TE Default Metric',
    1093: 'Link Protection Type',
    1094: 'MPLS Protocol Mask',
    1095: 'IGP Metric',
    1096: 'Shared Risk Link Group',
    1097: 'Opaque Link Attribute',
    1098: 'Link Name',
    1106: 'SRv6 End.X SID',
    1107: 'IS-IS SRv6 LAN End.X SID',
    1108: 'OSPFv3 SRv6 LAN End.X SID',
    1152: 'IGP Flags',
    1153: 'IGP Route Tag',
    1154: 'IGP Extended Route Tag',
    1155: 'Prefix Metric',
    1156: 'OSPF Forwarding Address',
    1157: 'Opaque Prefix Attribute',
    1162: 'SRv6 Locator',
    1250: 'SRv6 Endpoint Behavior',
    1251: 'SRv6 BGP PeerNode SID',
    1252: 'SRv6 SID Structure'
};

const msdTypes = {
    1: 'Base MPLS Imposition',
    41: 'SRH Max Segments Left',
    42: 'SRH Max End Pop',
    44: 'SRH Max H.Encaps',
    45: 'SRH Max End D'
};
const fixedLengths = { 1038: 4, 1250: 4, 1251: 12, 1252: 4 };
// RFC 9514 §§4–5. LAN End.X adds the neighbor's 6-byte System ID or 4-byte Router ID.
const subTlvOffsets = { 1106: 22, 1107: 28, 1108: 26, 1162: 8 };

function formatValue(type, bytes, hex) {
    const length = bytes.length;
    if (type === 1026 || type === 1098) return bytes.toString('utf8');
    if ([1028, 1029, 1030, 1031, 1156].includes(type) && [4, 16].includes(length))
        return formatIpAddressList(bytes, 0, length);
    if ([1092, 1155].includes(type) && length === 4) return String(bytes.readUInt32BE());
    if (type === 1095 && length >= 1 && length <= 3)
        return String(length === 1 ? bytes[0] & 0x3f : bytes.readUIntBE(0, length));
    if ([1089, 1090, 1091].includes(type) && length % 4 === 0) {
        const rates = [];
        for (let i = 0; i < length; i += 4) rates.push(bytes.readFloatBE(i));
        return `${rates.join(', ')} B/s`;
    }
    if ([263, 1096, 1153, 1154].includes(type)) {
        const width = type === 263 ? 2 : type === 1154 ? 8 : 4;
        const values = [];
        for (let i = 0; i + width <= length; i += width) {
            if (width === 2) values.push(bytes.readUInt16BE(i) & 0xfff);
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
    if (type === 266 || type === 267) {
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
    if (type === 1252) {
        const [locatorBlockLength, locatorNodeLength, functionLength, argumentLength] = bytes;
        tlv.sidStructure = { locatorBlockLength, locatorNodeLength, functionLength, argumentLength };
        tlv.display = `LB=${locatorBlockLength}, LN=${locatorNodeLength}, Fun=${functionLength}, Arg=${argumentLength}`;
        if (locatorBlockLength + locatorNodeLength + functionLength + argumentLength > 128)
            tlv.warning = 'SRv6 SID Structure lengths exceed 128 bits';
        return;
    }
    const fields = [];
    if (type === 1038) {
        tlv.flags = bytes.readUInt16BE();
        tlv.oFlag = Boolean(tlv.flags & 0x4000);
        fields.push(`Flags=0x${tlv.value.slice(0, 4)}`, `O=${Number(tlv.oFlag)}`);
    } else if (type === 1251) {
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
    } else if (type === 1162) {
        tlv.flags = bytes[0];
        tlv.algorithm = bytes[1];
        tlv.metric = bytes.readUInt32BE(4);
        fields.push(`Flags=0x${tlv.value.slice(0, 2)}`, `Algorithm=${tlv.algorithm}`, `Metric=${tlv.metric}`);
    } else if (type === 1250 || subTlvOffset) {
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
            if (type === 1107) tlv.neighborId = bytes.subarray(6, 12).toString('hex').match(/..../g).join('.');
            if (type === 1108) tlv.neighborId = formatIpAddressList(bytes, 6, 4);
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
    if (parentType !== undefined && (parentType === 1162 || type !== 1252))
        return { type, typeName: `Unknown (${type})`, length: bytes.length, value, display: `0x${value}` };
    const typeName = names[type] || `Unknown (${type})`;
    const tlv = { type, typeName, length: bytes.length, value, display: formatValue(type, bytes, value) };
    if (type >= 1201 && type <= 1217) Object.assign(tlv, describePolicyAttribute(type, bytes));
    if (type === 266 || type === 267 || fixedLengths[type] || subTlvOffsets[type]) decodeSrv6(tlv, bytes);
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
        if (!Number.isInteger(type) || type < 0 || type > 0xffff) throw new Error('BGP-LS TLV 类型无效');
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
