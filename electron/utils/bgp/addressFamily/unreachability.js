const { isIP } = require('net');
const ipaddr = require('ipaddr.js');
const BgpConst = require('../../../const/bgpConst');
const { ipToBytes } = require('../../ipUtils');
const { OCTET_BITS } = require('./common');
const { parseIpPrefixNlri } = require('./ip');
const { normalizeReporters } = require('../../../../shared/bgpUnreachability.js');

// draft-tantsura-idr-unreachability-safi-06 §3. All lengths except the prefix are in octets.
const REPORTER = 1;
const REASON = 1;
const TIMESTAMP = 2;
const NLRI_LENGTH_BYTES = 2;
const PREFIX_LENGTH_BYTES = 1;
const PREFIX_OFFSET = NLRI_LENGTH_BYTES + PREFIX_LENGTH_BYTES;
const TLV_HEADER_BYTES = 3; // Type (1), Length (2).
const ASN_BYTES = 4;
const REPORTER_FIELDS_BYTES = BgpConst.IP_HOST_BYTE_LEN + ASN_BYTES;
const REPORTER_MIN_BYTES = TLV_HEADER_BYTES + REPORTER_FIELDS_BYTES;
const REASON_BYTES = 2;
const TIMESTAMP_BYTES = 8;

function reporterSize({ reason, timestamp }) {
    return (
        REPORTER_MIN_BYTES +
        (reason === undefined ? 0 : TLV_HEADER_BYTES + REASON_BYTES) +
        (timestamp === undefined ? 0 : TLV_HEADER_BYTES + TIMESTAMP_BYTES)
    );
}

function writeReporter(bytes, offset, reporter) {
    const { routerId, asn, reason, timestamp } = reporter;
    bytes[offset] = REPORTER;
    bytes.writeUInt16BE(reporterSize(reporter) - TLV_HEADER_BYTES, offset + 1);
    bytes.set(ipToBytes(routerId), offset + TLV_HEADER_BYTES);
    offset = bytes.writeUInt32BE(asn, offset + TLV_HEADER_BYTES + BgpConst.IP_HOST_BYTE_LEN);
    if (reason !== undefined) {
        bytes.set([REASON, 0, REASON_BYTES], offset);
        offset = bytes.writeUInt16BE(reason, offset + TLV_HEADER_BYTES);
    }
    if (timestamp !== undefined) {
        bytes.set([TIMESTAMP, 0, TIMESTAMP_BYTES], offset);
        offset = bytes.writeBigUInt64BE(BigInt(timestamp), offset + TLV_HEADER_BYTES);
    }
    return offset;
}

function encodeUnreachabilityNlri(route, afi, { withdraw = false } = {}) {
    const ip = route.ip ?? route.prefix;
    const mask = route.mask ?? route.length ?? route.prefixLength;
    const ipv4 = afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4;
    if ((!ipv4 && afi !== BgpConst.BGP_AFI_TYPE.AFI_IPV6) || isIP(ip) !== (ipv4 ? 4 : 6))
        throw new Error('不可达前缀与地址族不匹配');
    if (!/^\d+$/.test(String(mask)) || Number(mask) > (ipv4 ? BgpConst.IP_HOST_LEN : BgpConst.IPV6_HOST_LEN))
        throw new Error('不可达前缀长度无效');

    const prefix = ipToBytes(ip).slice(0, Math.ceil(mask / OCTET_BITS));
    if (mask % OCTET_BITS) prefix[prefix.length - 1] &= 0xff << (OCTET_BITS - (mask % OCTET_BITS));
    const reporters = withdraw ? [] : normalizeReporters(route.reporters);
    const size = PREFIX_OFFSET + prefix.length + reporters.reduce((sum, reporter) => sum + reporterSize(reporter), 0);
    if (size > BgpConst.BGP_MAX_PKT_SIZE)
        throw new Error(`不可达 NLRI 超出 BGP 报文长度限制 ${BgpConst.BGP_MAX_PKT_SIZE} 字节`);
    const bytes = Buffer.alloc(size);
    bytes.writeUInt16BE(size - NLRI_LENGTH_BYTES);
    bytes[NLRI_LENGTH_BYTES] = Number(mask);
    bytes.set(prefix, PREFIX_OFFSET);
    let offset = PREFIX_OFFSET + prefix.length;
    for (const reporter of reporters) offset = writeReporter(bytes, offset, reporter);
    return bytes;
}

// Both TLV levels have the same header. A bad length can only terminate the
// current container, never consume bytes from the next Reporter or NLRI.
function* readTlvs(bytes, label, warnings) {
    let offset = 0;
    while (offset < bytes.length) {
        if (offset + TLV_HEADER_BYTES > bytes.length) {
            warnings.push(`Truncated ${label} header`);
            break;
        }
        const type = bytes[offset];
        const length = bytes.readUInt16BE(offset + 1);
        offset += TLV_HEADER_BYTES;
        if (offset + length > bytes.length) {
            warnings.push(`Truncated ${label} value`);
            break;
        }
        yield { type, value: bytes.subarray(offset, offset + length) };
        offset += length;
    }
}

function parseReporters(bytes, warnings) {
    const reporters = [];
    for (const { type, value } of readTlvs(bytes, 'Reporter TLV', warnings)) {
        if (type !== REPORTER) continue;
        if (value.length < REPORTER_FIELDS_BYTES) {
            warnings.push('Discarded short Reporter TLV');
            continue;
        }
        const reporter = {
            routerId: value.subarray(0, BgpConst.IP_HOST_BYTE_LEN).join('.'),
            asn: value.readUInt32BE(BgpConst.IP_HOST_BYTE_LEN)
        };
        for (const sub of readTlvs(value.subarray(REPORTER_FIELDS_BYTES), 'Reporter Sub-TLV', warnings)) {
            if (sub.type === REASON && reporter.reason === undefined) {
                if (sub.value.length === REASON_BYTES) reporter.reason = sub.value.readUInt16BE();
                else warnings.push('Discarded invalid Reason Sub-TLV');
            }
            if (sub.type === TIMESTAMP && reporter.timestamp === undefined) {
                if (sub.value.length === TIMESTAMP_BYTES) reporter.timestamp = sub.value.readBigUInt64BE().toString();
                else warnings.push('Discarded invalid Timestamp Sub-TLV');
            }
        }
        reporters.push(reporter);
    }
    return reporters;
}

function parseUnreachabilityNlri(buffer, position, afi, isWithdrawn = false) {
    // §5.1: stop parsing this sequence on the first structural error.
    const invalid = error => ({
        position: buffer.length,
        route: { valid: false, errors: [`Unreachability NLRI ${error}`] }
    });
    if (position + NLRI_LENGTH_BYTES > buffer.length) return invalid('length is truncated');
    const length = buffer.readUInt16BE(position);
    position += NLRI_LENGTH_BYTES;
    const end = position + length;
    if (end > buffer.length || length < PREFIX_LENGTH_BYTES) return invalid('length is inconsistent');
    const prefixLength = buffer[position];
    const prefixBytes = Math.ceil(prefixLength / OCTET_BITS);
    if (length < PREFIX_LENGTH_BYTES + prefixBytes + (isWithdrawn ? 0 : REPORTER_MIN_BYTES))
        return invalid('length is too short');
    if (afi !== BgpConst.BGP_AFI_TYPE.AFI_IPV4 && afi !== BgpConst.BGP_AFI_TYPE.AFI_IPV6)
        return invalid('AFI is invalid');
    if (prefixLength > (afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 ? BgpConst.IP_HOST_LEN : BgpConst.IPV6_HOST_LEN))
        return invalid('prefix length exceeds AFI bounds');

    const { position: start, route } = parseIpPrefixNlri(buffer, position, afi);
    // Match the canonical form used by locally generated routes and SQLite keys.
    if (afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6) route.prefix = ipaddr.parse(route.prefix).toString();
    route.nlriLength = length;
    const warnings = [];
    if (isWithdrawn) {
        if (start < end) warnings.push('Ignored trailing data in Unreachability withdrawal');
    } else {
        route.reporters = parseReporters(buffer.subarray(start, end), warnings);
        if (!route.reporters.length) warnings.push('Unreachability NLRI has no valid Reporter TLVs');
    }
    if (warnings.length) route.warnings = warnings;
    return { position: end, route };
}

module.exports = { encodeUnreachabilityNlri, parseUnreachabilityNlri };
