const { isIP } = require('net');
const ipaddr = require('ipaddr.js');
const { ETH_TYPE, ETH_MIN_LEN, ETH_MAX_LEN, ETH_HEADER_LEN } = require('../../pktParser/ethernetPacketParser');
const { isPrefixTlv, decodePrefixUpdate } = require('./prefixCodec');
const { isEnabled, logEvent } = require('./logging');

const NEAREST_BRIDGE = Buffer.from('0180c200000e', 'hex');
const AGENTS = new Map([
    [0x0e, 'nearest-bridge'],
    [0x03, 'nearest-non-tpmr-bridge'],
    [0x00, 'nearest-customer-bridge']
]);
const CHASSIS_TYPES = ['', '机箱组件', '接口别名', '端口组件', 'MAC 地址', '网络地址', '接口名称', '本地分配'];
const PORT_TYPES = ['', '接口别名', '端口组件', 'MAC 地址', '网络地址', '接口名称', '代理电路 ID', '本地分配'];
const VLAN_TYPES = new Set([ETH_TYPE.VLAN, 0x88a8, 0x9100]);
const TEXT_FIELDS = { 4: 'portDescription', 5: 'systemName', 6: 'systemDescription' };
const DEVICE_BITS = { bridge: 2, wlan: 3, router: 4, phone: 5, station: 7 };
const CAPABILITIES = [
    'Other',
    'Repeater',
    'Bridge',
    'WLAN AP',
    'Router',
    'Telephone',
    'DOCSIS',
    'Station',
    'C-VLAN',
    'S-VLAN',
    'Two-port MAC Relay'
];

function macBytes(value, label) {
    if (typeof value !== 'string' || !/^[\da-f]{2}([:-])[\da-f]{2}(?:\1[\da-f]{2}){4}$/i.test(value)) {
        throw new Error(`${label} 的 MAC 地址格式无效`);
    }
    const bytes = Buffer.from(value.replace(/[:-]/g, ''), 'hex');
    if (bytes[0] & 1 || bytes.every(byte => !byte)) throw new Error(`${label} 必须是非零单播 MAC 地址`);
    return bytes;
}

function formatMac(bytes) {
    return bytes.toString('hex').match(/../g).join(':');
}

function textBytes(value, label) {
    if (typeof value !== 'string' || value.includes('\0') || Buffer.byteLength(value) > 255) {
        throw new Error(`${label} 应为不超过 255 字节的 UTF-8 文本，且不能包含空字符`);
    }
    return Buffer.from(value);
}

function uint16(value) {
    const bytes = Buffer.alloc(2);
    bytes.writeUInt16BE(value);
    return bytes;
}

function encodeFrame(config, ttl = config.ttl) {
    const source = macBytes(config.sourceMac, '源地址');
    const chassis = macBytes(config.chassisId, '机箱 ID');
    const port = textBytes(config.portId, '端口 ID');
    if (!config.portId.trim()) throw new Error('端口 ID 不能为空');
    if (!Number.isInteger(ttl) || ttl < 0 || ttl > 65535) throw new Error('TTL 必须是 0–65535 的整数');

    const parts = [NEAREST_BRIDGE, source, uint16(ETH_TYPE.LLDP)];
    const add = (type, value) => parts.push(uint16((type << 9) | value.length), value);
    add(1, Buffer.from([4, ...chassis])); // MAC address
    add(2, Buffer.from([5, ...port])); // Interface name
    add(3, uint16(ttl));

    // A shutdown LLDPDU contains only the mandatory TLVs.
    if (ttl > 0) {
        if (config.portDescription) add(4, textBytes(config.portDescription, '端口描述'));
        if (config.systemName) add(5, textBytes(config.systemName, '系统名称'));
        if (config.systemDescription) add(6, textBytes(config.systemDescription, '系统描述'));
        const bit = DEVICE_BITS[config.deviceType ?? 'station'];
        if (!Number.isInteger(bit)) throw new Error('设备类型无效');
        const capabilities = uint16(1 << bit);
        add(7, Buffer.concat([capabilities, capabilities]));
        const address = config.managementAddress;
        if (address) {
            const family = isIP(address);
            if (!family || address.includes('%')) throw new Error('管理地址应为 IPv4 或 IPv6 地址');
            const bytes = ipaddr.parse(address).toByteArray();
            // The address length includes its family. Interface unknown, index zero, no OID.
            add(8, Buffer.from([bytes.length + 1, family === 4 ? 1 : 2, ...bytes, 1, 0, 0, 0, 0, 0]));
        }
    }
    parts.push(uint16(0));
    const frame = Buffer.concat(parts);
    return frame.length < ETH_MIN_LEN ? Buffer.concat([frame], ETH_MIN_LEN) : frame;
}

function decodeAddress(bytes) {
    if ((bytes[0] === 1 && bytes.length === 5) || (bytes[0] === 2 && bytes.length === 17)) {
        return ipaddr.fromByteArray(Array.from(bytes.subarray(1))).toString();
    }
    return '';
}

function decodeId(value, macSubtype) {
    const subtype = value[0];
    if (value.length < 2 || value.length > 256 || subtype < 1 || subtype > 7) return null;
    const bytes = value.subarray(1);
    if (subtype === macSubtype) return bytes.length === 6 ? formatMac(bytes) : null;
    if (subtype === macSubtype + 1) {
        if (bytes.length < 2) return null;
        if (bytes[0] === 1 || bytes[0] === 2) return decodeAddress(bytes);
        return bytes.toString('hex');
    }
    // A vendor-specific ID can be binary. Preserve its bytes instead of displaying replacement characters.
    const text = bytes.toString('utf8');
    return text.includes('\ufffd') || text.includes('\0') ? bytes.toString('hex') : text;
}

function decodeManagement(value) {
    const length = value[0];
    const oidOffset = length + 6;
    if (oidOffset >= value.length || value[oidOffset] > 128 || oidOffset + 1 + value[oidOffset] !== value.length) {
        return '';
    }
    return decodeAddress(value.subarray(1, length + 1));
}

function lldpOffset(buffer) {
    if (!Buffer.isBuffer(buffer) || buffer.length < ETH_HEADER_LEN) return null;
    // LLDP agents can use the nearest bridge, nearest non-TPMR bridge or nearest customer bridge group.
    if (!buffer.subarray(0, 5).equals(NEAREST_BRIDGE.subarray(0, 5)) || !AGENTS.has(buffer[5])) {
        return null;
    }
    const source = buffer.subarray(6, 12);
    if (source[0] & 1 || source.every(byte => !byte)) return null;
    let offset = ETH_HEADER_LEN;
    let etherType = buffer.readUInt16BE(offset - 2);
    while (VLAN_TYPES.has(etherType)) {
        if (offset >= ETH_HEADER_LEN + 8 || offset + 4 > buffer.length) return null;
        etherType = buffer.readUInt16BE(offset + 2);
        offset += 4;
    }
    if (etherType !== ETH_TYPE.LLDP) return null;

    return offset;
}

function decodeFrame(buffer, logger, onInvalid) {
    let offset = lldpOffset(buffer);
    if (offset === null) {
        logEvent(logger, 'debug', '忽略不符合 LLDP 接收条件的以太网帧', null, { length: buffer?.length });
        return null;
    }
    const neighbor = {
        sourceMac: formatMac(buffer.subarray(6, 12)),
        systemName: '',
        systemDescription: '',
        portDescription: '',
        managementAddress: '',
        capabilities: []
    };
    const prefixTlvs = [];
    function discard(message) {
        logEvent(logger, 'error', message, neighbor, { length: buffer.length });
        onInvalid?.(neighbor, prefixTlvs.length ? message : undefined);
        return null;
    }
    const limit = offset + ETH_MAX_LEN - ETH_HEADER_LEN;
    const oversized = 'LLDPDU 长度超过 1500 字节，已丢弃整帧';
    if (buffer.length > limit + 4) return discard(oversized);
    const end = Math.min(buffer.length, limit);
    let position = 0;
    while (offset + 2 <= end) {
        const header = buffer.readUInt16BE(offset);
        const type = header >>> 9;
        const length = header & 0x1ff;
        offset += 2;
        const value = buffer.subarray(offset, Math.min(offset + length, end));
        if (type === 127 && isPrefixTlv(value)) prefixTlvs.push(value);
        if (value.length !== length)
            return discard(offset + length > limit ? oversized : 'LLDP TLV 长度超过剩余报文长度');
        offset += length;
        position++;
        // Chassis ID, port ID and TTL must appear exactly once, in that order.
        if (position <= 3 && type !== position) return discard('必选 TLV 缺失或顺序错误');
        if (position > 3 && type >= 1 && type <= 3) return discard('必选 TLV 重复');
        switch (type) {
            case 0: {
                if (length !== 0) return discard('结束 TLV 长度无效');
                // A maximum-size payload may have a four-byte FCS after the End TLV.
                if (buffer.length > limit && buffer.length !== offset + 4) return discard(oversized);
                if (!prefixTlvs.length) return neighbor;
                const update = decodePrefixUpdate(prefixTlvs, (level, message) => {
                    logEvent(logger, level, message, neighbor, { length: buffer.length });
                    neighbor.prefixNotice ||= message;
                });
                if (update?.error) return discard(update.error);
                if (update) neighbor.update = update;
                return neighbor;
            }
            case 1:
                neighbor.chassisId = decodeId(value, 4);
                if (!neighbor.chassisId) return discard('机箱 ID TLV 无效');
                neighbor.chassisSubtype = value[0];
                neighbor.id = value.toString('hex');
                break;
            case 2:
                neighbor.portId = decodeId(value, 3);
                if (!neighbor.portId) return discard('端口 ID TLV 无效');
                neighbor.portSubtype = value[0];
                neighbor.id += ':' + value.toString('hex');
                break;
            case 3:
                if (length !== 2) return discard('TTL TLV 长度无效');
                neighbor.ttl = value.readUInt16BE(0);
                break;
            case 4:
            case 5:
            case 6:
                if (length <= 255) neighbor[TEXT_FIELDS[type]] = value.toString('utf8');
                break;
            case 7:
                if (length === 4) {
                    const enabled = value.readUInt16BE(2);
                    neighbor.capabilities = CAPABILITIES.filter((_, bit) => enabled & (1 << bit));
                }
                break;
            case 8:
                if (!neighbor.managementAddress) neighbor.managementAddress = decodeManagement(value);
                break;
        }
    }
    return discard(buffer.length > limit ? oversized : '缺少完整的结束 TLV');
}

// Reuse the received LLDPDU. Only decode our own standard advertisements when tracing is enabled.
function logFrame(logger, interfaceId, frame, receivedPeer) {
    if (!isEnabled(logger, 'debug')) return;
    const peer = receivedPeer || decodeFrame(frame);
    if (!peer) return;
    const { update, id: _id, ...fields } = peer;
    const vlanIds = [];
    for (let offset = ETH_HEADER_LEN; VLAN_TYPES.has(frame.readUInt16BE(offset - 2)); offset += 4) {
        vlanIds.push(frame.readUInt16BE(offset) & 0x0fff);
    }
    logEvent(logger, 'debug', receivedPeer ? '接收报文' : '发送报文', peer, {
        direction: receivedPeer ? 'RX' : 'TX',
        interfaceId,
        length: frame.length,
        destinationMac: formatMac(frame.subarray(0, 6)),
        agent: AGENTS.get(frame[5]),
        vlanIds,
        chassisType: CHASSIS_TYPES[peer.chassisSubtype],
        portType: PORT_TYPES[peer.portSubtype],
        ...fields,
        nvidia: update && {
            type: update.periodic ? '周期更新' : '即时更新',
            S: Number(update.start),
            M: Number(update.more),
            prefixCount: update.prefixes.length,
            prefixes: update.prefixes.map(({ prefix, withdraw }) => ({ prefix, W: Number(withdraw) }))
        }
    });
}

module.exports = { encodeFrame, decodeFrame, logFrame };
