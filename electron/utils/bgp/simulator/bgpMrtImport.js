const fs = require('fs');
const zlib = require('zlib');
const { ipv4BufferToString, ipv6BufferToString } = require('../../ipUtils');
const { parseAsPath } = require('../bgpAsPath');
const {
    BGP_AS_PATH_TYPE,
    BGP_PATH_ATTR: ATTR,
    BGP_PATH_ATTR_FLAGS: FLAGS,
    EXT_COMMUNITY_TYPE,
    EXT_COMMUNITY_SUB_TYPE,
    IP_HOST_LEN,
    IPV6_HOST_LEN,
    IP_HOST_BYTE_LEN,
    IPV6_HOST_BYTE_LEN
} = require('../../../const/bgpConst');
const { MAX_AS2, OPTIONAL_TRANSITIVE } = require('../bgpWire');
const { TYPE, SUBTYPE, PEER_FLAGS, HEADER_BYTES, AFI, SAFI } = require('./bgpMrtTypes');

// Bound retained data even when a corrupt header declares an enormous record.
const MAX_MRT_RECORD_LENGTH = 64 * 1024 * 1024;
const RIB_SUBTYPES = new Map([
    [SUBTYPE.RIB_IPV4_UNICAST, { afi: AFI.AFI_IPV4, safi: SAFI.SAFI_UNICAST, addPath: false }],
    [SUBTYPE.RIB_IPV6_UNICAST, { afi: AFI.AFI_IPV6, safi: SAFI.SAFI_UNICAST, addPath: false }],
    [SUBTYPE.RIB_IPV4_UNICAST_ADDPATH, { afi: AFI.AFI_IPV4, safi: SAFI.SAFI_UNICAST, addPath: true }],
    [SUBTYPE.RIB_IPV6_UNICAST_ADDPATH, { afi: AFI.AFI_IPV6, safi: SAFI.SAFI_UNICAST, addPath: true }]
]);

function reader(data, context) {
    let offset = 0;
    return {
        bytes(length) {
            if (offset + length > data.length) throw new Error(`MRT ${context}截断（偏移${offset}）`);
            const value = data.subarray(offset, offset + length);
            offset += length;
            return value;
        },
        uint8() {
            return this.bytes(1)[0];
        },
        uint16() {
            return this.bytes(2).readUInt16BE(0);
        },
        uint32() {
            return this.bytes(4).readUInt32BE(0);
        },
        end() {
            if (offset !== data.length) throw new Error(`MRT ${context}含多余数据（偏移${offset}）`);
        }
    };
}

function prefixAddress(bytes, mask, afi) {
    if (mask > (afi === AFI.AFI_IPV4 ? IP_HOST_LEN : IPV6_HOST_LEN))
        throw new Error(`MRT IPv${afi === AFI.AFI_IPV4 ? 4 : 6}前缀长度无效: ${mask}`);
    const prefix = bytes.subarray(0, Math.ceil(mask / 8));
    return afi === AFI.AFI_IPV4 ? ipv4BufferToString(prefix, mask) : ipv6BufferToString(prefix, mask);
}

function parsePeerIndexTable(data) {
    const input = reader(data, 'PEER_INDEX_TABLE');
    input.bytes(4);
    input.bytes(input.uint16());
    const count = input.uint16();
    for (let index = 0; index < count; index++) {
        const type = input.uint8();
        input.bytes(
            4 + (type & PEER_FLAGS.IPV6 ? IPV6_HOST_BYTE_LEN : IP_HOST_BYTE_LEN) + (type & PEER_FLAGS.AS4 ? 4 : 2)
        );
    }
    input.end();
    return count;
}

function decodeAsPath(value, asnSize) {
    const { segments, errors } = parseAsPath(value, asnSize);
    if (errors.length) return null;
    // One descriptor represents one segment type. Retain mixed paths and
    // noncanonical segment boundaries as raw bytes to avoid flattening them.
    const type = segments[0]?.type ?? BGP_AS_PATH_TYPE.AS_SEQUENCE;
    if (
        segments.some(
            (segment, index) =>
                segment.type !== type || (index < segments.length - 1 && segment.asNumbers.length !== 255)
        )
    )
        return null;
    const entry = { type: 'asPath', value: segments.map(segment => segment.asNumbers.join(' ')).join(' ') };
    if (type !== BGP_AS_PATH_TYPE.AS_SEQUENCE) entry.segmentType = type;
    return entry;
}

function rawAttribute(flags, code, bytes) {
    const extended = Boolean(flags & FLAGS.EXTENDED_LENGTH) || bytes.length > 0xff;
    const header = Buffer.alloc(extended ? 4 : 3);
    header.set([extended ? flags | FLAGS.EXTENDED_LENGTH : flags, code]);
    if (extended) header.writeUInt16BE(bytes.length, 2);
    else header[2] = bytes.length;
    return Buffer.concat([header, bytes]).toString('hex');
}

function convertAs2RawAttribute(flags, value) {
    const segments = [];
    for (let offset = 0; offset < value.length; ) {
        if (offset + 2 > value.length) throw new Error('MRT AS_PATH段头截断');
        const type = value[offset];
        const count = value[offset + 1];
        offset += 2;
        if (offset + count * 2 > value.length) throw new Error('MRT AS_PATH两字节ASN段截断');
        const segment = Buffer.alloc(2 + count * 4);
        segment.set([type, count]);
        for (let index = 0; index < count; index++, offset += 2)
            segment.writeUInt32BE(value.readUInt16BE(offset), 2 + index * 4);
        segments.push(segment);
    }
    return rawAttribute(flags, ATTR.AS_PATH, Buffer.concat(segments));
}

function decodeExtendedCommunities(value) {
    const communities = [];
    for (let offset = 0; offset < value.length; offset += 8) {
        const bytes = value.subarray(offset, offset + 8);
        const subtype =
            bytes[1] === EXT_COMMUNITY_SUB_TYPE.RT ? 'rt' : bytes[1] === EXT_COMMUNITY_SUB_TYPE.SOO ? 'soo' : null;
        let token;
        if (subtype && bytes[0] === EXT_COMMUNITY_TYPE.AS2)
            token = `${subtype}:${bytes.readUInt16BE(2)}:${bytes.readUInt32BE(4)}`;
        else if (subtype && bytes[0] === EXT_COMMUNITY_TYPE.IP)
            token = `${subtype}:${Array.from(bytes.subarray(2, 6)).join('.')}:${bytes.readUInt16BE(6)}`;
        else if (subtype && bytes[0] === EXT_COMMUNITY_TYPE.AS4 && bytes.readUInt32BE(2) > MAX_AS2)
            token = `${subtype}:${bytes.readUInt32BE(2)}:${bytes.readUInt16BE(6)}`;
        // Small ASNs encoded as AS4 would become AS2 if represented as tokens.
        communities.push(token || `hex:${bytes.toString('hex')}`);
    }
    return communities;
}

function parseMpNextHop(value, compact, afi, safi) {
    let bytes;
    if (compact) {
        if (!value.length || value.length !== value[0] + 1) throw new Error('MRT紧凑MP_REACH下一跳长度无效');
        bytes = value.subarray(1);
    } else {
        if (value.length < 5 || value.length < value[3] + 5) throw new Error('MRT MP_REACH下一跳截断');
        if (value.readUInt16BE(0) !== afi || value[2] !== safi) throw new Error('MRT MP_REACH地址族与RIB不匹配');
        bytes = value.subarray(4, 4 + value[3]);
    }
    if (![0, 4, 16, 32].includes(bytes.length)) throw new Error(`MRT MP_REACH不支持的下一跳长度: ${bytes.length}`);
    return {
        mpNextHop:
            bytes.length === 0
                ? null
                : bytes.length === 4
                  ? ipv4BufferToString(bytes, 32)
                  : ipv6BufferToString(bytes.subarray(0, 16), 128),
        ...(bytes.length === 32 ? { mrtMpNextHopBytes: bytes.toString('hex') } : {})
    };
}

function parseBgpAttributes(buffer, { asnSize, compact, afi, safi }) {
    const attrs = { attributePolicy: 'configured', configuredAttributes: [], pathAttributes: [] };
    const nlri = { nlriEncoding: 'auto', mpNextHop: null };
    let hasMp = false;
    for (let offset = 0; offset < buffer.length; ) {
        if (buffer.length - offset < 3) throw new Error('MRT路径属性头截断');
        const flags = buffer[offset];
        const code = buffer[offset + 1];
        const headerLength = flags & FLAGS.EXTENDED_LENGTH ? 4 : 3;
        if (buffer.length - offset < headerLength) throw new Error('MRT路径属性长度字段截断');
        const length = headerLength === 4 ? buffer.readUInt16BE(offset + 2) : buffer[offset + 2];
        const end = offset + headerLength + length;
        if (end > buffer.length) throw new Error('MRT路径属性值截断');
        const value = buffer.subarray(offset + headerLength, end);
        const raw = buffer.subarray(offset, end).toString('hex');
        offset = end;
        if (code === ATTR.MP_REACH_NLRI) {
            if (hasMp) throw new Error('MRT RIB含多个MP_REACH下一跳，无法无损导入');
            hasMp = true;
            const { mrtMpNextHopBytes, ...mp } = parseMpNextHop(value, compact, afi, safi);
            Object.assign(nlri, mp, { nlriEncoding: 'mpReach' });
            if (mrtMpNextHopBytes) attrs.mrtMpNextHopBytes = mrtMpNextHopBytes;
            continue;
        }
        let entry;
        const regularFlags = flags & ~FLAGS.EXTENDED_LENGTH;
        if (code === ATTR.ORIGIN && regularFlags === FLAGS.TRANSITIVE && value.length === 1)
            entry = { type: 'origin', value: value[0] };
        else if (code === ATTR.AS_PATH && regularFlags === FLAGS.TRANSITIVE) entry = decodeAsPath(value, asnSize);
        else if (code === ATTR.NEXT_HOP && regularFlags === FLAGS.TRANSITIVE && value.length === 4)
            entry = { type: 'nextHop', value: ipv4BufferToString(value, 32) };
        else if (code === ATTR.MED && regularFlags === FLAGS.OPTIONAL && value.length === 4)
            entry = { type: 'med', value: value.readUInt32BE(0) };
        else if (code === ATTR.LOCAL_PREF && regularFlags === FLAGS.TRANSITIVE && value.length === 4)
            entry = { type: 'localPref', value: value.readUInt32BE(0) };
        else if (code === ATTR.ATOMIC_AGGREGATE && flags === FLAGS.TRANSITIVE && value.length === 0)
            entry = { type: 'atomicAggregate', value: true };
        else if (code === ATTR.AGGREGATOR && flags === OPTIONAL_TRANSITIVE && value.length === asnSize + 4) {
            entry = {
                type: 'aggregator',
                value: { as: value.readUIntBE(0, asnSize), ip: ipv4BufferToString(value.subarray(asnSize), 32) }
            };
        } else if (code === ATTR.ORIGINATOR_ID && flags === FLAGS.OPTIONAL && value.length === 4)
            entry = { type: 'originatorId', value: ipv4BufferToString(value, 32) };
        else if (
            code === ATTR.CLUSTER_LIST &&
            flags === (length > 255 ? FLAGS.OPTIONAL | FLAGS.EXTENDED_LENGTH : FLAGS.OPTIONAL) &&
            length > 0 &&
            length % 4 === 0
        ) {
            const clusters = [];
            for (let index = 0; index < length; index += 4)
                clusters.push(ipv4BufferToString(value.subarray(index, index + 4), 32));
            entry = { type: 'clusterList', value: clusters };
        } else if (code === ATTR.COMMUNITY && regularFlags === OPTIONAL_TRANSITIVE && value.length % 4 === 0) {
            const communities = [];
            for (let index = 0; index < value.length; index += 4)
                communities.push(`${value.readUInt16BE(index)}:${value.readUInt16BE(index + 2)}`);
            entry = { type: 'communities', value: communities };
        } else if (code === ATTR.EXTENDED_COMMUNITIES && regularFlags === OPTIONAL_TRANSITIVE && value.length % 8 === 0)
            entry = { type: 'extendedCommunities', value: decodeExtendedCommunities(value) };
        if (!entry) {
            let custom = raw;
            if (code === ATTR.AS_PATH && asnSize === 2) custom = convertAs2RawAttribute(flags, value);
            else if (code === ATTR.AGGREGATOR && asnSize === 2 && value.length === 6) {
                const asn = Buffer.alloc(4);
                asn.writeUInt32BE(value.readUInt16BE(0));
                custom = rawAttribute(flags, code, Buffer.concat([asn, value.subarray(2)]));
            }
            entry = { type: 'custom', value: custom };
        }
        attrs.pathAttributes.push(entry);
        if (!attrs.configuredAttributes.includes(entry.type)) attrs.configuredAttributes.push(entry.type);
        if (entry.type === 'custom') attrs.customAttr = (attrs.customAttr || '') + entry.value;
        else if (!Object.hasOwn(attrs, entry.type)) attrs[entry.type] = entry.value;
    }
    return { ...attrs, ...nlri };
}

function parseRibEntry(data, subtype, targetAfi, targetSafi, peerCount) {
    const input = reader(data, `RIB subtype ${subtype}`);
    input.uint32();
    const generic = subtype === SUBTYPE.RIB_GENERIC || subtype === SUBTYPE.RIB_GENERIC_ADDPATH;
    const definition = generic
        ? { afi: input.uint16(), safi: input.uint8(), addPath: subtype === SUBTYPE.RIB_GENERIC_ADDPATH }
        : RIB_SUBTYPES.get(subtype);
    const { afi, safi, addPath } = definition;
    if (![AFI.AFI_IPV4, AFI.AFI_IPV6].includes(afi) || ![SAFI.SAFI_UNICAST, SAFI.SAFI_LABEL_UNICAST].includes(safi))
        return [];
    if (afi !== targetAfi || safi !== targetSafi) return [];
    const pathId = generic && addPath ? input.uint32() : 0;
    const nlriBits = input.uint8();
    const nlriBytes = input.bytes(Math.ceil(nlriBits / 8));
    let mask = nlriBits;
    let prefix = nlriBytes;
    let label;
    if (safi === SAFI.SAFI_LABEL_UNICAST) {
        if (nlriBits < 24 || nlriBytes.length < 3) throw new Error('MRT Label NLRI缺少完整标签');
        if (!(nlriBytes[2] & 1)) throw new Error('MRT多标签栈无法无损导入');
        label = ((nlriBytes[0] << 16) | (nlriBytes[1] << 8) | nlriBytes[2]) >>> 4;
        mask -= 24;
        prefix = nlriBytes.subarray(3);
    }
    const ip = prefixAddress(prefix, mask, afi);
    const entryCount = input.uint16();
    const entries = [];
    let firstPeer;
    for (let index = 0; index < entryCount; index++) {
        const peer = input.uint16();
        if (peerCount !== null && peer >= peerCount) throw new Error(`MRT RIB Peer Index无效: ${peer}`);
        const originatedTime = input.uint32();
        const entryPathId = addPath && !generic ? input.uint32() : pathId;
        const attributes = input.bytes(input.uint16());
        if (firstPeer === undefined) firstPeer = peer;
        if (peer === firstPeer) {
            const attrs = parseBgpAttributes(attributes, { asnSize: 4, compact: true, afi, safi });
            entries.push({
                ip,
                mask,
                pathId: entryPathId,
                ...(safi === SAFI.SAFI_LABEL_UNICAST ? { label } : {}),
                createdAtMs: originatedTime * 1000,
                ...attrs
            });
        }
    }
    input.end();
    return entries;
}

function parseTableDump(data, afi) {
    const input = reader(data, 'TABLE_DUMP');
    input.bytes(4);
    const prefix = input.bytes(afi === AFI.AFI_IPV4 ? IP_HOST_BYTE_LEN : IPV6_HOST_BYTE_LEN);
    const mask = input.uint8();
    input.uint8();
    const originatedTime = input.uint32();
    input.bytes(afi === AFI.AFI_IPV4 ? IP_HOST_BYTE_LEN : IPV6_HOST_BYTE_LEN);
    input.uint16();
    const attrs = parseBgpAttributes(input.bytes(input.uint16()), {
        asnSize: 2,
        compact: false,
        afi,
        safi: SAFI.SAFI_UNICAST
    });
    input.end();
    return { ip: prefixAddress(prefix, mask, afi), mask, pathId: 0, createdAtMs: originatedTime * 1000, ...attrs };
}

/** Streams one peer's entries per RIB record, retaining its ADD-PATH paths. */
async function* iterateMrtRoutes(filePath, limit = 10000, targetAfi, onProgress, targetSafi = SAFI.SAFI_UNICAST) {
    if (!fs.existsSync(filePath)) throw new Error(`文件不存在: ${filePath}`);
    const numericLimit = Number(limit);
    const routeLimit = Number.isFinite(numericLimit) ? Math.max(0, Math.floor(numericLimit)) : 10000;
    if (onProgress) onProgress('正在准备解析 MRT 文件...');
    if (routeLimit === 0) return;
    const readStream = fs.createReadStream(filePath);
    let input = readStream;
    let readError = null;
    let forwardReadError = null;
    if (filePath.endsWith('.gz')) {
        input = zlib.createGunzip();
        forwardReadError = error => {
            readError = error;
            input.destroy(error);
        };
        readStream.on('error', forwardReadError);
        readStream.pipe(input);
    }
    let buffer = Buffer.alloc(0);
    let count = 0;
    let lastReportedCount = 0;
    let peerCount = null;
    try {
        for await (const chunk of input) {
            buffer = buffer.length === 0 ? chunk : Buffer.concat([buffer, chunk]);
            while (buffer.length >= HEADER_BYTES && count < routeLimit) {
                const length = buffer.readUInt32BE(8);
                if (length > MAX_MRT_RECORD_LENGTH) throw new Error(`MRT 记录长度异常: ${length}`);
                const recordLength = HEADER_BYTES + length;
                if (buffer.length < recordLength) break;
                const type = buffer.readUInt16BE(4);
                const subtype = buffer.readUInt16BE(6);
                const data = buffer.subarray(HEADER_BYTES, recordLength);
                buffer = buffer.subarray(recordLength);
                let routes = [];
                if (type === TYPE.TABLE_DUMP_V2 && subtype === SUBTYPE.PEER_INDEX_TABLE)
                    peerCount = parsePeerIndexTable(data);
                else if (
                    type === TYPE.TABLE_DUMP_V2 &&
                    (RIB_SUBTYPES.has(subtype) ||
                        subtype === SUBTYPE.RIB_GENERIC ||
                        subtype === SUBTYPE.RIB_GENERIC_ADDPATH)
                )
                    routes = parseRibEntry(data, subtype, targetAfi, targetSafi, peerCount);
                else if (type === TYPE.TABLE_DUMP && (subtype === AFI.AFI_IPV4 || subtype === AFI.AFI_IPV6)) {
                    const afi = subtype;
                    if (afi === targetAfi && targetSafi === SAFI.SAFI_UNICAST) routes = [parseTableDump(data, afi)];
                }
                for (const route of routes) {
                    if (count >= routeLimit) break;
                    count++;
                    if (count - lastReportedCount >= 500) {
                        if (onProgress) onProgress(`已解析 ${count} 条路由...`);
                        lastReportedCount = count;
                    }
                    yield route;
                }
            }
            if (count >= routeLimit) return;
        }
        if (readError) throw readError;
        if (buffer.length) throw new Error(`MRT文件截断: 仍有${buffer.length}字节不完整记录`);
    } finally {
        if (forwardReadError) readStream.removeListener('error', forwardReadError);
        if (!readStream.destroyed) readStream.destroy();
        if (input !== readStream && !input.destroyed) input.destroy();
    }
}

module.exports = { iterateMrtRoutes };
