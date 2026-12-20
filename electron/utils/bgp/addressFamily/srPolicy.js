const ipaddr = require('ipaddr.js');
const { formatSrPolicyPrefix } = require('../../../../shared/bgpNlriPrefix');
const { normalizeSrPolicyNlri, normalizeSrPolicyPath } = require('../../../../shared/bgpSrPolicy');
const { OPTIONAL_TRANSITIVE } = require('../bgpWire');
const BgpConst = require('../../../const/bgpConst');

const { OCTET_BITS } = require('./common');

const NLRI_LENGTH_BYTES = 1;
const DISTINGUISHER_BYTES = 4;
const COLOR_BYTES = 4;
const ENDPOINT_OFFSET = DISTINGUISHER_BYTES + COLOR_BYTES;

const SR_POLICY_TUNNEL_TYPE = 15;
const PREFERENCE = 12;
const BINDING_SID = 13;
const SRV6_BINDING_SID = 20;
const SEGMENT_LIST = 128;
const WEIGHT = 9;
const SEGMENT_TYPE_A = 1;
const SEGMENT_TYPE_B = 13;
const EXPLICIT_NULL_POLICY = 14;
const PRIORITY = 15;
const CANDIDATE_PATH_NAME = 129;
const SR_POLICY_NAME = 130;
const LONG_SUB_TLV_TYPE = 128;
const SHORT_HEADER_BYTES = 2;
const LONG_HEADER_BYTES = 3;
const MAX_SHORT_ATTRIBUTE_BYTES = 255;
const SUB_TLV_VALUE_OFFSET = 2; // Flags and reserved byte
const INTEGER_TLV_VALUE_BYTES = SUB_TLV_VALUE_OFFSET + 4;
const SRV6_SID_BYTES = SUB_TLV_VALUE_OFFSET + BgpConst.IPV6_HOST_BYTE_LEN;
const SRV6_STRUCTURE_OFFSET = SRV6_SID_BYTES + 4;
const SRV6_SID_WITH_STRUCTURE_BYTES = SRV6_STRUCTURE_OFFSET + 4;
const MPLS_SID_SHIFT = 12;
const HEADEND_TTL = 255;

function encodeSrPolicyNlri(route, afi) {
    const { distinguisher, color, endpoint } = normalizeSrPolicyNlri(route, afi);
    const endpointBytes = ipaddr.parse(endpoint).toByteArray();
    const nlri = Buffer.alloc(NLRI_LENGTH_BYTES + ENDPOINT_OFFSET + endpointBytes.length);
    nlri[0] = (ENDPOINT_OFFSET + endpointBytes.length) * OCTET_BITS;
    nlri.writeUInt32BE(distinguisher, NLRI_LENGTH_BYTES);
    nlri.writeUInt32BE(color, NLRI_LENGTH_BYTES + DISTINGUISHER_BYTES);
    nlri.set(endpointBytes, NLRI_LENGTH_BYTES + ENDPOINT_OFFSET);
    return nlri;
}

function parseSrPolicyNlri(buffer, position, afi) {
    const length = buffer[position];
    const start = position + NLRI_LENGTH_BYTES;
    const end = Math.min(start + Math.ceil(length / OCTET_BITS), buffer.length);
    const route = { prefix: '', rd: null, length, nlriBits: length, valid: false, errors: [] };
    const ipv4 = afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4;
    const bits = ENDPOINT_OFFSET * OCTET_BITS + (ipv4 ? BgpConst.IP_HOST_LEN : BgpConst.IPV6_HOST_LEN);
    if (length !== bits || end - start !== bits / OCTET_BITS) {
        route.errors.push(`${ipv4 ? 'IPv4' : 'IPv6'} SR Policy NLRI requires a ${bits}-bit value`);
        return { position: end, route };
    }
    route.distinguisher = buffer.readUInt32BE(start);
    route.color = buffer.readUInt32BE(start + DISTINGUISHER_BYTES);
    const address = ipaddr.fromByteArray(buffer.subarray(start + ENDPOINT_OFFSET, end));
    route.endpoint = ipv4 ? address.toString() : address.toRFC5952String();
    if (!route.color) route.errors.push('SR Policy color must be nonzero');
    if (address.range() === 'multicast') route.errors.push('SR Policy endpoint cannot be multicast');
    if (ipv4 && address.range() === 'broadcast') route.errors.push('SR Policy endpoint cannot be broadcast');
    route.valid = route.errors.length === 0;
    route.prefix = formatSrPolicyPrefix(route);
    return { position: end, route };
}

function integerSubTlv(type, value) {
    const bytes = Buffer.alloc(SHORT_HEADER_BYTES + INTEGER_TLV_VALUE_BYTES);
    bytes[0] = type;
    bytes[1] = INTEGER_TLV_VALUE_BYTES;
    bytes.writeUInt32BE(value, SHORT_HEADER_BYTES + SUB_TLV_VALUE_OFFSET);
    return bytes;
}

function sidSubTlv(sid, binding = false) {
    if (typeof sid === 'number') {
        // Low 12 bits are reserved in the BSID. For Type A, TTL 255 delegates TTL selection to the headend.
        return integerSubTlv(
            binding ? BINDING_SID : SEGMENT_TYPE_A,
            sid * (1 << MPLS_SID_SHIFT) + (binding ? 0 : HEADEND_TTL)
        );
    }
    const type = binding ? SRV6_BINDING_SID : SEGMENT_TYPE_B;
    return Buffer.concat([
        Buffer.from([type, SRV6_SID_BYTES, 0, 0]),
        Buffer.from(ipaddr.IPv6.parse(sid).toByteArray())
    ]);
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
    const header =
        length > MAX_SHORT_ATTRIBUTE_BYTES
            ? Buffer.from([OPTIONAL_TRANSITIVE | BgpConst.BGP_PATH_ATTR_FLAGS.EXTENDED_LENGTH, type, 0, 0])
            : Buffer.from([OPTIONAL_TRANSITIVE, type, length]);
    if (length > MAX_SHORT_ATTRIBUTE_BYTES) header.writeUInt16BE(length, 2);
    return Buffer.concat([header, tunnelHeader, tunnelValue]);
}

const policyNames = {
    [PREFERENCE]: 'Preference',
    [BINDING_SID]: 'Binding SID',
    [EXPLICIT_NULL_POLICY]: 'Explicit NULL Label Policy',
    [PRIORITY]: 'Priority',
    [SRV6_BINDING_SID]: 'SRv6 Binding SID',
    [SEGMENT_LIST]: 'Segment List',
    [CANDIDATE_PATH_NAME]: 'Candidate Path Name',
    [SR_POLICY_NAME]: 'SR Policy Name'
};
const segmentNames = { [SEGMENT_TYPE_A]: 'Segment Type A', [WEIGHT]: 'Weight', [SEGMENT_TYPE_B]: 'Segment Type B' };

function decodeSubTlv(tlv, bytes, inList, errors) {
    const { type, length } = tlv;
    if (inList ? type === WEIGHT : type === PREFERENCE) {
        if (length === INTEGER_TLV_VALUE_BYTES) return bytes.readUInt32BE(SUB_TLV_VALUE_OFFSET);
    } else if (inList ? type === SEGMENT_TYPE_B : type === SRV6_BINDING_SID) {
        if (length === SRV6_SID_BYTES || length === SRV6_SID_WITH_STRUCTURE_BYTES) {
            tlv.flags = bytes[0];
            if (length === SRV6_SID_WITH_STRUCTURE_BYTES) {
                tlv.endpointBehavior = bytes.readUInt16BE(SRV6_SID_BYTES);
                tlv.sidStructure = Array.from(bytes.subarray(SRV6_STRUCTURE_OFFSET));
            }
            return ipaddr.fromByteArray(bytes.subarray(SUB_TLV_VALUE_OFFSET, SRV6_SID_BYTES)).toRFC5952String();
        }
    } else if (inList && type === SEGMENT_TYPE_A) {
        if (length === INTEGER_TLV_VALUE_BYTES) return bytes.readUInt32BE(SUB_TLV_VALUE_OFFSET) >>> MPLS_SID_SHIFT;
    } else if (!inList && type === BINDING_SID) {
        if (length === SUB_TLV_VALUE_OFFSET) return '';
        if (length === INTEGER_TLV_VALUE_BYTES) return bytes.readUInt32BE(SUB_TLV_VALUE_OFFSET) >>> MPLS_SID_SHIFT;
        if (length === SRV6_SID_BYTES)
            return ipaddr.fromByteArray(bytes.subarray(SUB_TLV_VALUE_OFFSET)).toRFC5952String();
    } else if (!inList && type === EXPLICIT_NULL_POLICY) {
        if (length === 3) return bytes[2];
    } else if (!inList && type === PRIORITY) {
        if (length === 2) return bytes[0];
    } else if (!inList && (type === CANDIDATE_PATH_NAME || type === SR_POLICY_NAME)) {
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
        const headerLength = !inList && type >= LONG_SUB_TLV_TYPE ? LONG_HEADER_BYTES : SHORT_HEADER_BYTES;
        const start = offset + headerLength;
        if (start > buffer.length) {
            errors.push('Truncated SR Policy sub-TLV header');
            break;
        }
        const length = headerLength === LONG_HEADER_BYTES ? buffer.readUInt16BE(offset + 1) : buffer[offset + 1];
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
