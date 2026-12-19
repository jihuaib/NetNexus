// macOS authorization runs one fixed script. Pass interface names and addresses as positional
// arguments, quoted by AppleScript, so they can never be interpreted as shell or AppleScript code.
const authorize = `on run argv
    set cmd to "/bin/sh -c"
    repeat with arg in argv
        set cmd to cmd & " " & quoted form of (contents of arg)
    end repeat
    return do shell script cmd with administrator privileges
end run`;

// Let the kernel allocate the unit. Only arm cleanup after creating a new device successfully.
const createScript = `set -e
dev=$(/sbin/ifconfig vlan create)
case "$dev" in vlan[0-9]*) ;; *) exit 1 ;; esac
trap '/sbin/ifconfig "$dev" destroy || echo "清理 $dev 失败，请刷新后检查" >&2' EXIT
/sbin/ifconfig "$dev" vlan "$2" vlandev "$1"
if [ -n "$3" ]; then /sbin/ifconfig "$dev" inet "$3" alias; fi
if [ -n "$4" ]; then /sbin/ifconfig "$dev" inet6 "$4" alias; fi
/sbin/ifconfig "$dev" up
trap - EXIT
echo "$dev"`;

// The system authorization dialog can stay open while an interface is replaced.
const removeScript = `set -e
if ! /sbin/ifconfig "$1" | /usr/bin/grep -Fxq "$(printf '\\tvlan: %s parent interface: %s' "$3" "$2")"; then
    echo "子接口配置已变化，请刷新后重试" >&2
    exit 1
fi
/sbin/ifconfig "$1" destroy`;

function parseInterfaces(output, supported) {
    const devices = new Set(supported.match(/\b[a-zA-Z]+\d+\b/g) || []);
    const parents = [];
    const interfaces = [];
    for (const block of output.split(/\n(?=\S)/)) {
        const header = block.match(/^([a-zA-Z]+\d+): flags=[a-fA-F0-9]+<([^>]*)>/);
        if (!header) continue;
        const [, name, flags] = header;
        if (!/^vlan\d+$/.test(name)) {
            if (devices.has(name)) parents.push(name);
            continue;
        }
        const vlan = block.match(/^\s*vlan: (\d+) parent interface: ([a-zA-Z]+\d+)\s*$/m);
        if (!vlan || Number(vlan[1]) < 1 || Number(vlan[1]) > 4094) continue;
        const addresses = [];
        for (const line of block.split('\n')) {
            const ipv4 = line.match(/^\s*inet ([\d.]+) netmask (0x[\da-f]+)/i);
            if (ipv4) addresses.push(`${ipv4[1]}/${Math.clz32(~Number(ipv4[2]))}`);
            const ipv6 = line.match(/^\s*inet6 ([a-f\d:.]+) prefixlen (\d+)/i);
            if (ipv6 && !/^fe[89ab][\da-f]:/i.test(ipv6[1])) addresses.push(`${ipv6[1]}/${ipv6[2]}`);
        }
        interfaces.push({
            name,
            parent: vlan[2],
            vlanId: Number(vlan[1]),
            isUp: flags.split(',').includes('UP') && !/\bstatus: inactive\b/.test(block),
            addresses
        });
    }
    return { parents, interfaces };
}

function createDarwinBackend(run) {
    async function apply(script, ...args) {
        try {
            return (await run('/usr/bin/osascript', ['-e', authorize, script, 'vlan', ...args])).trim();
        } catch (err) {
            if (err.message.includes('(-128)')) throw new Error('已取消管理员授权');
            throw err;
        }
    }

    return {
        async list() {
            const [output, supported] = await Promise.all([
                run('/sbin/ifconfig', ['-a']),
                run('/usr/sbin/networksetup', ['-listdevicesthatsupportVLAN'])
            ]);
            return parseInterfaces(output, supported);
        },
        create({ parent, vlanId, ipv4, ipv6 }) {
            return apply(createScript, parent, String(vlanId), ipv4, ipv6);
        },
        async remove({ name, parent, vlanId }) {
            await apply(removeScript, name, parent, String(vlanId));
        }
    };
}

module.exports = { createDarwinBackend };
