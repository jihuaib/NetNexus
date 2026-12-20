const { OCTET_BITS, MPLS_ENTRY_BYTES, MPLS_LABEL_SHIFT, MPLS_EXP_MASK, MPLS_BOTTOM_OF_STACK } = require('../bgpWire');
const BgpConst = require('../../../const/bgpConst');
const { ipv4BufferToString, ipv6BufferToString } = require('../../ipUtils');

const OCTET_RADIX = 1 << OCTET_BITS;
const IPV4_MAPPED_PREFIX_BYTES = BgpConst.IPV6_HOST_BYTE_LEN - BgpConst.IP_HOST_BYTE_LEN;
const IPV4_MAPPED_ZERO_BYTES = IPV4_MAPPED_PREFIX_BYTES - 2;
const IPV4_MAPPED_MARKER = 0xff;
const FLOW_SPEC_EXTENDED_LENGTH = 0xf0;
const FLOW_SPEC_LENGTH_HIGH_MASK = 0x0f;
const MPLS_ENTRY_BITS = MPLS_ENTRY_BYTES * OCTET_BITS;

function parseQpDqpn(buffer, position, bitLength) {
    const byteLength = Math.ceil(bitLength / OCTET_BITS);
    let dqpn = 0;

    for (let i = 0; i < byteLength; i++) {
        dqpn = dqpn * OCTET_RADIX + buffer[position + i];
    }

    if (bitLength > 0 && bitLength % OCTET_BITS !== 0) {
        dqpn &= (1 << bitLength % OCTET_BITS) - 1;
    }

    return {
        dqpn,
        byteLength
    };
}

function readBigEndianValue(buffer, position, length) {
    let value = 0n;
    for (let i = 0; i < length && position + i < buffer.length; i++) {
        value = (value << BigInt(OCTET_BITS)) + BigInt(buffer[position + i]);
    }

    if (value <= BigInt(Number.MAX_SAFE_INTEGER)) {
        return Number(value);
    }
    return value.toString();
}

function getBit(buffer, bitIndex) {
    const byteIndex = Math.floor(bitIndex / OCTET_BITS);
    const bitOffset = OCTET_BITS - 1 - (bitIndex % OCTET_BITS);
    return (buffer[byteIndex] >> bitOffset) & 0x01;
}

function setBit(buffer, bitIndex, value) {
    if (!value) {
        return;
    }

    const byteIndex = Math.floor(bitIndex / OCTET_BITS);
    const bitOffset = OCTET_BITS - 1 - (bitIndex % OCTET_BITS);
    buffer[byteIndex] |= 1 << bitOffset;
}

function isIpv4MappedIpv6Address(buffer, position) {
    for (let index = 0; index < IPV4_MAPPED_ZERO_BYTES; index += 1) {
        if (buffer[position + index] !== 0) {
            return false;
        }
    }

    const marker = position + IPV4_MAPPED_ZERO_BYTES;
    return buffer[marker] === IPV4_MAPPED_MARKER && buffer[marker + 1] === IPV4_MAPPED_MARKER;
}

function formatIpv6OrMappedIpv4(buffer, position) {
    if (isIpv4MappedIpv6Address(buffer, position)) {
        return `::ffff:${ipv4BufferToString(buffer.subarray(position + IPV4_MAPPED_PREFIX_BYTES, position + BgpConst.IPV6_HOST_BYTE_LEN), BgpConst.IP_HOST_LEN)}`;
    }

    return ipv6BufferToString(
        buffer.subarray(position, position + BgpConst.IPV6_HOST_BYTE_LEN),
        BgpConst.IPV6_HOST_LEN
    );
}

function formatIpAddressList(buffer, position, byteLength) {
    if (byteLength === 0) {
        return '';
    }

    if (byteLength === BgpConst.IP_HOST_BYTE_LEN) {
        return ipv4BufferToString(
            buffer.subarray(position, position + BgpConst.IP_HOST_BYTE_LEN),
            BgpConst.IP_HOST_LEN
        );
    }

    if (byteLength === BgpConst.IPV6_HOST_BYTE_LEN) {
        return formatIpv6OrMappedIpv4(buffer, position);
    }

    if (byteLength === BgpConst.IPV6_HOST_BYTE_LEN * 2) {
        const globalNextHop = formatIpv6OrMappedIpv4(buffer, position);
        const linkLocalNextHop = formatIpv6OrMappedIpv4(buffer, position + BgpConst.IPV6_HOST_BYTE_LEN);
        return `${globalNextHop}, ${linkLocalNextHop}`;
    }

    return buffer.subarray(position, position + byteLength).toString('hex');
}

function parseFlowSpecLength(buffer, position) {
    const errors = [];
    if (position >= buffer.length) {
        return {
            nlriLength: 0,
            lengthBytes: 0,
            errors: ['FlowSpec NLRI length is missing']
        };
    }

    const firstByte = buffer[position];
    if (firstByte < FLOW_SPEC_EXTENDED_LENGTH) {
        return {
            nlriLength: firstByte,
            lengthBytes: 1,
            errors
        };
    }

    if (position + 1 >= buffer.length) {
        return {
            nlriLength: 0,
            lengthBytes: 1,
            errors: ['FlowSpec extended NLRI length is truncated']
        };
    }

    return {
        nlriLength: ((firstByte & FLOW_SPEC_LENGTH_HIGH_MASK) << OCTET_BITS) + buffer[position + 1],
        lengthBytes: 2,
        errors
    };
}

function isSimpleIpNlri(afi, safi) {
    return (
        (afi === BgpConst.BGP_AFI_TYPE.AFI_IPV4 || afi === BgpConst.BGP_AFI_TYPE.AFI_IPV6) &&
        (safi === BgpConst.BGP_SAFI_TYPE.SAFI_UNICAST || safi === BgpConst.BGP_SAFI_TYPE.SAFI_MULTICAST)
    );
}

function parseFallbackNlri(buffer, position) {
    const routeType = buffer[position];
    position += 1;
    const routeLength = position < buffer.length ? buffer[position] : 0;
    position += 1;
    const routeValue = buffer.subarray(position, position + routeLength);
    position += routeLength;

    return {
        position,
        route: {
            prefix: routeValue.toString('hex'),
            rd: null,
            length: routeLength,
            nlriLength: routeLength,
            routeType,
            rawNlri: routeValue.toString('hex')
        }
    };
}

function parseMplsLabelStack(buffer, position, nlriBitLength, nlriEnd) {
    const labels = [];
    let labelBits = 0;

    while (position + MPLS_ENTRY_BYTES <= nlriEnd && nlriBitLength - labelBits >= MPLS_ENTRY_BITS) {
        const entry = (buffer[position] << 16) | (buffer[position + 1] << 8) | buffer[position + 2];
        labels.push({
            label: entry >> MPLS_LABEL_SHIFT,
            exp: (entry >> 1) & MPLS_EXP_MASK,
            bottom: Boolean(entry & MPLS_BOTTOM_OF_STACK)
        });
        position += MPLS_ENTRY_BYTES;
        labelBits += MPLS_ENTRY_BITS;

        if (labels[labels.length - 1].bottom) {
            break;
        }
    }

    return {
        labels,
        labelBits,
        position
    };
}

module.exports = {
    OCTET_BITS,
    parseQpDqpn,
    readBigEndianValue,
    getBit,
    setBit,
    isIpv4MappedIpv6Address,
    formatIpv6OrMappedIpv4,
    formatIpAddressList,
    parseFlowSpecLength,
    isSimpleIpNlri,
    parseFallbackNlri,
    parseMplsLabelStack
};
