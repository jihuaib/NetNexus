const crypto = require('node:crypto');
const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { fork } = require('node:child_process');
const { DEFAULT_ROUTES_PER_FAMILY, MAX_ROUTES_PER_FAMILY, GoBgpBmpLab } = require('./e2e-support/gobgp-bmp-lab');

const DEFAULT_COLLECTOR_HOST = '127.0.0.1';
const DEFAULT_COLLECTOR_PORT = 1790;
const PROJECT_ROOT = fs.realpathSync(path.join(__dirname, '..'));
const PROJECT_ID = crypto.createHash('sha256').update(PROJECT_ROOT).digest('hex').slice(0, 16);
const ownerId = process.platform === 'win32' ? os.userInfo().username : process.getuid();
const pipeName = `netnexus-bmp-${ownerId}-${PROJECT_ID}`;
// Keep the endpoint short and stable across shells with different TMPDIRs.
const socketPath = process.platform === 'win32' ? `\\\\.\\pipe\\${pipeName}` : path.join('/tmp', pipeName + '.sock');

const VALUE_OPTIONS = new Map([
    ['--port', 'collectorPort'],
    ['--collector-port', 'collectorPort'],
    ['--routes', 'routesPerFamily'],
    ['--routes-per-family', 'routesPerFamily'],
    ['--collector-host', 'collectorHost']
]);
const BOOLEAN_OPTIONS = new Map([
    ['--replace', 'replace'],
    ['--json', 'json']
]);
const START_ONLY_OPTIONS = new Set(['collectorPort', 'routesPerFamily', 'collectorHost', 'replace']);

function integerOption(value, name, minimum, maximum) {
    const parsed = Number(value);
    if (!Number.isInteger(parsed) || parsed < minimum || parsed > maximum) {
        throw new Error(`${name} 必须是 ${minimum}-${maximum} 之间的整数，当前值：${value}`);
    }
    return parsed;
}

function collectorHostOption(value) {
    const host = String(value || '')
        .trim()
        .replace(/^\[([^\]]+)\]$/u, '$1');
    if (!host || !/^[a-zA-Z0-9_.:%-]+$/u.test(host)) {
        throw new Error(`无效的 --collector-host：${value}`);
    }
    return host;
}

function parseArgs(argv, env = process.env) {
    if (!Array.isArray(argv) || argv.length === 0) {
        throw new Error('缺少命令，请使用 start、status 或 stop');
    }

    const requestedCommand = argv[0];
    if (['help', '--help', '-h'].includes(requestedCommand)) {
        return { command: 'help', json: false };
    }
    if (!['start', 'status', 'stop'].includes(requestedCommand)) {
        throw new Error(`未知命令：${requestedCommand}`);
    }

    const values = {};
    const seen = new Set();
    for (let index = 1; index < argv.length; index += 1) {
        const token = argv[index];
        if (['--help', '-h'].includes(token)) {
            return { command: 'help', json: false };
        }
        if (!String(token).startsWith('--')) {
            throw new Error(`无法识别的参数：${token}`);
        }

        const equalsIndex = token.indexOf('=');
        const optionName = equalsIndex === -1 ? token : token.slice(0, equalsIndex);
        const inlineValue = equalsIndex === -1 ? null : token.slice(equalsIndex + 1);
        const valueKey = VALUE_OPTIONS.get(optionName);
        const booleanKey = BOOLEAN_OPTIONS.get(optionName);
        const key = valueKey || booleanKey;
        if (!key) {
            throw new Error(`未知参数：${optionName}`);
        }
        if (seen.has(key)) {
            throw new Error(`参数重复：${optionName}`);
        }
        seen.add(key);

        if (booleanKey) {
            if (inlineValue !== null) {
                throw new Error(`${optionName} 不接受参数值`);
            }
            values[booleanKey] = true;
            continue;
        }

        let optionValue = inlineValue;
        if (optionValue === null) {
            optionValue = argv[index + 1];
            if (optionValue === undefined || String(optionValue).startsWith('--')) {
                throw new Error(`${optionName} 缺少参数值`);
            }
            index += 1;
        }
        if (optionValue === '') {
            throw new Error(`${optionName} 缺少参数值`);
        }
        values[valueKey] = optionValue;
    }

    for (const key of seen) {
        if (requestedCommand !== 'start' && START_ONLY_OPTIONS.has(key)) {
            throw new Error(`${requestedCommand} 不支持参数 ${key}`);
        }
    }

    const base = {
        command: requestedCommand,
        json: values.json === true
    };
    if (requestedCommand !== 'start') {
        return base;
    }

    return {
        ...base,
        collectorHost: collectorHostOption(values.collectorHost || env.BMP_COLLECTOR_HOST || DEFAULT_COLLECTOR_HOST),
        collectorPort: integerOption(
            values.collectorPort || env.GOBGP_BMP_COLLECTOR_PORT || DEFAULT_COLLECTOR_PORT,
            '--port',
            1,
            65535
        ),
        routesPerFamily: integerOption(
            values.routesPerFamily || env.GOBGP_BMP_ROUTES_PER_FAMILY || DEFAULT_ROUTES_PER_FAMILY,
            '--routes',
            1,
            MAX_ROUTES_PER_FAMILY
        ),
        replace: values.replace === true
    };
}

function formatHelp() {
    return `GoBGP BMP 手工联调环境

用法：
  npm run gobgp:bmp:lab -- start [选项]
  npm run gobgp:bmp:lab -- status [--json]
  npm run gobgp:bmp:lab -- stop [--json]

start 选项：
  --port, --collector-port <端口>       NetNexus BMP 服务端端口（默认 ${DEFAULT_COLLECTOR_PORT}）
  --routes, --routes-per-family <数量>  每个可扩展地址族的路由数（默认 ${DEFAULT_ROUTES_PER_FAMILY}，最大 ${MAX_ROUTES_PER_FAMILY}）
  --collector-host <主机>               BMP 采集器地址（默认 ${DEFAULT_COLLECTOR_HOST}）
  --replace                             删除本工作区已有手工环境后重新创建
  --json                                输出 JSON

环境变量：GOBGP_BMP_COLLECTOR_PORT、GOBGP_BMP_ROUTES_PER_FAMILY、BMP_COLLECTOR_HOST`;
}

function getSocketIdentity() {
    if (process.platform === 'win32') return null;
    const info = fs.lstatSync(socketPath, { throwIfNoEntry: false });
    if (info && (!info.isSocket() || info.uid !== process.getuid())) {
        throw new Error(`本工作区的控制地址被其他文件占用：${socketPath}`);
    }
    return info;
}

function requestLab(command) {
    const identity = getSocketIdentity();
    return new Promise((resolve, reject) => {
        const socket = net.createConnection(socketPath);
        let response = '';
        socket.setEncoding('utf8');
        socket.once('connect', () => socket.end(`${PROJECT_ID} ${command}`));
        socket.on('data', chunk => {
            response += chunk;
        });
        socket.once('error', error => {
            if (error.code === 'ECONNREFUSED' || error.code === 'ENOENT') {
                // A killed supervisor can leave its socket on disk. Compare the
                // inode we actually contacted before releasing a stale name.
                try {
                    if (command === 'start' && identity && getSocketIdentity()?.ino === identity.ino) {
                        fs.rmSync(socketPath, { force: true });
                    }
                } catch (cleanupError) {
                    reject(cleanupError);
                    return;
                }
                resolve(null);
            } else {
                reject(error);
            }
        });
        socket.once('end', () => {
            try {
                const reply = JSON.parse(response);
                if (reply.projectId !== PROJECT_ID) throw new Error('控制地址不属于本工作区的 GoBGP 实验环境');
                if (reply.error) throw new Error(reply.error);
                resolve(reply);
            } catch (error) {
                reject(error);
            }
        });
    });
}

async function getManualStatus() {
    return (await requestLab('status')) || { exists: false, projectId: PROJECT_ID };
}

async function stopManualLab() {
    return (await requestLab('stop')) || { stopped: false, projectId: PROJECT_ID };
}

async function startManualLab(options) {
    if (await requestLab('start')) {
        if (!options.replace) throw new Error('本工作区已启动 BMP 实验环境，可用 --replace 替换。');
        await stopManualLab();
    }
    const child = fork(__filename, ['--serve', JSON.stringify(options)], {
        detached: true,
        stdio: ['ignore', 'ignore', 'ignore', 'ipc']
    });
    return new Promise((resolve, reject) => {
        child.once('error', reject);
        child.once('exit', code => reject(new Error(`GoBGP 后台进程在启动期间退出（${code}）`)));
        child.once('message', reply => {
            if (child.connected) child.disconnect();
            child.unref();
            if (reply.error) reject(new Error(reply.error));
            else resolve(reply);
        });
    });
}

async function serve(options) {
    // The kernel arbitrates simultaneous starts. Only the supervisor that
    // bound this checkout's control socket is allowed to create the peers.
    if (process.platform !== 'win32') process.umask(0o077);
    const lab = new GoBgpBmpLab(options);
    const server = net.createServer({ allowHalfOpen: true });
    await new Promise((resolve, reject) => {
        server.once('error', reject);
        server.listen(socketPath, resolve);
    });

    const status = async () => {
        const state = await lab.getStatus();
        return {
            ...state,
            exists: true,
            projectId: PROJECT_ID,
            collectorHost: options.collectorHost,
            collectorPort: options.collectorPort,
            routesPerFamily: lab.routesPerFamily,
            expectedSourceRoutes: lab.expectedSourceRouteCount,
            expectedPersistedRoutes: lab.expectedPersistedRouteCount,
            bgpEstablished: state.ipv4Established && state.ipv6Established
        };
    };
    let pending = lab.start({ waitForCollector: false });
    function enqueue(task) {
        const result = pending.then(task);
        pending = result.catch(() => {});
        return result;
    }
    let stopping;
    function stop() {
        if (!stopping) {
            server.close();
            stopping = pending.catch(() => {}).then(() => lab.cleanup());
        }
        return stopping;
    }
    process.once('SIGTERM', stop);
    process.once('SIGINT', stop);
    process.once('disconnect', stop);
    server.on('connection', socket => {
        socket.setEncoding('utf8');
        socket.on('error', () => {});
        socket.setTimeout(30000, () => socket.destroy());
        let message = '';
        socket.on('data', chunk => {
            message += chunk;
            if (message.length > 32) socket.destroy();
        });
        socket.once('end', async () => {
            socket.setTimeout(0);
            try {
                let reply;
                const [projectId, command] = message.split(' ');
                if (projectId !== PROJECT_ID) throw new Error('工作区不匹配');
                if (command === 'stop') {
                    await stop();
                    reply = { stopped: true, projectId: PROJECT_ID };
                } else if (command === 'status') {
                    if (stopping) throw new Error('GoBGP 实验环境正在停止');
                    reply = await enqueue(status);
                } else if (command === 'start') {
                    reply = { exists: true, projectId: PROJECT_ID };
                } else {
                    throw new Error('无法识别的控制命令');
                }
                socket.end(JSON.stringify(reply));
            } catch (error) {
                socket.end(JSON.stringify({ projectId: PROJECT_ID, error: error.message }));
            }
        });
    });
    try {
        const ready = await enqueue(status);
        if (!process.connected || stopping) throw new Error('GoBGP 启动已取消');
        // The launching CLI can now disconnect. Later calls use the socket.
        process.removeListener('disconnect', stop);
        await new Promise((resolve, reject) => process.send(ready, error => (error ? reject(error) : resolve())));
    } catch (error) {
        await stop();
        throw error;
    }
}

function formatStatus(status) {
    if (!status.exists) return 'GoBGP BMP 实验环境未启动。';
    const host = net.isIPv6(status.collectorHost) ? `[${status.collectorHost}]` : status.collectorHost;
    return [
        `IPv4 BGP：${status.ipv4Established ? 'Established' : '未建立'}`,
        `IPv6 BGP：${status.ipv6Established ? 'Established' : '未建立'}`,
        `BMP：${status.bmpConnected ? '已连接 NetNexus' : '等待 NetNexus'}（${host}:${status.collectorPort}）`,
        `每个可扩展地址族 ${status.routesPerFamily} 条，预计 ${status.expectedSourceRoutes} 条源路由、${status.expectedPersistedRoutes} 条三视图路由`
    ].join('\n');
}

function formatStart(status) {
    return [
        'GoBGP BMP 实验环境已启动并完成路由配置。',
        '',
        formatStatus(status),
        '',
        '下一步：',
        '  1. 执行 npm run dev 启动 NetNexus',
        `  2. 打开“BMP → BMP配置”，将“服务端端口”设为 ${status.collectorPort}，不启用认证，点击“启动服务器”`,
        '  3. 执行 npm run gobgp:bmp:lab -- status，确认 BMP 显示“已连接”',
        '  4. 在“BGP会话 / BGP Loc-RIB”及统计页面查看真实 GoBGP 数据',
        '  5. 完成后执行 npm run gobgp:bmp:lab -- stop'
    ].join('\n');
}

function formatStop(result) {
    if (!result.stopped) {
        return 'GoBGP BMP 实验环境原本就未启动，无需清理。';
    }
    return 'GoBGP BMP 实验环境已停止并清理。';
}

async function execute(options, dependencies = {}) {
    const write = dependencies.write || (value => console.log(value));
    if (options.command === 'help') {
        const output = formatHelp();
        write(output);
        return output;
    }

    const operations = {
        start: dependencies.startManualLab || startManualLab,
        status: dependencies.getManualStatus || getManualStatus,
        stop: dependencies.stopManualLab || stopManualLab
    };
    const result = await operations[options.command](options);
    const output = options.json
        ? JSON.stringify(result, null, 2)
        : options.command === 'start'
          ? formatStart(result)
          : options.command === 'status'
            ? formatStatus(result)
            : formatStop(result);
    write(output);
    return result;
}

async function main() {
    try {
        const options = parseArgs(process.argv.slice(2));
        await execute(options);
    } catch (error) {
        console.error(`GoBGP BMP 实验环境操作失败：${error.message}`);
        console.error('运行 npm run gobgp:bmp:lab -- --help 查看用法。');
        process.exitCode = 1;
    }
}

if (require.main === module) {
    if (process.argv[2] === '--serve' && process.send) {
        serve(JSON.parse(process.argv[3])).catch(error => {
            if (process.connected)
                process.send({ error: error.message }, () => {
                    if (process.connected) process.disconnect();
                });
            process.exitCode = 1;
        });
    } else {
        main();
    }
}

module.exports = {
    DEFAULT_COLLECTOR_HOST,
    DEFAULT_COLLECTOR_PORT,
    PROJECT_ID,
    execute,
    formatHelp,
    formatStart,
    formatStatus,
    formatStop,
    getManualStatus,
    parseArgs,
    startManualLab,
    stopManualLab
};
