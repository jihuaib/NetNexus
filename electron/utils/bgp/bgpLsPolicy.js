const { PROTOCOL, TLV } = require('../../../shared/bgpLinkState.json');
const ipaddr = require('ipaddr.js');
const { IP_HOST_BYTE_LEN, IPV6_HOST_BYTE_LEN } = require('../../const/bgpConst');
const { unsigned, tlv, ipBytes } = require('./bgpLsEncoding');
const { rdStringToBytes } = require('./bgpEncoding');

const DESCRIPTOR_FIXED_BYTES = 16;
const SEGMENT_LIST_HEADER_BYTES = 12;
const SEGMENT_WEIGHT_OFFSET = 8;
const DEFAULT_LIST_WEIGHT = 1;
const SEGMENT_TYPE = { MPLS: 1, SRV6: 2 };
const SEGMENT_HEADER_BYTES = 4;
const ALGORITHM_BYTES = 1;
const SUB_TLV_HEADER_BYTES = 4;
const SUB_TLV_LENGTH_OFFSET = 2;
const LABEL_SHIFT = 12;
const CANDIDATE_STATE_BYTES = 8;
const BINDING_SID_FLAG = 0x80;
const BINDING_SID_OFFSET = 4;
const SPECIFIED_SID_OFFSET = BINDING_SID_OFFSET + IPV6_HOST_BYTE_LEN;
const BINDING_ATTRIBUTE_BYTES = SPECIFIED_SID_OFFSET + IPV6_HOST_BYTE_LEN;
const ENDPOINT_IPV6 = 0x80;
const ORIGINATOR_IPV6 = 0x40;
const SEGMENT_LIST_SRV6 = 0x8000;
const EXPLICIT_SEGMENT_LIST = 0x7800;
const EXPLICIT_SEGMENT = 0xf0;
const CANDIDATE_WITH_SEGMENTS = 0x1800;
const DEFAULT_CANDIDATE_PRIORITY = 128;

const ipText = bytes => ipaddr.fromByteArray([...bytes]).toString();

// RFC 9857 §§3–4. Endpoint and Originator Address have independent address families.
function encodePolicyNlri(row) {
    const headend = ipBytes(row.headend);
    const local = Buffer.concat([
        tlv(TLV.AUTONOMOUS_SYSTEM, unsigned(row.asn)),
        tlv(TLV.BGP_ROUTER_ID, ipBytes(row.routerId)),
        tlv(headend.length === IP_HOST_BYTE_LEN ? TLV.IPV4_ROUTER_ID : TLV.IPV6_ROUTER_ID, headend)
    ]);
    const endpoint = ipBytes(row.endpoint);
    const originator = ipBytes(row.originatorAddress);
    const flags =
        (endpoint.length === IPV6_HOST_BYTE_LEN ? ENDPOINT_IPV6 : 0) |
        (originator.length === IPV6_HOST_BYTE_LEN ? ORIGINATOR_IPV6 : 0);
    const descriptor = Buffer.concat([
        Buffer.from([row.protocolOrigin, flags, 0, 0]),
        endpoint,
        unsigned(row.color),
        unsigned(row.originatorAs),
        originator,
        unsigned(row.discriminator)
    ]);
    return Buffer.concat([
        row.vpn ? rdStringToBytes(row.rd) : Buffer.alloc(0),
        Buffer.from([PROTOCOL.SEGMENT_ROUTING]),
        Buffer.from(row.identifier.slice(2), 'hex'),
        tlv(TLV.LOCAL_NODE, local),
        tlv(TLV.SR_POLICY, descriptor)
    ]);
}

function parsePolicyDescriptor(bytes) {
    const epLength = bytes[1] & ENDPOINT_IPV6 ? IPV6_HOST_BYTE_LEN : IP_HOST_BYTE_LEN;
    const originatorLength = bytes[1] & ORIGINATOR_IPV6 ? IPV6_HOST_BYTE_LEN : IP_HOST_BYTE_LEN;
    if (bytes.length !== DESCRIPTOR_FIXED_BYTES + epLength + originatorLength)
        return {
            display: bytes.toString('hex'),
            errors: ['SR Policy Candidate Path Descriptor length does not match E/O flags']
        };
    const end = 4 + epLength;
    const endpoint = ipText(bytes.subarray(4, end));
    const color = bytes.readUInt32BE(end);
    const originatorAs = bytes.readUInt32BE(end + 4);
    const originatorAddress = ipText(bytes.subarray(end + 8, end + 8 + originatorLength));
    const discriminator = bytes.readUInt32BE(bytes.length - 4);
    const protocolOrigin = bytes[0];
    return {
        endpoint,
        color,
        originatorAs,
        originatorAddress,
        discriminator,
        protocolOrigin,
        display: `${endpoint} · Color ${color} · Discriminator ${discriminator} · Origin ${protocolOrigin} · AS ${originatorAs} ${originatorAddress}`,
        errors: []
    };
}

// RFC 9857 §5.7. Ordered explicit segments are not sorted by SID or encoded length.
function segmentList(segments) {
    const srv6 = typeof segments[0] === 'string';
    const header = Buffer.alloc(SEGMENT_LIST_HEADER_BYTES);
    header.writeUInt16BE(srv6 ? EXPLICIT_SEGMENT_LIST | SEGMENT_LIST_SRV6 : EXPLICIT_SEGMENT_LIST); // D for SRv6, E/C/V/R for an explicit, resolved list.
    header.writeUInt32BE(DEFAULT_LIST_WEIGHT, SEGMENT_WEIGHT_OFFSET);
    return Buffer.concat([
        header,
        ...segments.map(segment =>
            tlv(
                TLV.SR_SEGMENT,
                Buffer.concat([
                    Buffer.from([srv6 ? SEGMENT_TYPE.SRV6 : SEGMENT_TYPE.MPLS, 0, EXPLICIT_SEGMENT, 0]), // S/E/V/R, no algorithm specified.
                    srv6 ? ipBytes(segment) : unsigned(segment * 2 ** LABEL_SHIFT),
                    Buffer.from([0])
                ])
            )
        )
    ]);
}

function policyAttributes(row) {
    const result = [];
    const add = (type, bytes) => result.push({ type, value: bytes.toString('hex') });
    // Report a valid, evaluated path only when it has an explicit segment list.
    const flags = row.segments.length ? CANDIDATE_WITH_SEGMENTS : 0;
    add(
        TLV.SR_CANDIDATE_STATE,
        Buffer.concat([Buffer.from([DEFAULT_CANDIDATE_PRIORITY, 0]), unsigned(flags, 2), unsigned(row.preference)])
    );
    if (row.candidateName) add(TLV.SR_CANDIDATE_NAME, Buffer.from(row.candidateName));
    if (row.segments.length) add(TLV.SR_SEGMENT_LIST, segmentList(row.segments));
    if (row.bindingSid) {
        const sid = ipBytes(row.bindingSid);
        add(TLV.SRV6_BINDING_SID, Buffer.concat([Buffer.from([BINDING_SID_FLAG, 0, 0, 0]), sid, sid]));
    }
    if (row.policyName) add(TLV.SR_POLICY_NAME, Buffer.from(row.policyName));
    return result;
}

const names = {
    [TLV.SR_CANDIDATE_STATE]: 'SR Candidate Path State',
    [TLV.SR_CANDIDATE_NAME]: 'SR Candidate Path Name',
    [TLV.SR_SEGMENT_LIST]: 'SR Segment List',
    [TLV.SRV6_BINDING_SID]: 'SRv6 Binding SID',
    [TLV.SR_POLICY_NAME]: 'SR Policy Name'
};

function parseSegmentList(bytes) {
    const segments = [];
    for (let pos = SEGMENT_LIST_HEADER_BYTES; pos < bytes.length; ) {
        if (pos + SUB_TLV_HEADER_BYTES > bytes.length) return { error: 'SR Segment List sub-TLV header is truncated' };
        const type = bytes.readUInt16BE(pos);
        const end = pos + SUB_TLV_HEADER_BYTES + bytes.readUInt16BE(pos + SUB_TLV_LENGTH_OFFSET);
        if (end > bytes.length) return { error: 'SR Segment List sub-TLV exceeds parent length' };
        const data = bytes.subarray(pos + SUB_TLV_HEADER_BYTES, end);
        pos = end;
        if (type !== TLV.SR_SEGMENT) continue;
        if (data.length < SEGMENT_HEADER_BYTES) return { error: 'SR Segment header is truncated' };
        if (![SEGMENT_TYPE.MPLS, SEGMENT_TYPE.SRV6].includes(data[0])) {
            segments.push('Type ' + data[0]);
            continue;
        }
        const width = data[0] === SEGMENT_TYPE.SRV6 ? IPV6_HOST_BYTE_LEN : IP_HOST_BYTE_LEN;
        if (data.length < SEGMENT_HEADER_BYTES + width + ALGORITHM_BYTES)
            return { error: 'SR Segment SID or algorithm is truncated' };
        segments.push(
            data[0] === SEGMENT_TYPE.SRV6
                ? ipText(data.subarray(SEGMENT_HEADER_BYTES, SEGMENT_HEADER_BYTES + width))
                : data.readUInt32BE(SEGMENT_HEADER_BYTES) >>> LABEL_SHIFT
        );
    }
    const weight = bytes.readUInt32BE(SEGMENT_WEIGHT_OFFSET);
    return { weight, segments, display: `Weight ${weight} · ${segments.join(' → ')}` };
}

function describePolicyAttribute(type, bytes) {
    const typeName = names[type];
    if (!typeName) return null;
    const fallback = { typeName, display: '0x' + bytes.toString('hex') };
    if (type === TLV.SR_CANDIDATE_STATE && bytes.length === CANDIDATE_STATE_BYTES) {
        const preference = bytes.readUInt32BE(4);
        const flags = bytes.readUInt16BE(2);
        const priority = bytes[0];
        return {
            typeName,
            preference,
            flags,
            priority,
            display: `Preference ${preference} · Priority ${priority} · Flags 0x${flags.toString(16)}`
        };
    }
    if (type === TLV.SR_CANDIDATE_NAME || type === TLV.SR_POLICY_NAME)
        return { typeName, display: bytes.toString('utf8') };
    if (type === TLV.SR_SEGMENT_LIST && bytes.length >= SEGMENT_LIST_HEADER_BYTES)
        return { ...fallback, ...parseSegmentList(bytes) };
    if (type === TLV.SRV6_BINDING_SID && bytes.length >= BINDING_ATTRIBUTE_BYTES) {
        const bindingSid = ipText(bytes.subarray(BINDING_SID_OFFSET, SPECIFIED_SID_OFFSET));
        const specifiedSid = ipText(bytes.subarray(SPECIFIED_SID_OFFSET, BINDING_ATTRIBUTE_BYTES));
        return {
            typeName,
            bindingSid,
            specifiedSid,
            flags: bytes.readUInt16BE(0),
            display: bindingSid + ' · Specified ' + specifiedSid
        };
    }
    return { ...fallback, error: typeName + ' length is invalid' };
}

module.exports = { encodePolicyNlri, parsePolicyDescriptor, policyAttributes, describePolicyAttribute };
