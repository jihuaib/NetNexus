// Sizes in octets. Both IPv4 IHL and TCP Data Offset count 32-bit words.
const U16_BYTES = Uint16Array.BYTES_PER_ELEMENT;
const U32_BYTES = Uint32Array.BYTES_PER_ELEMENT;
const NIBBLE_BITS = 4;
const LOW_NIBBLE = 0x0f;
const IPV4_BYTES = 4;
const IPV6_BYTES = 16;
const ETH_MAC_LEN = 6;
const TLV_HEADER_BYTES = U16_BYTES + U16_BYTES;

module.exports = {
    U16_BYTES,
    U32_BYTES,
    NIBBLE_BITS,
    LOW_NIBBLE,
    IPV4_BYTES,
    IPV6_BYTES,
    ETH_MAC_LEN,
    TLV_HEADER_BYTES
};
