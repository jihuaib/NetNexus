const ipaddr = require('ipaddr.js');
function unsigned(value, width = 4) {
    const buffer = Buffer.alloc(width);
    buffer.writeUIntBE(value, 0, width);
    return buffer;
}

function tlv(type, value) {
    const header = Buffer.alloc(4);
    header.writeUInt16BE(type);
    header.writeUInt16BE(value.length, 2);
    return Buffer.concat([header, value]);
}

const ipBytes = value => Buffer.from(ipaddr.parse(value).toByteArray());

module.exports = { unsigned, tlv, ipBytes };
