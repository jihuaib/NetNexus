const os = require('os');
const path = require('path');

function loadLibrary(koffi) {
    if (process.platform === 'win32') {
        const system = Buffer.alloc(2 * 32768);
        const getSystemDirectory = koffi
            .load('kernel32.dll')
            .func('uint32 __stdcall GetSystemDirectoryW(void *, uint32)');
        const length = getSystemDirectory(system, system.length / 2);
        if (!length || length >= system.length / 2) throw new Error('无法定位 Windows 系统目录');
        const dir = system.toString('utf16le', 0, 2 * length);
        try {
            // Load the matching Packet.dll first so wpcap cannot bind to a legacy WinPcap installation.
            const packet = koffi.load(path.join(dir, 'Npcap', 'Packet.dll'));
            const lib = koffi.load(path.join(dir, 'Npcap', 'wpcap.dll'));
            const ipHelper = koffi.load(path.join(dir, 'iphlpapi.dll'));
            return { lib, packet, ipHelper };
        } catch {
            throw new Error('无法加载 Npcap。请安装或修复 Npcap，确认驱动已启动后重试。');
        }
    }
    if (!['darwin', 'linux'].includes(process.platform)) throw new Error('当前系统不支持 LLDP');
    const names =
        process.platform === 'darwin' ? ['/usr/lib/libpcap.A.dylib'] : ['libpcap.so.0.8', 'libpcap.so.1', 'libpcap.so'];
    for (const name of names) {
        try {
            return { lib: koffi.load(name) };
        } catch {
            // Distributions use different sonames.
        }
    }
    throw new Error('无法加载 libpcap。请检查系统是否已安装 libpcap 运行库。');
}

function windowsInterfaces(koffi, ipHelper) {
    const getAdapters = ipHelper.func(
        'uint32 __stdcall GetAdaptersAddresses(uint32, uint32, void *, void *, _Inout_ uint32 *)'
    );
    // Prefix of IP_ADAPTER_ADDRESSES. FriendlyName is UTF-16, AdapterName is the GUID used by Npcap.
    const adapter = koffi.struct({
        alignment: 'uint64',
        next: 'void *',
        id: 'str',
        addresses: koffi.array('void *', 4),
        suffix: 'void *',
        description: 'void *',
        name: 'str16',
        mac: koffi.array('uint8', 8),
        macLength: 'uint32',
        flags: 'uint32',
        mtu: 'uint32',
        type: 'uint32',
        status: 'uint32'
    });
    return () => {
        const interfaces = new Map();
        const size = [16384];
        for (let attempt = 0; attempt < 3 && size[0] <= 16 * 1024 * 1024; attempt++) {
            const data = Buffer.alloc(size[0]);
            // GAA_FLAG_INCLUDE_ALL_INTERFACES includes links without an IP configuration.
            const result = getAdapters(0, 0x100, null, data, size);
            if (result === 111) continue; // ERROR_BUFFER_OVERFLOW
            if (result === 232) return interfaces; // ERROR_NO_DATA
            if (result !== 0) throw new Error('读取 Windows 网卡失败，错误码 ' + result);
            // Decode relative to the owning buffer so it stays alive while traversing the linked list.
            const base = koffi.address(data);
            let offset = 0;
            while (offset >= 0 && offset + koffi.sizeof(adapter) <= data.length) {
                const row = koffi.decode(data, offset, adapter);
                if (row.type === 6 && row.status === 1 && row.macLength === 6 && row.name && row.id) {
                    const device = '\\Device\\NPF_' + row.id;
                    interfaces.set(device.toUpperCase(), { name: row.name, mac: row.mac.slice(0, 6) });
                }
                if (!row.next) break;
                offset = Number(koffi.address(row.next) - base);
            }
            return interfaces;
        }
        throw new Error('网卡列表发生变化，请刷新后重试');
    };
}

function interfaceInventory(koffi, lib, windows) {
    const find = lib.func('int pcap_findalldevs(_Out_ void **, void *)');
    const free = lib.func('void pcap_freealldevs(void *)');
    const device = koffi.struct({
        next: 'void *',
        name: 'str',
        description: 'void *',
        addresses: 'void *',
        flags: 'uint32'
    });
    const address = koffi.struct({ next: 'void *', addr: 'void *' });

    function linkMac(pointer) {
        while (pointer) {
            const { next, addr } = koffi.decode(pointer, address);
            pointer = next;
            if (!addr) continue;
            if (process.platform === 'linux') {
                // Linux sockaddr_ll (AF_PACKET), sll_halen and sll_addr.
                if (koffi.decode(addr, 'uint16') === 17 && koffi.decode(addr, 11, 'uint8') === 6) {
                    return koffi.decode(addr, 12, 'uint8', 6);
                }
            } else if (koffi.decode(addr, 1, 'uint8') === 18 && koffi.decode(addr, 6, 'uint8') === 6) {
                // BSD sockaddr_dl (AF_LINK), the interface name precedes the MAC.
                const offset = 8 + koffi.decode(addr, 5, 'uint8');
                if (offset + 6 <= koffi.decode(addr, 'uint8')) return koffi.decode(addr, offset, 'uint8', 6);
            }
        }
    }

    return () => {
        const adapters = windows?.();
        const addresses = os.networkInterfaces();
        const error = Buffer.alloc(256);
        const head = [null];
        if (find(head, error) !== 0) {
            throw new Error('无法枚举网卡，请检查抓包权限。' + error.toString('utf8').split('\0')[0]);
        }
        const interfaces = [];
        try {
            let pointer = head[0];
            while (pointer) {
                const row = koffi.decode(pointer, device);
                pointer = row.next;
                if (!row.name || row.flags & 1) continue; // PCAP_IF_LOOPBACK
                const mapped = adapters
                    ? adapters.get(row.name.toUpperCase())
                    : { name: row.name, mac: linkMac(row.addresses) };
                if (!mapped?.mac || mapped.mac[0] & 1 || !mapped.mac.some(Boolean)) continue;
                const { name } = mapped;
                const mac = Buffer.from(mapped.mac).toString('hex').match(/../g).join(':');
                const ips = Array.isArray(addresses[name]) ? addresses[name].map(item => item.address) : [];
                // On Windows the IP Helper inventory already excludes inactive links.
                // Other platforms expose PCAP_IF_UP and the connection-status bits.
                const linkUp = Boolean(adapters) || (Boolean(row.flags & 2) && (row.flags & 0x30) !== 0x20);
                interfaces.push({ device: row.name, id: row.name + '/' + mac, name, mac, addresses: ips, linkUp });
            }
        } finally {
            if (head[0]) free(head[0]);
        }
        return interfaces;
    };
}

function decodePacketHeader({ timestamp, caplen, len }, maxLength) {
    const receivedAt = Number(timestamp.seconds) * 1000 + Math.floor(Number(timestamp.micros) / 1000);
    const oversized = len > maxLength;
    if (oversized || caplen !== len || caplen < 14) {
        // A missing middle fragment invalidates the whole update. Only an empty queue returns null.
        const error = new Error(oversized ? 'LLDPDU 长度超过 1500 字节，已丢弃整帧' : 'LLDP 抓包不完整，已丢弃整帧');
        error.code = oversized ? 'LLDP_OVERSIZE' : 'LLDP_TRUNCATED';
        error.receivedAt = receivedAt;
        throw error;
    }
    return { caplen, receivedAt };
}

function loadPcap() {
    const koffi = require('koffi');
    const libraries = loadLibrary(koffi);
    const { lib, ipHelper } = libraries;
    const windows = ipHelper && windowsInterfaces(koffi, ipHelper);
    const interfaces = interfaceInventory(koffi, lib, windows);
    const next = lib.func('int pcap_next_ex(void *, _Out_ void **, _Out_ void **)');
    // Darwin uses a 32-bit suseconds_t with padding at the end of its 64-bit timeval.
    const timeval = koffi.struct({ seconds: 'long', micros: process.platform === 'darwin' ? 'int32' : 'long' });
    const headerType = koffi.struct({ timestamp: timeval, caplen: 'uint32', len: 'uint32' });
    return {
        interfaces,
        isLinkUp({ device, mac, id }) {
            if (!windows) return interfaces().some(row => row.id === id && row.linkUp);
            // Avoid asking Npcap to enumerate every device on each link check.
            const current = windows().get(device.toUpperCase());
            return Boolean(current && Buffer.from(current.mac).toString('hex') === mac.replace(/:/g, ''));
        },
        open: lib.func('void *pcap_open_live(str, int, int, int, void *)'),
        datalink: lib.func('int pcap_datalink(void *)'),
        compile: lib.func('int pcap_compile(void *, void *, str, int, uint32)'),
        setFilter: lib.func('int pcap_setfilter(void *, void *)'),
        freeCode: lib.func('void pcap_freecode(void *)'),
        setNonblock: lib.func('int pcap_setnonblock(void *, int, void *)'),
        send: lib.func('int pcap_sendpacket(void *, void *, int)'),
        error: lib.func('str pcap_geterr(void *)'),
        close: lib.func('void pcap_close(void *)'),
        read(handle, maxLength) {
            const header = [null];
            const data = [null];
            const result = next(handle, header, data);
            if (result === 0) return null;
            if (result !== 1) throw new Error('读取 LLDP 报文失败，请检查网卡连接。' + this.error(handle));
            const { caplen, receivedAt } = decodePacketHeader(koffi.decode(header[0], headerType), maxLength);
            // libpcap only guarantees the packet storage until the next read.
            return {
                frame: Buffer.from(koffi.decode(data[0], 'uint8', caplen)),
                receivedAt
            };
        }
    };
}

module.exports = { loadPcap, decodePacketHeader };
