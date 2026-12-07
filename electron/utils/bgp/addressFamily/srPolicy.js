const ipaddr = require('ipaddr.js');
const { formatSrPolicyPrefix } = require('../../../../shared/bgpNlriPrefix');
const { normalizeSrPolicyNlri, normalizeSrPolicyPath } = require('../../../../shared/bgpSrPolicy');
const BgpConst = require('../../../const/bgpConst');

const SR_POLICY_TUNNEL_TYPE = 15;
const PREFERENCE = 12;
const BINDING_SID = 13;
const SRV6_BINDING_SID = 20;
const SEGMENT_LIST = 128;
const WEIGHT = 9;
const SEGMENT_TYPE_A = 1;
const SEGMENT_TYPE_B = 13;

function encodeSrPolicyNlri(route, afi) {
    const { distinguisher, color, endpoint } = normalizeSrPolicyNlri(route, afi);
    const endpointBytes = ipaddr.parse(endpoint).toByteArray();
    const nlri = Buffer.alloc(9 + endpointBytes.length);
    nlri[0] = (8 + endpointBytes.length) * 8;
    nlri.writeUInt32BE(distinguisher, 1);
    nlri.writeUInt32BE(color, 5);
    nlri.set(endpointBytes, 9);
    return nlri;
}

function parseSrPolicyNlri(buffer, position, afi) {
    const length = buffer[position];
    const start = position + 1;
    const end = Math.min(start + Math.ceil(length / 8), buffer.length);
    const route = { prefix: '', rd: null, length, nlriBits: length, valid: false, errors: [] };
    const ipv4 = afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4;
    const bits = ipv4 ? 96 : 192;
    if (length !== bits || end - start !== bits / 8) {
        route.errors.push(`${ipv4 ? 'IPv4' : 'IPv6'} SR Policy NLRI requires a ${bits}-bit value`);
        return { position: end, route };
    }
    route.distinguisher = buffer.readUInt32BE(start);
    route.color = buffer.readUInt32BE(start + 4);
    const address = ipaddr.fromByteArray(buffer.subarray(start + 8, end));
    route.endpoint = ipv4 ? address.toString() : address.toRFC5952String();
    if (!route.color) route.errors.push('SR Policy color must be nonzero');
    if (address.range() === 'multicast') route.errors.push('SR Policy endpoint cannot be multicast');
    if (ipv4 && address.range() === 'broadcast') route.errors.push('SR Policy endpoint cannot be broadcast');
    route.valid = route.errors.length === 0;
    route.prefix = formatSrPolicyPrefix(route);
    return { position: end, route };
}

function integerSubTlv(type, value) {
    const bytes = Buffer.from([type, 6, 0, 0, 0, 0, 0, 0]);
    bytes.writeUInt32BE(value, 4);
    return bytes;
}

function sidSubTlv(sid, binding = false) {
    if (typeof sid === 'number') {
        // Low 12 bits are reserved in the BSID. For Type A, TTL 255 delegates TTL selection to the headend.
        return integerSubTlv(binding ? BINDING_SID : SEGMENT_TYPE_A, sid * 4096 + (binding ? 0 : 255));
    }
    const type = binding ? SRV6_BINDING_SID : SEGMENT_TYPE_B;
    return Buffer.concat([Buffer.from([type, 18, 0, 0]), Buffer.from(ipaddr.IPv6.parse(sid).toByteArray())]);
}

// RFC 9830: one explicit path in a Type 15 tunnel. Segment List uses
// a two-octet length even when the whole list fits in a single octet.
function encodeSrPolicyTunnel(route) {
    const { segments, preference, weight, bindingSid } = normalizeSrPolicyPath(route);
    const items = [];
    if (weight !== undefined) items.push(integerSubTlv(WEIGHT, weight));
    for (const sid of segments) items.push(sidSubTlv(sid));
    const list = Buffer.concat([Buffer.alloc(1), ...items]);
    const listHeader = Buffer.from([SEGMENT_LIST, 0, 0]);
    listHeader.writeUInt16BE(list.length, 1);

    const subTlvs = [];
    if (preference !== undefined) subTlvs.push(integerSubTlv(PREFERENCE, preference));
    if (bindingSid !== undefined) subTlvs.push(sidSubTlv(bindingSid, true));
    const tunnelValue = Buffer.concat([...subTlvs, listHeader, list]);
    const tunnelHeader = Buffer.from([0, SR_POLICY_TUNNEL_TYPE, 0, 0]);
    tunnelHeader.writeUInt16BE(tunnelValue.length, 2);

    const length = tunnelValue.length + tunnelHeader.length;
    const type = BgpConst.BGP_PATH_ATTR.TUNNEL_ENCAPSULATION;
    const header = length > 255 ? Buffer.from([0xd0, type, 0, 0]) : Buffer.from([0xc0, type, length]);
    if (length > 255) header.writeUInt16BE(length, 2);
    return Buffer.concat([header, tunnelHeader, tunnelValue]);
}

const policyNames = {
    [PREFERENCE]: 'Preference',
    [BINDING_SID]: 'Binding SID',
    14: 'Explicit NULL Label Policy',
    15: 'Priority',
    [SRV6_BINDING_SID]: 'SRv6 Binding SID',
    [SEGMENT_LIST]: 'Segment List',
    129: 'Candidate Path Name',
    130: 'SR Policy Name'
};
const segmentNames = { [SEGMENT_TYPE_A]: 'Segment Type A', [WEIGHT]: 'Weight', [SEGMENT_TYPE_B]: 'Segment Type B' };

function decodeSubTlv(tlv, bytes, inList, errors) {
    const { type, length } = tlv;
    if (inList ? type === WEIGHT : type === PREFERENCE) {
        if (length === 6) return bytes.readUInt32BE(2);
    } else if (inList ? type === SEGMENT_TYPE_B : type === SRV6_BINDING_SID) {
        if (length === 18 || length === 26) {
            tlv.flags = bytes[0];
            if (length === 26) {
                tlv.endpointBehavior = bytes.readUInt16BE(18);
                tlv.sidStructure = Array.from(bytes.subarray(22));
            }
            return ipaddr.fromByteArray(bytes.subarray(2, 18)).toRFC5952String();
        }
    } else if (inList && type === SEGMENT_TYPE_A) {
        if (length === 6) return bytes.readUInt32BE(2) >>> 12;
    } else if (!inList && type === BINDING_SID) {
        if (length === 2) return '';
        if (length === 6) return bytes.readUInt32BE(2) >>> 12;
        if (length === 18) return ipaddr.fromByteArray(bytes.subarray(2)).toRFC5952String();
    } else if (!inList && type === 14) {
        if (length === 3) return bytes[2];
    } else if (!inList && type === 15) {
        if (length === 2) return bytes[0];
    } else if (!inList && (type === 129 || type === 130)) {
        if (length >= 1) return bytes.toString('utf8', 1);
    } else if (!inList && type === SEGMENT_LIST) {
        if (length >= 1) {
            tlv.subTlvs = parseSrPolicySubTlvs(bytes.subarray(1), errors, true);
            return '';
        }
    } else {
        return bytes.toString('hex');
    }

    errors.push(`Invalid ${tlv.name} sub-TLV length: ${length}`);
    return bytes.toString('hex');
}

function parseSrPolicySubTlvs(buffer, errors, inList = false) {
    const result = [];
    let offset = 0;
    while (offset < buffer.length) {
        const type = buffer[offset];
        const headerLength = !inList && type >= 128 ? 3 : 2;
        const start = offset + headerLength;
        if (start > buffer.length) {
            errors.push('Truncated SR Policy sub-TLV header');
            break;
        }
        const length = headerLength === 3 ? buffer.readUInt16BE(offset + 1) : buffer[offset + 1];
        const end = start + length;
        if (end > buffer.length) {
            errors.push(`SR Policy sub-TLV ${type} exceeds its parent`);
            break;
        }
        const name = (inList ? segmentNames : policyNames)[type] || `Sub-TLV ${type}`;
        const tlv = { name, type, offset, headerLength, length };
        tlv.value = decodeSubTlv(tlv, buffer.subarray(start, end), inList, errors);
        result.push(tlv);
        offset = end;
    }
    return result;
}

module.exports = {
    SR_POLICY_TUNNEL_TYPE,
    encodeSrPolicyNlri,
    parseSrPolicyNlri,
    encodeSrPolicyTunnel,
    parseSrPolicySubTlvs
};
