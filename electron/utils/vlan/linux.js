const { existsSync } = require('fs');

const IP_PATHS = ['/usr/sbin/ip', '/sbin/ip', '/usr/bin/ip', '/bin/ip'];
const PKEXEC = '/usr/bin/pkexec';

// "ip link delete ... type vlan" can also delete a different kind of device if a name
// is reused while polkit is open. Check the kernel index again after authorization.
const removeScript = `if ! read -r index < "/sys/class/net/$2/ifindex" || [ "$index" != "$3" ]; then
    echo "子接口已变化，请刷新后重试" >&2
    exit 1
fi
exec "$1" link delete dev "$2" type vlan`;

function validName(name) {
    return typeof name === 'string' && /^[a-zA-Z0-9_][a-zA-Z0-9_.-]{0,14}$/.test(name);
}

function validTag(tag) {
    return Number.isInteger(tag) && tag >= 1 && tag <= 4094;
}

function isParent(link) {
    return link.link_type === 'ether' && link.linkinfo?.info_kind !== 'vlan' && validName(link.ifname);
}

function inventory(links) {
    const parents = links.filter(isParent).map(link => link.ifname);
    const interfaces = [];
    for (const link of links) {
        const { ifname: name, link: parent, linkinfo } = link;
        if (linkinfo?.info_kind !== 'vlan' || !validName(name) || !parents.includes(parent)) continue;
        const { protocol, id: vlanId } = linkinfo.info_data || {};
        if (String(protocol).toLowerCase() !== '802.1q' || !validTag(vlanId)) continue;

        const addresses = (link.addr_info || [])
            .filter(
                addr =>
                    addr.family === 'inet' ||
                    (addr.family === 'inet6' && addr.scope !== 'link' && !/^fe[89ab][\da-f]:/i.test(addr.local))
            )
            .map(addr => `${addr.local}/${addr.prefixlen}`);
        const isUp =
            link.operstate === 'UP' ||
            ((!link.operstate || link.operstate === 'UNKNOWN') && !!link.flags?.includes('UP'));
        interfaces.push({ name, parent, vlanId, isUp, addresses });
    }
    return { parents, interfaces };
}

function chooseName(links, parent, vlanId) {
    const used = new Set(links.flatMap(link => [link.ifname, ...(link.altnames || [])]));
    const preferred = `${parent}.${vlanId}`;
    if (validName(preferred) && !used.has(preferred)) return preferred;
    let index = 0;
    while (used.has(`nn${index}.${vlanId}`)) index++;
    return `nn${index}.${vlanId}`;
}

function createLinuxBackend(run, { exists = existsSync, isRoot = process.geteuid?.() === 0 } = {}) {
    function ipPath() {
        const ip = IP_PATHS.find(exists);
        if (!ip) throw new Error('找不到 ip 命令，请安装 iproute2。');
        return ip;
    }

    async function readLinks() {
        const ip = ipPath();
        try {
            const links = JSON.parse(await run(ip, ['-json', '-details', 'address', 'show']));
            if (Array.isArray(links)) return links;
        } catch (error) {
            throw new Error(`无法读取 Linux 接口列表，请检查 iproute2 是否支持 JSON 输出。${error.message}`);
        }
        throw new Error('iproute2 返回的接口列表格式错误。');
    }

    async function list() {
        return inventory(await readLinks());
    }

    async function change(file, args, input) {
        if (isRoot) return run(file, args, input);
        if (!exists(PKEXEC)) throw new Error('创建或删除 VLAN 子接口需要管理员授权，请安装 polkit 的 pkexec。');
        try {
            return await run(PKEXEC, ['--disable-internal-agent', file, ...args], input);
        } catch (error) {
            if (error.code === 126) throw new Error('已取消管理员授权。');
            if (error.code === 127) throw new Error('未获得管理员权限，请检查 polkit 和桌面认证代理。');
            throw error;
        }
    }

    async function remove({ name, parent, vlanId }) {
        const links = await readLinks();
        const { interfaces } = inventory(links);
        const index = links.find(link => link.ifname === name)?.ifindex;
        if (
            !Number.isInteger(index) ||
            index < 1 ||
            !interfaces.some(item => item.name === name && item.parent === parent && item.vlanId === vlanId)
        ) {
            throw new Error('VLAN 子接口已变更，请刷新后重试。');
        }
        await change('/bin/sh', ['-c', removeScript, 'vlan', ipPath(), name, String(index)]);
    }

    async function create({ parent, vlanId, ipv4, ipv6 }) {
        // ip -batch 从标准输入逐行读取命令。只允许单个字段，禁止换行、注释及续行符。
        const addresses = [ipv4, ipv6].filter(Boolean);
        if (
            !validName(parent) ||
            !validTag(vlanId) ||
            addresses.some(cidr => typeof cidr !== 'string' || !/^[0-9a-fA-F:.]+\/\d{1,3}$/.test(cidr))
        ) {
            throw new Error('Linux VLAN 子接口参数无效。');
        }
        const links = await readLinks();
        if (!links.some(link => link.ifname === parent && isParent(link))) {
            throw new Error('父接口已变更，请刷新后重试。');
        }
        const name = chooseName(links, parent, vlanId);
        const commands = [
            `link add link ${parent} name ${name} type vlan protocol 802.1Q id ${vlanId}`,
            ...addresses.map(cidr => `address add ${cidr} dev ${name}`),
            `link set dev ${name} up`
        ];
        try {
            await change(ipPath(), ['-batch', '-'], commands.join('\n') + '\n');
        } catch (error) {
            // 只有后续命令失败时才能确定首行已经创建成功，禁止误删同名接口。
            const failedLine = Number(/^Command failed -:(\d+)$/m.exec(error.stderr)?.[1]);
            if (!failedLine || failedLine > commands.length) throw error;
            const reason = error.message.replace(/^Command failed -:\d+$/m, '').trim();
            if (failedLine === 1) {
                throw new Error(`创建 ${name} 失败，请检查 ${parent} 是否支持 802.1Q 及 VLAN ID 是否被占用。${reason}`);
            }
            try {
                await remove({ name, parent, vlanId });
            } catch (cleanupError) {
                throw new Error(`${reason}。未能回滚子接口 ${name}，请手动检查。\n${cleanupError.message}`);
            }
            throw new Error(`配置子接口失败，已移除新建的 ${name}。${reason}`);
        }
        return name;
    }

    return { list, create, remove };
}

module.exports = { createLinuxBackend };
