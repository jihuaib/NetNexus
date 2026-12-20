const net = require('net');
const crypto = require('crypto');
const ipaddr = require('ipaddr.js');
const logger = require('../../log/logger');
const WorkerMessageHandler = require('../core/workerMessageHandler');
const C = require('../../const/hwtacacsConst');
const T = require('../../utils/hwtacacsUtils');

const {
    HWTACACS_EVT_TYPES,
    HWTACACS_SUB_EVT_TYPES,
    HWTACACS_REQ_TYPES,
    HWTACACS_PACKET_TYPES,
    HWTACACS_FLAGS,
    HWTACACS_AUTHEN_ACTIONS,
    HWTACACS_AUTHEN_TYPES,
    HWTACACS_AUTHEN_STATUS,
    HWTACACS_AUTHOR_STATUS,
    HWTACACS_ACCT_FLAGS,
    HWTACACS_ACCT_STATUS,
    HWTACACS_REQUEST_STATUS,
    DEFAULT_HWTACACS_CONFIG
} = C;

const VERSION = { DEFAULT: 0xc0, PAP_CHAP: 0xc1 };
const FIRST_REQUEST_SEQUENCE = 1;
const REQUEST_SEQUENCE_INTERVAL = 2;
const MAX_SEQUENCE = 255;
const CONTINUE_ABORT = 0x01;
const REPLY_NO_ECHO = 0x01;
const MAX_USERNAME_RETRIES = 3;
const MAX_PRIVILEGE_LEVEL = 15;
const MAX_IDLE_TIMEOUT_MS = 0x7fffffff;
const MAX_PORT = 65535;
const CHAP_ID_BYTES = 1;
const CHAP_RESPONSE_BYTES = 16;
const ARGUMENT = { COMMAND: 'cmd=', COMMAND_ARG: 'cmd-arg=', SERVICE: 'service=', TASK_ID: 'task_id=' };

const MAX_PENDING_AUTHENTICATIONS = 4096;
const MAX_AUTHENTICATIONS_PER_CONNECTION = 64;
const MAX_ACCOUNTING_SESSIONS = 10000;

function normalizeAddress(address) {
    const value = String(address || '')
        .trim()
        .toLowerCase();
    if (!ipaddr.isValid(value)) return value;
    const parsed = ipaddr.parse(value);
    return parsed.kind() === 'ipv6' && parsed.isIPv4MappedAddress()
        ? parsed.toIPv4Address().toString()
        : parsed.toString();
}

function formatTime(ms = Date.now()) {
    return new Date(ms).toISOString();
}

function safeText(value) {
    return String(value ?? '').trim();
}

function asArray(value) {
    return Array.isArray(value) ? value : [];
}

function timingSafeTextEqual(left, right) {
    const a = Buffer.from(String(left ?? ''), 'utf8');
    const b = Buffer.from(String(right ?? ''), 'utf8');
    return a.length === b.length && crypto.timingSafeEqual(a, b);
}

function accountingFlagName(flags) {
    if (flags & HWTACACS_ACCT_FLAGS.START) return 'Start';
    if (flags & HWTACACS_ACCT_FLAGS.STOP) return 'Stop';
    if (flags & HWTACACS_ACCT_FLAGS.WATCHDOG) return 'Watchdog';
    return flags & HWTACACS_ACCT_FLAGS.MORE ? 'More' : 'Update';
}

class HwtacacsWorker {
    constructor() {
        this.server = null;
        this.server6 = null;
        this.sockets = new Set();
        this.config = null;
        this.clients = [];
        this.users = new Map();
        this.requestHistory = [];
        this.sessions = new Map();
        this.authStates = new Map();
        this.requestCounter = 0;
        this.connectionCounter = 0;
        this.historyLimit = DEFAULT_HWTACACS_CONFIG.maxHistory;
        this.messageHandler = new WorkerMessageHandler();
        this.messageHandler.init();
        this.messageHandler.registerHandler(HWTACACS_REQ_TYPES.START_HWTACACS, this.start.bind(this));
        this.messageHandler.registerHandler(HWTACACS_REQ_TYPES.STOP_HWTACACS, this.stop.bind(this));
        this.messageHandler.registerHandler(HWTACACS_REQ_TYPES.GET_REQUEST_LIST, this.getRequestList.bind(this));
        this.messageHandler.registerHandler(HWTACACS_REQ_TYPES.CLEAR_REQUEST_HISTORY, this.clearHistory.bind(this));
        this.messageHandler.registerHandler(HWTACACS_REQ_TYPES.GET_SESSION_LIST, this.getSessionList.bind(this));
    }

    normalizeConfig(config = {}) {
        for (const key of ['clients', 'users']) {
            if (config[key] !== undefined && !Array.isArray(config[key])) throw new Error(`${key} 必须是数组`);
        }
        const merged = { ...DEFAULT_HWTACACS_CONFIG, ...config };
        merged.port = Number(merged.port);
        merged.maxHistory = Number(merged.maxHistory || DEFAULT_HWTACACS_CONFIG.maxHistory);
        merged.idleTimeoutMs = Number(merged.idleTimeoutMs || DEFAULT_HWTACACS_CONFIG.idleTimeoutMs);
        merged.bindAddress = safeText(merged.bindAddress || DEFAULT_HWTACACS_CONFIG.bindAddress);
        merged.bindAddress6 = safeText(merged.bindAddress6 || DEFAULT_HWTACACS_CONFIG.bindAddress6);
        merged.enableIpv6 = merged.enableIpv6 !== false;
        merged.sharedSecret = String(merged.sharedSecret || '');
        merged.clients = asArray(merged.clients)
            .map(client => ({
                name: safeText(client.name) || safeText(client.ipAddress) || 'client',
                ipAddress: normalizeAddress(client.ipAddress),
                secret: String(client.secret || merged.sharedSecret),
                enabled: client.enabled !== false
            }))
            .filter(client => client.enabled && client.ipAddress);
        // Sample credentials are written explicitly to the initial JSON file.
        // An absent, empty or entirely disabled user list must deny all logins.
        merged.users = asArray(config.users)
            .map(user => ({
                ...user,
                username: safeText(user.username),
                password: String(user.password ?? ''),
                enabled: user.enabled !== false,
                privilegeLevel: Number(user.privilegeLevel ?? MAX_PRIVILEGE_LEVEL),
                permitCommands: asArray(user.permitCommands).map(String),
                denyCommands: asArray(user.denyCommands).map(String),
                authorizationArgs: asArray(user.authorizationArgs).map(String)
            }))
            .filter(user => user.enabled && user.username);
        return merged;
    }

    validateConfig(config) {
        const minimum = process.env.NODE_ENV === 'test' ? 0 : 1;
        if (!Number.isInteger(config.port) || config.port < minimum || config.port > MAX_PORT)
            throw new Error(`监听端口范围应为 ${minimum}-65535`);
        if (!config.sharedSecret) throw new Error('共享密钥不能为空');
        if (!Number.isInteger(config.maxHistory) || config.maxHistory < 1) throw new Error('最大日志数必须为正整数');
        if (
            !Number.isInteger(config.idleTimeoutMs) ||
            config.idleTimeoutMs < 1 ||
            config.idleTimeoutMs > MAX_IDLE_TIMEOUT_MS
        )
            throw new Error('连接超时必须为 1-2147483647 毫秒的整数');
        config.clients.forEach(client => {
            if (!ipaddr.isValid(client.ipAddress)) throw new Error(`客户端 ${client.name} 的 IP 地址无效`);
        });
        config.users.forEach(user => {
            if (!user.password) throw new Error(`用户 ${user.username} 的密码不能为空`);
            if (
                !Number.isInteger(user.privilegeLevel) ||
                user.privilegeLevel < 0 ||
                user.privilegeLevel > MAX_PRIVILEGE_LEVEL
            )
                throw new Error(`用户 ${user.username} 的权限等级必须为 0-15 的整数`);
            [...user.permitCommands, ...user.denyCommands].forEach(pattern => {
                try {
                    new RegExp(pattern);
                } catch (_) {
                    throw new Error(`用户 ${user.username} 的命令规则不是有效正则表达式: ${pattern}`);
                }
            });
        });
    }

    async start(messageId, config) {
        try {
            if (this.server || this.server6) throw new Error('HWTACACS+ 服务器已经启动');
            this.config = this.normalizeConfig(config);
            this.validateConfig(this.config);
            if (this.config.logLevel) logger.setLevel(this.config.logLevel);
            this.clients = this.config.clients;
            this.users = new Map(this.config.users.map(user => [user.username, user]));
            this.historyLimit = this.config.maxHistory;
            this.requestHistory = [];
            this.sessions.clear();
            this.authStates.clear();
            this.requestCounter = 0;
            this.server = await this.listen('tcp4', this.config.bindAddress, this.config.port);
            if (this.config.enableIpv6) this.server6 = await this.tryListenIpv6(this.server.address().port);
            const data = this.statusData('running');
            this.messageHandler.sendSuccessResponse(messageId, data, 'HWTACACS+ 服务器启动成功');
            this.sendEvent(HWTACACS_SUB_EVT_TYPES.SERVER_STATUS, data);
        } catch (error) {
            await this.closeServers();
            const hint =
                error.code === 'EADDRINUSE'
                    ? '（TCP 端口已被占用）'
                    : error.code === 'EACCES' || error.code === 'EPERM'
                      ? '（绑定 TCP 49 端口可能需要管理员/root 权限）'
                      : '';
            logger.error('启动 HWTACACS+ 服务器失败:', error);
            this.messageHandler.sendErrorResponse(messageId, `HWTACACS+ 服务器启动失败: ${error.message}${hint}`);
        }
    }

    listen(family, host, port) {
        return new Promise((resolve, reject) => {
            const server = net.createServer(socket => this.handleConnection(socket));
            server.once('error', reject);
            server.listen({ host, port, ipv6Only: family === 'tcp6' }, () => {
                server.removeListener('error', reject);
                server.on('error', error => logger.error('HWTACACS+ TCP 服务错误:', error));
                resolve(server);
            });
        });
    }

    async tryListenIpv6(port) {
        try {
            return await this.listen('tcp6', this.config.bindAddress6, port);
        } catch (error) {
            if (error.code === 'EADDRINUSE' && port === 0) return null;
            if (['EAFNOSUPPORT', 'EADDRNOTAVAIL', 'EINVAL'].includes(error.code)) {
                logger.warn(`HWTACACS+ IPv6 监听不可用: ${error.message}`);
                return null;
            }
            await this.closeServers();
            throw error;
        }
    }

    handleConnection(socket) {
        socket.setTimeout(this.config.idleTimeoutMs);
        socket._hwtacacsBuffer = Buffer.alloc(0);
        socket._hwtacacsId = `${normalizeAddress(socket.remoteAddress)}:${socket.remotePort}:${++this.connectionCounter}`;
        socket._hwtacacsSingleConnect = null;
        this.sockets.add(socket);
        socket.on('data', chunk => this.handleData(socket, chunk));
        socket.on('timeout', () => socket.destroy());
        socket.on('error', error => logger.debug(`HWTACACS+ 客户端连接错误: ${error.message}`));
        socket.on('close', () => {
            this.sockets.delete(socket);
            for (const key of this.authStates.keys())
                if (key.startsWith(`${socket._hwtacacsId}:`)) this.authStates.delete(key);
        });
    }

    handleData(socket, chunk) {
        socket._hwtacacsBuffer = Buffer.concat([socket._hwtacacsBuffer, chunk]);
        while (socket._hwtacacsBuffer.length >= T.HEADER_LENGTH) {
            if (socket.destroyed || socket.writableEnded) return;
            let header;
            try {
                header = T.parseHeader(socket._hwtacacsBuffer);
            } catch (error) {
                this.recordProtocolError(socket, error);
                socket.destroy();
                return;
            }
            const packetLength = T.HEADER_LENGTH + header.length;
            if (socket._hwtacacsBuffer.length < packetLength) return;
            const packet = socket._hwtacacsBuffer.subarray(0, packetLength);
            socket._hwtacacsBuffer = socket._hwtacacsBuffer.subarray(packetLength);
            try {
                this.processPacket(socket, packet, header);
            } catch (error) {
                logger.error('处理 HWTACACS+ 报文失败:', error);
                this.recordProtocolError(socket, error, header);
                socket.destroy();
                return;
            }
        }
    }

    clientFor(socket) {
        const address = normalizeAddress(socket.remoteAddress);
        const client = this.clients.find(item => item.ipAddress === address);
        return client || { name: address, ipAddress: address, secret: this.config.sharedSecret, unknown: true };
    }

    processPacket(socket, rawPacket, parsedHeader) {
        const client = this.clientFor(socket);
        if (client.unknown && this.config.rejectUnknownClients) {
            this.addRecord(socket, parsedHeader, null, HWTACACS_REQUEST_STATUS.IGNORED, '未知客户端，连接已拒绝');
            socket.destroy();
            return;
        }
        if (parsedHeader.flags & HWTACACS_FLAGS.UNENCRYPTED && !this.config.allowUnencrypted) {
            this.addRecord(socket, parsedHeader, null, HWTACACS_REQUEST_STATUS.REJECTED, '服务器不允许未加密报文');
            socket.destroy();
            return;
        }
        const packet = T.parsePacket(rawPacket, client.secret);
        if (packet.sequence % REQUEST_SEQUENCE_INTERVAL === 0) throw new Error('客户端请求的序列号必须为奇数');
        if (packet.sequence === MAX_SEQUENCE) throw new Error('HWTACACS+ 序列号不能回绕，请重新建立认证会话');
        if (socket._hwtacacsSingleConnect === null)
            socket._hwtacacsSingleConnect = Boolean(packet.flags & HWTACACS_FLAGS.SINGLE_CONNECT);
        for (const [key, state] of this.authStates) {
            if (Date.now() - state.lastActivityMs >= this.config.idleTimeoutMs) this.authStates.delete(key);
        }
        if (packet.type !== HWTACACS_PACKET_TYPES.AUTHENTICATION) {
            if (packet.sequence !== FIRST_REQUEST_SEQUENCE || packet.version !== VERSION.DEFAULT)
                throw new Error('授权和计费请求必须使用版本 0xc0、序列号 1');
            if (this.authStates.has(this.authKey(socket, packet.sessionId)))
                throw new Error('HWTACACS+ 会话不能在认证期间改变类型');
        }
        if (packet.type === HWTACACS_PACKET_TYPES.AUTHENTICATION) this.handleAuthentication(socket, packet, client);
        else if (packet.type === HWTACACS_PACKET_TYPES.AUTHORIZATION) this.handleAuthorization(socket, packet, client);
        else this.handleAccounting(socket, packet, client);
    }

    authKey(socket, sessionId) {
        return `${socket._hwtacacsId}:${sessionId}`;
    }

    handleAuthentication(socket, packet, client) {
        const key = this.authKey(socket, packet.sessionId);
        if (packet.sequence === FIRST_REQUEST_SEQUENCE) {
            if (this.authStates.has(key)) throw new Error('HWTACACS+ 认证会话已存在');
            const request = T.parseAuthenticationStart(packet.body);
            const expectedVersion =
                request.authenType === HWTACACS_AUTHEN_TYPES.ASCII ? VERSION.DEFAULT : VERSION.PAP_CHAP;
            if (
                request.action !== HWTACACS_AUTHEN_ACTIONS.LOGIN ||
                ![HWTACACS_AUTHEN_TYPES.ASCII, HWTACACS_AUTHEN_TYPES.PAP, HWTACACS_AUTHEN_TYPES.CHAP].includes(
                    request.authenType
                )
            ) {
                return this.sendAuthentication(
                    socket,
                    packet,
                    client,
                    request,
                    HWTACACS_AUTHEN_STATUS.FAIL,
                    '不支持的认证操作或类型',
                    HWTACACS_REQUEST_STATUS.REJECTED
                );
            }
            if (packet.version !== expectedVersion) {
                return this.sendAuthentication(
                    socket,
                    packet,
                    client,
                    request,
                    HWTACACS_AUTHEN_STATUS.ERROR,
                    '认证版本与认证类型不匹配',
                    HWTACACS_REQUEST_STATUS.ERROR
                );
            }
            const pendingForConnection = [...this.authStates.keys()].filter(item =>
                item.startsWith(`${socket._hwtacacsId}:`)
            ).length;
            if (
                this.authStates.size >= MAX_PENDING_AUTHENTICATIONS ||
                pendingForConnection >= MAX_AUTHENTICATIONS_PER_CONNECTION
            ) {
                return this.sendAuthentication(
                    socket,
                    packet,
                    client,
                    request,
                    HWTACACS_AUTHEN_STATUS.ERROR,
                    '待处理认证会话数量已达上限',
                    HWTACACS_REQUEST_STATUS.ERROR
                );
            }
            const state = {
                ...request,
                username: request.user,
                stage: 'start',
                version: packet.version,
                expectedSequence: FIRST_REQUEST_SEQUENCE + REQUEST_SEQUENCE_INTERVAL,
                lastActivityMs: Date.now(),
                usernameRetries: 0
            };
            this.authStates.set(key, state);
            if (!state.username) {
                if (state.authenType !== HWTACACS_AUTHEN_TYPES.ASCII) {
                    return this.sendAuthentication(
                        socket,
                        packet,
                        client,
                        state,
                        HWTACACS_AUTHEN_STATUS.FAIL,
                        '认证 START 必须包含用户名',
                        HWTACACS_REQUEST_STATUS.REJECTED
                    );
                }
                state.stage = 'username';
                return this.sendAuthentication(
                    socket,
                    packet,
                    client,
                    request,
                    HWTACACS_AUTHEN_STATUS.GETUSER,
                    'Username: ',
                    HWTACACS_REQUEST_STATUS.PENDING
                );
            }
            return this.beginAuthentication(socket, packet, client, request, state);
        }
        const state = this.authStates.get(key);
        if (!state)
            return this.sendAuthentication(
                socket,
                packet,
                client,
                {},
                HWTACACS_AUTHEN_STATUS.ERROR,
                '认证会话不存在',
                HWTACACS_REQUEST_STATUS.ERROR
            );
        if (packet.version !== state.version || packet.sequence !== state.expectedSequence)
            throw new Error('HWTACACS+ 认证会话版本或序列号不连续');
        state.expectedSequence = packet.sequence + REQUEST_SEQUENCE_INTERVAL;
        state.lastActivityMs = Date.now();
        const request = T.parseAuthenticationContinue(packet.body);
        if (request.flags & CONTINUE_ABORT) {
            this.authStates.delete(key);
            return this.sendAuthentication(
                socket,
                packet,
                client,
                state,
                HWTACACS_AUTHEN_STATUS.FAIL,
                '认证已取消',
                HWTACACS_REQUEST_STATUS.REJECTED
            );
        }
        if (state.stage === 'username') {
            if (!request.userMessage && ++state.usernameRetries >= MAX_USERNAME_RETRIES) {
                return this.sendAuthentication(
                    socket,
                    packet,
                    client,
                    state,
                    HWTACACS_AUTHEN_STATUS.FAIL,
                    '用户名重试次数已达上限',
                    HWTACACS_REQUEST_STATUS.REJECTED
                );
            }
            if (!request.userMessage) {
                return this.sendAuthentication(
                    socket,
                    packet,
                    client,
                    state,
                    HWTACACS_AUTHEN_STATUS.GETUSER,
                    'Username: ',
                    HWTACACS_REQUEST_STATUS.PENDING
                );
            }
            state.username = request.userMessage;
            return this.beginAuthentication(socket, packet, client, request, state);
        }
        if (state.stage === 'password')
            return this.finishPasswordAuthentication(socket, packet, client, request, state, request.userMessage);
        return this.sendAuthentication(
            socket,
            packet,
            client,
            state,
            HWTACACS_AUTHEN_STATUS.ERROR,
            '认证状态无效',
            HWTACACS_REQUEST_STATUS.ERROR
        );
    }

    beginAuthentication(socket, packet, client, request, state) {
        if (state.authenType === HWTACACS_AUTHEN_TYPES.ASCII) {
            state.stage = 'password';
            return this.sendAuthentication(
                socket,
                packet,
                client,
                state,
                HWTACACS_AUTHEN_STATUS.GETPASS,
                'Password: ',
                HWTACACS_REQUEST_STATUS.PENDING,
                '',
                REPLY_NO_ECHO
            );
        }
        if (state.authenType === HWTACACS_AUTHEN_TYPES.PAP)
            return this.finishPasswordAuthentication(socket, packet, client, request, state, state.data);
        if (state.authenType === HWTACACS_AUTHEN_TYPES.CHAP)
            return this.finishChapAuthentication(socket, packet, client, state);
        return this.sendAuthentication(
            socket,
            packet,
            client,
            state,
            HWTACACS_AUTHEN_STATUS.FAIL,
            '不支持的认证类型',
            HWTACACS_REQUEST_STATUS.REJECTED
        );
    }

    finishPasswordAuthentication(socket, packet, client, request, state, password) {
        const user = this.users.get(state.username);
        const passed = Boolean(user && timingSafeTextEqual(user.password, password));
        this.authStates.delete(this.authKey(socket, packet.sessionId));
        return this.sendAuthentication(
            socket,
            packet,
            client,
            { ...state, ...request },
            passed ? HWTACACS_AUTHEN_STATUS.PASS : HWTACACS_AUTHEN_STATUS.FAIL,
            passed ? 'Authentication passed' : 'Authentication failed',
            passed ? HWTACACS_REQUEST_STATUS.ACCEPTED : HWTACACS_REQUEST_STATUS.REJECTED
        );
    }

    finishChapAuthentication(socket, packet, client, state) {
        const user = this.users.get(state.username);
        const data = Buffer.from(state.dataBuffer || []);
        let passed = false;
        if (user && data.length >= CHAP_ID_BYTES + CHAP_RESPONSE_BYTES) {
            const identifier = data.subarray(0, CHAP_ID_BYTES);
            const challenge = data.subarray(CHAP_ID_BYTES, data.length - CHAP_RESPONSE_BYTES);
            const response = data.subarray(data.length - CHAP_RESPONSE_BYTES);
            const expected = crypto
                .createHash('md5')
                .update(Buffer.concat([identifier, Buffer.from(user.password), challenge]))
                .digest();
            passed = crypto.timingSafeEqual(expected, response);
        }
        this.authStates.delete(this.authKey(socket, packet.sessionId));
        return this.sendAuthentication(
            socket,
            packet,
            client,
            state,
            passed ? HWTACACS_AUTHEN_STATUS.PASS : HWTACACS_AUTHEN_STATUS.FAIL,
            passed ? 'Authentication passed' : 'Authentication failed',
            passed ? HWTACACS_REQUEST_STATUS.ACCEPTED : HWTACACS_REQUEST_STATUS.REJECTED
        );
    }

    sendAuthentication(socket, packet, client, request, responseStatus, message, status, data = '', replyFlags = 0) {
        const pending = [
            HWTACACS_AUTHEN_STATUS.GETUSER,
            HWTACACS_AUTHEN_STATUS.GETPASS,
            HWTACACS_AUTHEN_STATUS.GETDATA
        ].includes(responseStatus);
        if (!pending) this.authStates.delete(this.authKey(socket, packet.sessionId));
        const body = T.buildAuthenticationReply(responseStatus, message, data, replyFlags);
        this.sendReply(socket, packet, client.secret, body, !pending);
        this.addRecord(socket, packet, request, status, message, T.authStatusName(responseStatus));
    }

    commandFromArgs(args) {
        const command = args.find(arg => arg.startsWith(ARGUMENT.COMMAND))?.slice(ARGUMENT.COMMAND.length) || '';
        const commandArgs = args
            .filter(arg => arg.startsWith(ARGUMENT.COMMAND_ARG))
            .map(arg => arg.slice(ARGUMENT.COMMAND_ARG.length))
            .filter(arg => arg !== '<cr>');
        return [command, ...commandArgs].filter(Boolean).join(' ');
    }

    commandAllowed(user, command) {
        if (!user) return false;
        if (!command) return true;
        if (user.denyCommands.some(pattern => new RegExp(pattern).test(command))) return false;
        return (
            user.permitCommands.length === 0 || user.permitCommands.some(pattern => new RegExp(pattern).test(command))
        );
    }

    handleAuthorization(socket, packet, client) {
        const request = T.parseAuthorizationRequest(packet.body);
        const user = this.users.get(request.user);
        const command = this.commandFromArgs(request.arguments);
        const service =
            request.arguments.find(arg => arg.startsWith(ARGUMENT.SERVICE))?.slice(ARGUMENT.SERVICE.length) || '';
        const passed = this.commandAllowed(user, command) && (!user.service || user.service === service);
        const args = passed ? [...(user.authorizationArgs || [])] : [];
        if (passed && !args.some(arg => arg.startsWith('priv-lvl='))) args.push(`priv-lvl=${user.privilegeLevel}`);
        const responseStatus = passed ? HWTACACS_AUTHOR_STATUS.PASS_ADD : HWTACACS_AUTHOR_STATUS.FAIL;
        const message = passed ? 'Authorization passed' : 'Authorization failed';
        this.sendReply(socket, packet, client.secret, T.buildAuthorizationReply(responseStatus, args, message));
        this.addRecord(
            socket,
            packet,
            { ...request, command },
            passed ? HWTACACS_REQUEST_STATUS.ACCEPTED : HWTACACS_REQUEST_STATUS.REJECTED,
            message,
            T.authorStatusName(responseStatus)
        );
    }

    handleAccounting(socket, packet, client) {
        const request = T.parseAccountingRequest(packet.body);
        const { START, STOP, WATCHDOG, MORE } = HWTACACS_ACCT_FLAGS;
        const invalidFlags =
            (request.flags & ~(START | STOP | WATCHDOG | MORE)) !== 0 ||
            !(request.flags & (START | STOP | WATCHDOG)) ||
            Boolean(request.flags & START && request.flags & STOP) ||
            Boolean(request.flags & STOP && request.flags & WATCHDOG);
        if (invalidFlags) {
            this.sendReply(
                socket,
                packet,
                client.secret,
                T.buildAccountingReply(HWTACACS_ACCT_STATUS.ERROR, 'Invalid accounting flags')
            );
            this.addRecord(socket, packet, request, HWTACACS_REQUEST_STATUS.ERROR, '无效的计费标志', 'ERROR');
            return;
        }
        const flagName = accountingFlagName(request.flags);
        const sessionKey = this.sessionKey(request, packet, socket);
        const now = formatTime();
        if (request.flags & HWTACACS_ACCT_FLAGS.STOP) {
            this.sessions.delete(sessionKey);
        } else {
            if (!this.sessions.has(sessionKey) && this.sessions.size >= MAX_ACCOUNTING_SESSIONS) {
                this.sendReply(
                    socket,
                    packet,
                    client.secret,
                    T.buildAccountingReply(HWTACACS_ACCT_STATUS.ERROR, 'Accounting session limit reached')
                );
                this.addRecord(socket, packet, request, HWTACACS_REQUEST_STATUS.ERROR, '计费会话数量已达上限', 'ERROR');
                return;
            }
            const existing = this.sessions.get(sessionKey) || { key: sessionKey, startedAt: now };
            this.sessions.set(sessionKey, {
                ...existing,
                userName: request.user,
                clientAddress: normalizeAddress(socket.remoteAddress),
                clientPort: socket.remotePort,
                remoteAddress: request.remoteAddress,
                port: request.port,
                service:
                    request.arguments.find(arg => arg.startsWith(ARGUMENT.SERVICE))?.slice(ARGUMENT.SERVICE.length) ||
                    '',
                command: this.commandFromArgs(request.arguments),
                taskId:
                    request.arguments.find(arg => arg.startsWith(ARGUMENT.TASK_ID))?.slice(ARGUMENT.TASK_ID.length) ||
                    '',
                lastStatusText: flagName,
                lastUpdateAt: now,
                arguments: request.arguments
            });
        }
        this.sendReply(
            socket,
            packet,
            client.secret,
            T.buildAccountingReply(HWTACACS_ACCT_STATUS.SUCCESS, 'Accounting recorded')
        );
        this.addRecord(
            socket,
            packet,
            request,
            HWTACACS_REQUEST_STATUS.ACCOUNTED,
            `Accounting ${flagName}`,
            T.acctStatusName(HWTACACS_ACCT_STATUS.SUCCESS)
        );
        this.sendSessionEvent();
    }

    sessionKey(request, packet, socket) {
        const taskId = request.arguments.find(arg => arg.startsWith(ARGUMENT.TASK_ID))?.slice(ARGUMENT.TASK_ID.length);
        return taskId
            ? `${normalizeAddress(socket.remoteAddress)}:${taskId}`
            : `${normalizeAddress(socket.remoteAddress)}:${request.user}:${request.port || packet.sessionId}`;
    }

    sendReply(socket, requestPacket, secret, body, complete = true) {
        const response = T.buildPacket(
            {
                version: requestPacket.version,
                type: requestPacket.type,
                sequence: requestPacket.sequence + 1,
                flags:
                    (requestPacket.flags & HWTACACS_FLAGS.UNENCRYPTED) |
                    (socket._hwtacacsSingleConnect ? HWTACACS_FLAGS.SINGLE_CONNECT : 0),
                sessionId: requestPacket.sessionId
            },
            body,
            secret
        );
        socket.write(response);
        if (complete && !socket._hwtacacsSingleConnect) socket.end();
    }

    addRecord(socket, packet, request, status, message, responseStatus = '-') {
        const record = {
            id: ++this.requestCounter,
            timestamp: formatTime(),
            clientAddress: normalizeAddress(socket.remoteAddress),
            clientPort: socket.remotePort,
            sessionId: packet?.sessionId ?? null,
            sequence: packet?.sequence ?? null,
            version: packet?.version !== undefined ? `0x${packet.version.toString(16)}` : '-',
            type: packet?.type ?? null,
            typeName: packet ? T.typeName(packet.type) : 'Protocol Error',
            userName: request?.username || request?.user || '',
            port: request?.port || '',
            remoteAddress: request?.remoteAddress || '',
            command: request?.command || this.commandFromArgs(request?.arguments || []),
            arguments: request?.arguments || [],
            status,
            responseStatus,
            message
        };
        this.requestHistory.unshift(record);
        if (this.requestHistory.length > this.historyLimit) this.requestHistory.length = this.historyLimit;
        this.sendEvent(HWTACACS_SUB_EVT_TYPES.REQUEST_RECEIVED, record, {
            requestCount: this.requestHistory.length,
            sessionCount: this.sessions.size,
            lastRequestAt: record.timestamp,
            lastClient: `${record.clientAddress}:${record.clientPort}`
        });
        return record;
    }

    recordProtocolError(socket, error, header = {}) {
        this.addRecord(socket, header, null, HWTACACS_REQUEST_STATUS.ERROR, error.message);
    }

    sendEvent(type, data, stats) {
        this.messageHandler.sendEvent(HWTACACS_EVT_TYPES.HWTACACS_EVT, { type, data, stats });
    }

    sendSessionEvent() {
        this.sendEvent(HWTACACS_SUB_EVT_TYPES.SESSION_UPDATED, {
            sessions: this.sessionList(),
            sessionCount: this.sessions.size
        });
    }

    sessionList() {
        return [...this.sessions.values()].sort((a, b) => String(b.lastUpdateAt).localeCompare(String(a.lastUpdateAt)));
    }

    statusData(status) {
        const address = this.server?.address();
        const address6 = this.server6?.address();
        return {
            status,
            port: address?.port || this.config?.port || DEFAULT_HWTACACS_CONFIG.port,
            port6: address6?.port || null,
            requestCount: this.requestHistory.length,
            sessionCount: this.sessions.size,
            connectionCount: this.sockets.size
        };
    }

    getRequestList(messageId) {
        this.messageHandler.sendSuccessResponse(messageId, this.requestHistory, '获取 HWTACACS+ 请求日志成功');
    }

    clearHistory(messageId) {
        this.requestHistory = [];
        this.messageHandler.sendSuccessResponse(messageId, null, 'HWTACACS+ 请求日志已清空');
        this.sendEvent(HWTACACS_SUB_EVT_TYPES.HISTORY_CLEARED, null);
    }

    getSessionList(messageId) {
        this.messageHandler.sendSuccessResponse(messageId, this.sessionList(), '获取 HWTACACS+ 会话列表成功');
    }

    async stop(messageId) {
        await this.closeServers();
        this.authStates.clear();
        this.sessions.clear();
        const data = this.statusData('stopped');
        this.messageHandler.sendSuccessResponse(messageId, data, 'HWTACACS+ 服务器已停止');
        this.sendEvent(HWTACACS_SUB_EVT_TYPES.SERVER_STATUS, data);
    }

    async closeServers() {
        for (const socket of this.sockets) socket.destroy();
        this.sockets.clear();
        const close = server =>
            new Promise(resolve => {
                if (!server) return resolve();
                try {
                    server.close(() => resolve());
                } catch (_) {
                    resolve();
                }
            });
        await Promise.all([close(this.server), close(this.server6)]);
        this.server = null;
        this.server6 = null;
    }
}

new HwtacacsWorker();
