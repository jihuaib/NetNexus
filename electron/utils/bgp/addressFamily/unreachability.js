const { isIP } = require('net');
const ipaddr = require('ipaddr.js');
const BgpConst = require('../../../const/bgpConst');
const { ipToBytes } = require('../../ipUtils');
const { parseIpPrefixNlri } = require('./ip');
const { normalizeReporters } = require('../../../../shared/bgpUnreachability.js');

// draft-tantsura-idr-unreachability-safi-06 §3. All lengths except the prefix are in octets.
const REPORTER = 1;
const REASON = 1;
const TIMESTAMP = 2;
const REPORTER_MIN_BYTES = 11; // Type (1), Length (2), Router ID (4), ASN (4).

function reporterSize({ reason, timestamp }) {
    return REPORTER_MIN_BYTES + (reason === undefined ? 0 : 5) + (timestamp === undefined ? 0 : 11);
}

function writeReporter(bytes, offset, reporter) {
    const { routerId, asn, reason, timestamp } = reporter;
    bytes[offset] = REPORTER;
    bytes.writeUInt16BE(reporterSize(reporter) - 3, offset + 1);
    bytes.set(ipToBytes(routerId), offset + 3);
    offset = bytes.writeUInt32BE(asn, offset + 7);
    if (reason !== undefined) {
        bytes.set([REASON, 0, 2], offset);
        offset = bytes.writeUInt16BE(reason, offset + 3);
    }
    if (timestamp !== undefined) {
        bytes.set([TIMESTAMP, 0, 8], offset);
        offset = bytes.writeBigUInt64BE(BigInt(timestamp), offset + 3);
    }
    return offset;
}

function encodeUnreachabilityNlri(route, afi, { withdraw = false } = {}) {
    const ip = route.ip ?? route.prefix;
    const mask = route.mask ?? route.length ?? route.prefixLength;
    const ipv4 = afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4;
    if ((!ipv4 && afi !== BgpConst.BGP_AFI_TYPE.AFI_IPV6) || isIP(ip) !== (ipv4 ? 4 : 6))
        throw new Error('不可达前缀与地址族不匹配');
    if (!/^\d+$/.test(String(mask)) || Number(mask) > (ipv4 ? 32 : 128)) throw new Error('不可达前缀长度无效');

    const prefix = ipToBytes(ip).slice(0, Math.ceil(mask / 8));
    if (mask % 8) prefix[prefix.length - 1] &= 0xff << (8 - (mask % 8));
    const reporters = withdraw ? [] : normalizeReporters(route.reporters);
    const size = 3 + prefix.length + reporters.reduce((sum, reporter) => sum + reporterSize(reporter), 0);
    if (size > BgpConst.BGP_MAX_PKT_SIZE)
        throw new Error(`不可达 NLRI 超出 BGP 报文长度限制 ${BgpConst.BGP_MAX_PKT_SIZE} 字节`);
    const bytes = Buffer.alloc(size);
    bytes.writeUInt16BE(size - 2);
    bytes[2] = Number(mask);
    bytes.set(prefix, 3);
    let offset = 3 + prefix.length;
    for (const reporter of reporters) offset = writeReporter(bytes, offset, reporter);
    return bytes;
}

// Both TLV levels have the same header. A bad length can only terminate the
// current container, never consume bytes from the next Reporter or NLRI.
function* readTlvs(bytes, label, warnings) {
    let offset = 0;
    while (offset < bytes.length) {
        if (offset + 3 > bytes.length) {
            warnings.push(`Truncated ${label} header`);
            break;
        }
        const type = bytes[offset];
        const length = bytes.readUInt16BE(offset + 1);
        offset += 3;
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
        if (value.length < 8) {
            warnings.push('Discarded short Reporter TLV');
            continue;
        }
        const reporter = { routerId: value.subarray(0, 4).join('.'), asn: value.readUInt32BE(4) };
        for (const sub of readTlvs(value.subarray(8), 'Reporter Sub-TLV', warnings)) {
            if (sub.type === REASON && reporter.reason === undefined) {
                if (sub.value.length === 2) reporter.reason = sub.value.readUInt16BE();
                else warnings.push('Discarded invalid Reason Sub-TLV');
            }
            if (sub.type === TIMESTAMP && reporter.timestamp === undefined) {
                if (sub.value.length === 8) reporter.timestamp = sub.value.readBigUInt64BE().toString();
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
    if (position + 2 > buffer.length) return invalid('length is truncated');
    const length = buffer.readUInt16BE(position);
    position += 2;
    const end = position + length;
    if (end > buffer.length || length < 1) return invalid('length is inconsistent');
    const prefixLength = buffer[position];
    const trailingBytes = length - 1 - Math.ceil(prefixLength / 8);
    // The simulator also supports prefix-only announcements. A partial Reporter is still invalid.
    if (trailingBytes < 0 || (!isWithdrawn && trailingBytes > 0 && trailingBytes < REPORTER_MIN_BYTES))
        return invalid('length is too short');
    if (afi !== BgpConst.BGP_AFI_TYPE.AFI_IPV4 && afi !== BgpConst.BGP_AFI_TYPE.AFI_IPV6)
        return invalid('AFI is invalid');
    if (prefixLength > (afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 ? 32 : 128))
        return invalid('prefix length exceeds AFI bounds');

    const { position: start, route } = parseIpPrefixNlri(buffer, position, afi);
    // Match the canonical form used by locally generated routes and SQLite keys.
    if (afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6) route.prefix = ipaddr.parse(route.prefix).toString();
    route.nlriLength = length;
    const warnings = [];
    if (isWithdrawn) {
        if (trailingBytes > 0) warnings.push('Ignored trailing data in Unreachability withdrawal');
    } else {
        route.reporters = parseReporters(buffer.subarray(start, end), warnings);
        if (trailingBytes > 0 && !route.reporters.length)
            warnings.push('Unreachability NLRI has no valid Reporter TLVs');
    }
    if (warnings.length) route.warnings = warnings;
    return { position: end, route };
}

module.exports = { encodeUnreachabilityNlri, parseUnreachabilityNlri };
