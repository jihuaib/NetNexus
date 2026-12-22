const { ETH_TYPE, ETH_MAX_LEN, ETH_MIN_LEN } = require('../../pktParser/ethernetPacketParser');
const { decodeFrame } = require('./codec');
const { loadPcap } = require('./pcap');

const SNAPLEN = ETH_MAX_LEN + 8 + 4; // Two tags and an optional FCS.
const DESTINATION = Buffer.from('0180c200000e', 'hex');

// Use fixed offsets because libpcap's "vlan" keyword changes the offsets of later branches.
function vlanTag(offset) {
    return '(ether[' + offset + ':2] = 0x8100 or ether[' + offset + ':2] = 0x88a8 or ether[' + offset + ':2] = 0x9100)';
}

const FILTER = `ether[12:2] = 0x88cc or (${vlanTag(12)} and
    (ether[16:2] = 0x88cc or (${vlanTag(16)} and ether[20:2] = 0x88cc)))`;

function openDevice(pcap, device, mac) {
    const error = Buffer.alloc(256);
    const reason = () => error.toString('utf8').split('\0')[0];
    // Multicast LLDP may be dropped by adapters that have not joined the nearest-bridge group.
    const handle = pcap.open(device, SNAPLEN, 1, 100, error);
    if (!handle) throw new Error('无法打开网卡，请检查网卡状态和抓包权限。' + reason());
    try {
        if (pcap.datalink(handle) !== 1) throw new Error('LLDP 仅支持以太网链路，请选择其他网卡');
        const program = Buffer.alloc(16); // struct bpf_program: unsigned int and a pointer.
        if (pcap.compile(handle, program, FILTER, 1, 0xffffffff) !== 0) {
            throw new Error('编译 LLDP 过滤器失败。' + pcap.error(handle));
        }
        try {
            if (pcap.setFilter(handle, program) !== 0) throw new Error('设置 LLDP 过滤器失败。' + pcap.error(handle));
        } finally {
            pcap.freeCode(program);
        }
        if (pcap.setNonblock(handle, 1, error) !== 0) throw new Error('无法启用非阻塞读取。' + reason());
    } catch (failure) {
        pcap.close(handle);
        throw failure;
    }

    let closed = false;
    return {
        mac,
        read() {
            return closed ? null : pcap.read(handle, SNAPLEN);
        },
        send(frame) {
            if (closed) throw new Error('LLDP 网卡已关闭');
            if (
                !Buffer.isBuffer(frame) ||
                frame.length < ETH_MIN_LEN ||
                frame.length > ETH_MAX_LEN ||
                !frame.subarray(0, 6).equals(DESTINATION) ||
                frame.readUInt16BE(12) !== ETH_TYPE.LLDP ||
                decodeFrame(frame)?.sourceMac !== mac
            ) {
                throw new Error('无法发送无效的 LLDP 报文');
            }
            if (pcap.send(handle, frame, frame.length) !== 0)
                throw new Error('发送 LLDP 报文失败。' + pcap.error(handle));
        },
        close() {
            if (closed) return;
            closed = true;
            pcap.close(handle);
        }
    };
}

function createTransport(load = loadPcap) {
    let pcap;
    function inventory() {
        if (!pcap) pcap = load();
        return pcap.interfaces();
    }

    return {
        listInterfaces() {
            return inventory().map(({ id, name, mac, addresses }) => ({ id, name, mac, addresses }));
        },
        openTransport(interfaceId) {
            // Never pass a caller-supplied name to libpcap. Check both the device and MAC again on start.
            const selected = inventory().find(item => item.id === interfaceId);
            if (!selected) throw new Error('网卡不存在或已变更，请刷新后重新选择');
            const transport = openDevice(pcap, selected.device, selected.mac);
            transport.isLinkUp = () => pcap.isLinkUp(selected);
            return transport;
        }
    };
}

module.exports = { ...createTransport(), createTransport };
