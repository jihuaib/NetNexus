const { execFile } = require('child_process');
const { isIP } = require('net');
const { createDarwinBackend } = require('./darwin');
const { createLinuxBackend } = require('./linux');
const { createWindowsBackend } = require('./windows');

function run(file, args, input) {
    return new Promise((resolve, reject) => {
        const options = {
            windowsHide: true,
            timeout: 90000,
            maxBuffer: 4 * 1024 * 1024,
            env: { ...process.env, LC_ALL: 'C' }
        };
        const child = execFile(file, args, options, (err, stdout, stderr) => {
            if (!err) return resolve(stdout);
            // execFile's default error includes the entire command, including any script.
            err.stderr = stderr;
            err.message = err.killed
                ? '系统命令超时或输出过长，请刷新后检查子接口状态'
                : stderr.trim() || `无法执行 ${file} (${err.code})`;
            reject(err);
        });
        if (input !== undefined && child.stdin) {
            // pkexec can close stdin before reading the batch when authorization is cancelled.
            child.stdin.on('error', err => {
                if (err.code !== 'EPIPE') reject(err);
            });
            child.stdin.end(input);
        }
    });
}

function validateCidr(value, family) {
    if (value === undefined || value === '') return '';
    const match = typeof value === 'string' && /^([0-9a-fA-F:.]+)\/([1-9]\d{0,2})$/.exec(value.trim());
    const max = family === 4 ? 32 : 128;
    if (!match || isIP(match[1]) !== family || Number(match[2]) > max) {
        throw new Error(`请输入有效的 IPv${family} 地址和前缀长度（1–${max}）`);
    }
    return match[0];
}

function createVlanService(platform = process.platform, execute = run) {
    const factory = { darwin: createDarwinBackend, linux: createLinuxBackend, win32: createWindowsBackend }[platform];
    const backend = factory && factory(execute);
    let busy = false;

    async function list() {
        if (!backend) throw new Error('当前系统不支持 VLAN 子接口');
        return { platform, ...(await backend.list()) };
    }

    async function change(config, creating) {
        if (busy) throw new Error('正在操作 VLAN 子接口，请稍后重试');
        const { name, parent, vlanId } = config || {};
        if (typeof parent !== 'string' || !parent.trim()) throw new Error('请选择父接口');
        if (!Number.isInteger(vlanId) || vlanId < 1 || vlanId > 4094) {
            throw new Error('VLAN ID 必须是 1–4094 的整数');
        }
        const ipv4 = creating && validateCidr(config.ipv4, 4);
        const ipv6 = creating && validateCidr(config.ipv6, 6);

        busy = true;
        try {
            // Re-read live state for every write. A previous selection can become stale or be reused by the OS.
            const { parents, interfaces } = await list();
            const matches = item => item.parent === parent && item.vlanId === vlanId;
            if (creating) {
                if (!parents.includes(parent)) throw new Error('父接口不存在或不支持 VLAN，请刷新后重试');
                if (interfaces.some(matches)) throw new Error(`${parent} 已存在 VLAN ${vlanId}`);
                return { name: await backend.create({ parent, vlanId, ipv4, ipv6 }) };
            }
            if (!interfaces.some(item => item.name === name && matches(item))) {
                throw new Error('子接口不存在或配置已变化，请刷新后重试');
            }
            await backend.remove({ name, parent, vlanId });
            return null;
        } finally {
            busy = false;
        }
    }

    return { list, create: config => change(config, true), remove: config => change(config, false) };
}

module.exports = { createVlanService };
