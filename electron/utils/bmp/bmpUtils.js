const BmpConst = require('../../const/bmpConst');
const BgpConst = require('../../const/bgpConst');
const { rdBufferToString } = require('../bgp/bgpEncoding');
const { ipv4BufferToString, ipv6BufferToString } = require('../ipUtils');
const { getInitiationBgpInstanceName } = require('../../../shared/bmpSourceInstance');

const COMMON_HEADER = { VERSION: 0, LENGTH: 1, TYPE: 5 };
const PEER_ADDRESS_BYTES = BgpConst.IPV6_HOST_BYTE_LEN;
const PEER_AS_BYTES = 4;
const TIMESTAMP_FIELD_BYTES = 4;
const TIMESTAMP_BYTES = TIMESTAMP_FIELD_BYTES * 2; // seconds + microseconds
const TIMESTAMP_TLV_LENGTHS = [TIMESTAMP_BYTES, TIMESTAMP_BYTES + 1, TIMESTAMP_BYTES + 2];
const PEER_HEADER_BYTES =
    2 + BgpConst.BGP_RD_LEN + PEER_ADDRESS_BYTES + PEER_AS_BYTES + BgpConst.IP_HOST_BYTE_LEN + TIMESTAMP_BYTES;
const MICROSECONDS_PER_SECOND = 1000000;
const MICROSECONDS_PER_MS = 1000;
const MS_PER_SECOND = 1000;

const TLV_TYPE_BYTES = 2;
const TLV_LENGTH_BYTES = 2;
const TLV_HEADER_BYTES = TLV_TYPE_BYTES + TLV_LENGTH_BYTES;
const TLV_INDEX_BYTES = 2;
const INDEXED_TLV_HEADER_BYTES = TLV_HEADER_BYTES + TLV_INDEX_BYTES;
const GLOBAL_TLV_INDEX = 0;
const ENTERPRISE_NUMBER_BYTES = 4;
const SEQUENCE_NUMBER_BYTES = 8;
const SHORT_SEQUENCE_BYTES = 4;
const STATS_COUNT_BYTES = 4;
const COUNTER32_BYTES = 4;
const COUNTER64_BYTES = 8;
const AFI_BYTES = 2;
const AFI_SAFI_BYTES = AFI_BYTES + 1;
const TLV_ENTERPRISE_FLAG = 0x8000;
const TLV_GROUP_FLAG = 0x8000;
const TLV_TYPE_MASK = 0x7fff;
const TLV_INDEX_MASK = 0x7fff;

const PER_AFI_SAFI_STATS_TYPES = new Set([
    BmpConst.BMP_STATS_TYPE.NUM_PER_AFI_SAFI_ADJ_RIB_IN,
    BmpConst.BMP_STATS_TYPE.NUM_PER_AFI_SAFI_LOC_RIB,
    BmpConst.BMP_STATS_TYPE.NUM_PER_AFI_SAFI_PRE_POLICY_ADJ_RIB_OUT,
    BmpConst.BMP_STATS_TYPE.NUM_PER_AFI_SAFI_POST_POLICY_ADJ_RIB_OUT,
    BmpConst.BMP_STATS_TYPE.NUM_PER_AFI_SAFI_PRE_POLICY_ADJ_RIB_IN,
    BmpConst.BMP_STATS_TYPE.NUM_PER_AFI_SAFI_POST_POLICY_ADJ_RIB_IN
]);

function getInitiationTlvName(tlvType) {
    switch (tlvType) {
        case BmpConst.BMP_INITIATION_TLV_TYPE.STRING:
            return 'string';
        case BmpConst.BMP_INITIATION_TLV_TYPE.SYS_NAME:
            return 'sysName';
        case BmpConst.BMP_INITIATION_TLV_TYPE.SYS_DESC:
            return 'sysDesc';
        default:
            return `tlv${tlvType}`;
    }
}

function parseCommonHeader(buffer) {
    if (!Buffer.isBuffer(buffer) || buffer.length < BmpConst.BMP_HEADER_LENGTH) {
        return {
            valid: false,
            error: 'BMP common header is truncated'
        };
    }

    return {
        valid: true,
        version: buffer.readUInt8(COMMON_HEADER.VERSION),
        length: buffer.readUInt32BE(COMMON_HEADER.LENGTH),
        type: buffer.readUInt8(COMMON_HEADER.TYPE)
    };
}

function toUnixTimestampMs(seconds, microseconds = 0) {
    const secondsValue = Number(seconds);
    const microsecondsValue = Number(microseconds);
    if (!Number.isInteger(secondsValue) || secondsValue < 0) {
        return null;
    }
    if (
        !Number.isInteger(microsecondsValue) ||
        microsecondsValue < 0 ||
        microsecondsValue > MICROSECONDS_PER_SECOND - 1
    ) {
        return secondsValue * MS_PER_SECOND;
    }
    return secondsValue * MS_PER_SECOND + Math.floor(microsecondsValue / MICROSECONDS_PER_MS);
}

// The address field is always 16 octets. IPv4 occupies its last four.
function parsePeerAddress(buffer, offset, flags) {
    const end = offset + PEER_ADDRESS_BYTES;
    if (flags & BmpConst.BMP_SESSION_FLAGS.IPV6) {
        return ipv6BufferToString(buffer.subarray(offset, end), BgpConst.IPV6_HOST_LEN);
    }
    return ipv4BufferToString(buffer.subarray(end - BgpConst.IP_HOST_BYTE_LEN, end), BgpConst.IP_HOST_LEN);
}

function parsePeerHeader(buffer, offset = 0) {
    const startOffset = offset;
    if (!Buffer.isBuffer(buffer) || offset + PEER_HEADER_BYTES > buffer.length) {
        return {
            valid: false,
            offset: startOffset,
            error: 'BMP per-peer header is truncated'
        };
    }

    const peerType = buffer[offset];
    offset += 1;
    const peerFlags = buffer[offset];
    offset += 1;

    const rdBuffer = buffer.subarray(offset, offset + BgpConst.BGP_RD_LEN);
    offset += BgpConst.BGP_RD_LEN;
    const peerRd = rdBufferToString(rdBuffer);
    const peerRdRaw = `raw:${rdBuffer.toString('hex')}`;

    const peerAddress =
        peerType === BmpConst.BMP_PEER_TYPE.LOCAL_RIB ? '0.0.0.0' : parsePeerAddress(buffer, offset, peerFlags);
    offset += PEER_ADDRESS_BYTES;

    const peerAs = buffer.readUInt32BE(offset);
    offset += PEER_AS_BYTES;
    const peerRouterId = ipv4BufferToString(
        buffer.subarray(offset, offset + BgpConst.IP_HOST_BYTE_LEN),
        BgpConst.IP_HOST_LEN
    );
    offset += BgpConst.IP_HOST_BYTE_LEN;
    const peerTimestamp = buffer.readUInt32BE(offset);
    offset += TIMESTAMP_FIELD_BYTES;
    const peerTimestampMicroseconds = buffer.readUInt32BE(offset);
    offset += TIMESTAMP_FIELD_BYTES;
    const peerTimestampMs = toUnixTimestampMs(peerTimestamp, peerTimestampMicroseconds);

    return {
        valid: true,
        offset,
        peer: {
            peerType,
            peerFlags,
            peerRd,
            peerRdRaw,
            peerAddress,
            peerAs,
            peerRouterId,
            peerTimestamp,
            peerTimestampMicroseconds,
            peerTimestampMs
        }
    };
}

function isBmpTlvIndexed(rawType, options = {}) {
    return (
        options.indexed === true ||
        (options.commonIndexed === true &&
            (rawType & TLV_ENTERPRISE_FLAG) === 0 &&
            [
                BmpConst.BMP_TLV_TYPE.SEQUENCE_NUMBER,
                BmpConst.BMP_TLV_TYPE.EXTENDED_FLAGS,
                BmpConst.BMP_TLV_TYPE.TIMESTAMP
            ].includes(rawType))
    );
}

function parseBmpTlvs(buffer, offset = 0, options = {}) {
    const tlvs = [];
    const warnings = [];
    let position = offset;

    while (position < buffer.length) {
        const tlvStart = position;
        if (position + TLV_HEADER_BYTES > buffer.length) {
            warnings.push(`TLV header is truncated at offset ${tlvStart}`);
            break;
        }

        const rawType = buffer.readUInt16BE(position);
        const indexed = isBmpTlvIndexed(rawType, options);
        position += TLV_TYPE_BYTES;
        const enterprise = (rawType & TLV_ENTERPRISE_FLAG) !== 0;
        const type = rawType & TLV_TYPE_MASK;

        const length = buffer.readUInt16BE(position);
        position += TLV_LENGTH_BYTES;

        let rawIndex = null;
        let index = null;
        let group = false;
        if (indexed) {
            if (position + TLV_INDEX_BYTES > buffer.length) {
                warnings.push(`Indexed TLV index is truncated at offset ${tlvStart}`);
                break;
            }
            rawIndex = buffer.readUInt16BE(position);
            position += TLV_INDEX_BYTES;
            group = (rawIndex & TLV_GROUP_FLAG) !== 0;
            index = rawIndex & TLV_INDEX_MASK;
        }

        if (position + length > buffer.length) {
            warnings.push(`TLV type ${type} length ${length} exceeds remaining message bytes`);
            break;
        }

        let enterpriseNumber = null;
        let valueOffset = position;
        if (enterprise) {
            if (length < ENTERPRISE_NUMBER_BYTES) {
                warnings.push(`Enterprise TLV type ${type} is shorter than the enterprise number`);
            } else {
                enterpriseNumber = buffer.readUInt32BE(position);
                valueOffset += ENTERPRISE_NUMBER_BYTES;
            }
        }

        const rawValue = buffer.subarray(position, position + length);
        const value = buffer.subarray(valueOffset, position + length);
        position += length;

        tlvs.push({
            rawType,
            type,
            enterprise,
            enterpriseNumber,
            length,
            rawIndex,
            index,
            group,
            value,
            rawValue,
            valueHex: value.toString('hex'),
            rawValueHex: rawValue.toString('hex'),
            offset: tlvStart
        });
    }

    return { tlvs, warnings, offset: position };
}

function parseBmpPeerUpTlvs(buffer, offset = 0, options = {}) {
    const plain = parseBmpTlvs(buffer, offset);
    if (!options.allowCommonIndexed || plain.warnings.length === 0 || offset + INDEXED_TLV_HEADER_BYTES > buffer.length)
        return plain;
    // The captured v4 encoding starts with a 64-bit Sequence Number at global
    // index 0. Only common TLVs carry indexes; VRF and vendor TLVs do not.
    if (
        buffer.readUInt16BE(offset) !== BmpConst.BMP_TLV_TYPE.SEQUENCE_NUMBER ||
        buffer.readUInt16BE(offset + TLV_TYPE_BYTES) !== SEQUENCE_NUMBER_BYTES ||
        buffer.readUInt16BE(offset + TLV_HEADER_BYTES) !== GLOBAL_TLV_INDEX
    )
        return plain;
    const mixed = parseBmpTlvs(buffer, offset, { commonIndexed: true });
    if (mixed.warnings.length > 0 || mixed.offset !== buffer.length) return plain;
    for (const tlv of mixed.tlvs) {
        if (tlv.rawIndex === null) continue;
        if (tlv.rawIndex !== GLOBAL_TLV_INDEX) return plain;
        if (tlv.type === BmpConst.BMP_TLV_TYPE.SEQUENCE_NUMBER && tlv.value.length !== SEQUENCE_NUMBER_BYTES)
            return plain;
        if (tlv.type === BmpConst.BMP_TLV_TYPE.EXTENDED_FLAGS && tlv.value.length === 0) return plain;
        if (tlv.type === BmpConst.BMP_TLV_TYPE.TIMESTAMP && !TIMESTAMP_TLV_LENGTHS.includes(tlv.value.length))
            return plain;
    }
    return { ...mixed, commonIndexed: true, tlvs: mixed.tlvs.map(tlv => ({ ...tlv, commonIndexed: true })) };
}

function decodeSequenceNumberTlvValue(value) {
    if (value.length === SHORT_SEQUENCE_BYTES) return value.readUInt32BE(0);
    if (value.length !== SEQUENCE_NUMBER_BYTES) return null;
    const number = value.readBigUInt64BE(0);
    return number <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(number) : number.toString();
}

function decodeTimestampTlvValue(value) {
    if (!TIMESTAMP_TLV_LENGTHS.includes(value.length)) return null;
    const typeLength = value.length - TIMESTAMP_BYTES;
    return {
        ...(typeLength ? { timestampType: typeLength === 1 ? value[0] : value.readUInt16BE(0) } : {}),
        seconds: value.readUInt32BE(typeLength),
        microseconds: value.readUInt32BE(typeLength + TIMESTAMP_FIELD_BYTES)
    };
}

function toSerializableTlvs(tlvs) {
    if (!Array.isArray(tlvs)) {
        return [];
    }

    return tlvs.map(tlv => {
        const item = {
            type: tlv.type,
            rawType: tlv.rawType,
            length: tlv.length,
            enterprise: tlv.enterprise,
            enterpriseNumber: tlv.enterpriseNumber,
            valueHex: tlv.valueHex,
            rawValueHex: tlv.rawValueHex
        };

        if (tlv.index !== null && tlv.index !== undefined) {
            item.index = tlv.index;
            item.rawIndex = tlv.rawIndex;
            item.group = tlv.group;
        }

        if (tlv.name) {
            item.name = tlv.name;
        }
        if (tlv.valueText !== undefined) {
            item.value = tlv.valueText;
        }
        if (tlv.decoded !== undefined) {
            item.decoded = tlv.decoded;
        }

        return item;
    });
}

const EXTENDED_PEER_FLAGS_COMPAT_MASK =
    BmpConst.BMP_SESSION_FLAGS.IPV6 |
    BmpConst.BMP_SESSION_FLAGS.POST_POLICY |
    BmpConst.BMP_SESSION_FLAGS.AS_PATH |
    BmpConst.BMP_SESSION_FLAGS.ADJ_RIB_OUT |
    BmpConst.BMP_SESSION_FLAGS.FILTERED;
const EXTENDED_PEER_FLAGS_COMPAT_MAX_LENGTH = 4;

function decodeExtendedPeerFlagsValue(value) {
    if (!Buffer.isBuffer(value) || value.length === 0) {
        return null;
    }

    const flags = value[0];
    if (flags !== 0 || value.length === 1 || value.length > EXTENDED_PEER_FLAGS_COMPAT_MAX_LENGTH) {
        return flags;
    }

    const lastByte = value[value.length - 1];
    const rightAlignedFlags = lastByte & EXTENDED_PEER_FLAGS_COMPAT_MASK;
    const leadingBytesAreZero = value.subarray(0, value.length - 1).every(byte => byte === 0);
    if (leadingBytesAreZero && rightAlignedFlags !== 0 && rightAlignedFlags === lastByte) {
        return rightAlignedFlags;
    }

    return flags;
}

function getEffectivePeerFlags(peerFlags, tlvs = []) {
    const extendedFlagsTlv = tlvs.find(
        tlv => !tlv.enterprise && tlv.type === BmpConst.BMP_TLV_TYPE.EXTENDED_FLAGS && tlv.value.length > 0
    );
    if (!extendedFlagsTlv) {
        return peerFlags;
    }

    return decodeExtendedPeerFlagsValue(extendedFlagsTlv.value);
}

function parseStatsRecords(buffer, offset = 0, options = {}) {
    const statistics = [];
    const warnings = [];
    let position = offset;
    const locRib = options.locRib === true;

    if (!Buffer.isBuffer(buffer) || position + STATS_COUNT_BYTES > buffer.length) {
        return {
            statistics,
            warnings: ['Stats count is truncated'],
            offset: position
        };
    }

    const statsCount = buffer.readUInt32BE(position);
    position += STATS_COUNT_BYTES;

    for (let i = 0; i < statsCount; i++) {
        if (position + TLV_HEADER_BYTES > buffer.length) {
            warnings.push(`Statistic ${i} header is truncated`);
            break;
        }

        const statType = buffer.readUInt16BE(position);
        position += TLV_TYPE_BYTES;
        const statLength = buffer.readUInt16BE(position);
        position += TLV_LENGTH_BYTES;

        if (position + statLength > buffer.length) {
            warnings.push(`Statistic ${statType} length ${statLength} exceeds remaining bytes`);
            break;
        }

        const valueBuffer = buffer.subarray(position, position + statLength);
        let statValue;
        let afi = null;
        let safi = null;
        if (statLength === COUNTER32_BYTES) {
            statValue = buffer.readUInt32BE(position);
        } else if (statLength === COUNTER64_BYTES) {
            const bigValue = buffer.readBigUInt64BE(position);
            statValue = bigValue <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(bigValue) : bigValue.toString();
        } else if (PER_AFI_SAFI_STATS_TYPES.has(statType) && statLength === AFI_SAFI_BYTES + COUNTER64_BYTES) {
            afi = buffer.readUInt16BE(position);
            safi = buffer[position + AFI_BYTES];
            const bigValue = buffer.readBigUInt64BE(position + AFI_SAFI_BYTES);
            statValue = bigValue <= BigInt(Number.MAX_SAFE_INTEGER) ? Number(bigValue) : bigValue.toString();
        } else {
            statValue = 0;
        }
        position += statLength;

        statistics.push({
            type: statType,
            value: statValue,
            valueHex: valueBuffer.toString('hex'),
            afi,
            safi,
            typeName:
                (locRib && BmpConst.BMP_LOC_RIB_STATS_TYPE_NAME[statType]) ||
                BmpConst.BMP_STATS_TYPE_NAME[statType] ||
                `Unknown (${statType})`
        });
    }

    return { statistics, warnings, offset: position };
}

module.exports = {
    COMMON_HEADER,
    PEER_ADDRESS_BYTES,
    PEER_HEADER_BYTES,
    TLV_HEADER_BYTES,
    TLV_ENTERPRISE_FLAG,
    TLV_GROUP_FLAG,
    TLV_TYPE_MASK,
    TLV_INDEX_MASK,
    TLV_INDEX_BYTES,
    GLOBAL_TLV_INDEX,
    TIMESTAMP_TLV_LENGTHS,
    SEQUENCE_NUMBER_BYTES,
    SHORT_SEQUENCE_BYTES,
    TIMESTAMP_FIELD_BYTES,
    PEER_AS_BYTES,
    parsePeerAddress,
    getInitiationTlvName,
    getInitiationBgpInstanceName,
    toUnixTimestampMs,
    parseCommonHeader,
    parsePeerHeader,
    isBmpTlvIndexed,
    parseBmpTlvs,
    parseBmpPeerUpTlvs,
    decodeSequenceNumberTlvValue,
    decodeTimestampTlvValue,
    toSerializableTlvs,
    decodeExtendedPeerFlagsValue,
    getEffectivePeerFlags,
    parseStatsRecords
};
