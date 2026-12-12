const ipaddr = require('ipaddr.js');
const { unsigned, tlv, ipBytes } = require('./bgpLsEncoding');
const { rdStringToBytes } = require('./bgpEncoding');

const ipText = bytes => ipaddr.fromByteArray([...bytes]).toString();

// RFC 9857 §§3–4. Endpoint and Originator Address have independent address families.
function encodePolicyNlri(row) {
    const headend = ipBytes(row.headend);
    const local = Buffer.concat([
        tlv(512, unsigned(row.asn)),
        tlv(516, ipBytes(row.routerId)),
        tlv(headend.length === 4 ? 1028 : 1029, headend)
    ]);
    const endpoint = ipBytes(row.endpoint);
    const originator = ipBytes(row.originatorAddress);
    const flags = (endpoint.length === 16 ? 0x80 : 0) | (originator.length === 16 ? 0x40 : 0);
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
        Buffer.from([9]),
        Buffer.from(row.identifier.slice(2), 'hex'),
        tlv(256, local),
        tlv(554, descriptor)
    ]);
}

function parsePolicyDescriptor(bytes) {
    const epLength = bytes[1] & 0x80 ? 16 : 4;
    const originatorLength = bytes[1] & 0x40 ? 16 : 4;
    if (bytes.length !== 16 + epLength + originatorLength)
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
    const header = Buffer.alloc(12);
    header.writeUInt16BE(srv6 ? 0xf800 : 0x7800); // D for SRv6, E/C/V/R for an explicit, resolved list.
    header.writeUInt32BE(1, 8); // One list of weight 1.
    return Buffer.concat([
        header,
        ...segments.map(segment =>
            tlv(
                1206,
                Buffer.concat([
                    Buffer.from([srv6 ? 2 : 1, 0, 0xf0, 0]), // S/E/V/R, no algorithm specified.
                    srv6 ? ipBytes(segment) : unsigned(segment * 4096),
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
    const flags = row.segments.length ? 0x1800 : 0;
    add(1202, Buffer.concat([Buffer.from([128, 0]), unsigned(flags, 2), unsigned(row.preference)]));
    if (row.candidateName) add(1203, Buffer.from(row.candidateName));
    if (row.segments.length) add(1205, segmentList(row.segments));
    if (row.bindingSid) {
        const sid = ipBytes(row.bindingSid);
        add(1212, Buffer.concat([Buffer.from([0x80, 0, 0, 0]), sid, sid]));
    }
    if (row.policyName) add(1213, Buffer.from(row.policyName));
    return result;
}

const names = {
    1202: 'SR Candidate Path State',
    1203: 'SR Candidate Path Name',
    1205: 'SR Segment List',
    1212: 'SRv6 Binding SID',
    1213: 'SR Policy Name'
};

function parseSegmentList(bytes) {
    const segments = [];
    for (let pos = 12; pos < bytes.length; ) {
        if (pos + 4 > bytes.length) return { error: 'SR Segment List sub-TLV header is truncated' };
        const type = bytes.readUInt16BE(pos);
        const end = pos + 4 + bytes.readUInt16BE(pos + 2);
        if (end > bytes.length) return { error: 'SR Segment List sub-TLV exceeds parent length' };
        const data = bytes.subarray(pos + 4, end);
        pos = end;
        if (type !== 1206) continue;
        if (data.length < 4) return { error: 'SR Segment header is truncated' };
        if (![1, 2].includes(data[0])) {
            segments.push('Type ' + data[0]);
            continue;
        }
        const width = data[0] === 2 ? 16 : 4;
        if (data.length < 5 + width) return { error: 'SR Segment SID or algorithm is truncated' };
        segments.push(width === 16 ? ipText(data.subarray(4, 20)) : data.readUInt32BE(4) >>> 12);
    }
    const weight = bytes.readUInt32BE(8);
    return { weight, segments, display: `Weight ${weight} · ${segments.join(' → ')}` };
}

function describePolicyAttribute(type, bytes) {
    const typeName = names[type];
    if (!typeName) return null;
    const fallback = { typeName, display: '0x' + bytes.toString('hex') };
    if (type === 1202 && bytes.length === 8) {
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
    if (type === 1203 || type === 1213) return { typeName, display: bytes.toString('utf8') };
    if (type === 1205 && bytes.length >= 12) return { ...fallback, ...parseSegmentList(bytes) };
    if (type === 1212 && bytes.length >= 36) {
        const bindingSid = ipText(bytes.subarray(4, 20));
        const specifiedSid = ipText(bytes.subarray(20, 36));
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
