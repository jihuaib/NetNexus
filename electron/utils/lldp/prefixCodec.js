const ipaddr = require('ipaddr.js');

const OUI = 0x48b02d;
const START = 0x80;
const MORE = 0x40;
const WITHDRAW = 0x80;

function isPrefixTlv(value) {
    return value.length >= 4 && value.readUIntBE(0, 3) === OUI && value[3] <= 2;
}

function network(bytes, length) {
    const address = Buffer.from(bytes);
    const whole = Math.floor(length / 8);
    if (length % 8) address[whole] &= 0xff << (8 - (length % 8));
    address.fill(0, Math.ceil(length / 8));
    const prefix = ipaddr.fromByteArray(Array.from(address)).toString() + '/' + length;
    return { address, prefix };
}

// No PDU type and no prefixes means ordinary LLDP, not an empty update.
function decodePrefixUpdate(tlvs, report) {
    let flags;
    const entries = new Map();
    const prefixes = [];
    for (const value of tlvs) {
        const subtype = value[3];
        if (subtype === 0) {
            if (value.length !== 5 || (value[4] & 0x0f) > 1) {
                report('error', '已忽略长度或类型无效的 PDU 类型 TLV');
                continue;
            }
            if (flags !== undefined) {
                return { error: 'LLDPDU 含多个 PDU 类型 TLV，已丢弃整帧' };
            }
            flags = value[4];
            continue;
        }
        const size = subtype === 1 ? 4 : 16;
        if (value.length !== size + 7 || value[4] > size * 8) {
            // Even one skipped prefix could turn a malformed update into a flush.
            return { error: 'LLDP 前缀 TLV 长度或掩码长度无效，已丢弃整帧' };
        }
        const bytes = value.subarray(7);
        const { prefix, address } = network(bytes, value[4]);
        if (!bytes.equals(address)) report('warn', '前缀主机位非零，已修正为 ' + prefix);
        const withdraw = Boolean(value[6] & WITHDRAW);
        if (entries.has(prefix) && entries.get(prefix) !== withdraw) {
            return { error: 'LLDPDU 含冲突的 W 标志，已丢弃整帧：' + prefix };
        }
        entries.set(prefix, withdraw);
        // Preserve TLV order and duplicates for inspection. Reassembly forms the union.
        prefixes.push({ prefix, withdraw });
    }
    if (flags === undefined) {
        if (!entries.size) return undefined;
        return { error: 'LLDPDU 含前缀但缺少有效 PDU 类型 TLV，已丢弃整帧' };
    }
    return {
        periodic: (flags & 0x0f) === 1,
        start: Boolean(flags & START),
        more: Boolean(flags & MORE),
        prefixes
    };
}

module.exports = { isPrefixTlv, decodePrefixUpdate };
