const net = require('net');
const crypto = require('crypto');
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
    HWTACACS_AUTHEN_TYPES,
    HWTACACS_AUTHEN_STATUS,
    HWTACACS_AUTHOR_STATUS,
    HWTACACS_ACCT_FLAGS,
    HWTACACS_ACCT_STATUS,
    HWTACACS_REQUEST_STATUS,
    DEFAULT_HWTACACS_CONFIG
} = C;

function normalizeAddress(address) {
    const value = String(address || '')
        .trim()
        .toLowerCase();
    return value.startsWith('::ffff:') ? value.slice(7) : value;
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
        merged.users = asArray(merged.users)
            .map(user => ({
                ...user,
                username: safeText(user.username),
                password: String(user.password ?? ''),
                enabled: user.enabled !== false,
                privilegeLevel: Math.max(0, Math.min(15, Number(user.privilegeLevel ?? 15))),
                permitCommands: asArray(user.permitCommands).map(String),
                denyCommands: asArray(user.denyCommands).map(String),
                authorizationArgs: asArray(user.authorizationArgs).map(String)
            }))
            .filter(user => user.enabled && user.username);
        if (!merged.users.length) merged.users = DEFAULT_HWTACACS_CONFIG.users;
        return merged;
    }

    validateConfig(config) {
        const minimum = process.env.NODE_ENV === 'test' ? 0 : 1;
        if (!Number.isInteger(config.port) || config.port < minimum || config.port > 65535)
            throw new Error(`监听端口范围应为 ${minimum}-65535`);
        if (!config.sharedSecret) throw new Error('共享密钥不能为空');
        if (!Number.isInteger(config.maxHistory) || config.maxHistory < 1) throw new Error('最大日志数必须为正整数');
        config.users.forEach(user => {
            if (!user.password) throw new Error(`用户 ${user.username} 的密码不能为空`);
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
            if (this.config.enableIpv6) this.server6 = await this.tryListenIpv6(this.config.port);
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
        socket._hwtacacsId = `${normalizeAddress(socket.remoteAddress)}:${socket.remotePort}:${Date.now()}`;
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
            this.processPacket(socket, packet, header).catch(error => {
                logger.error('处理 HWTACACS+ 报文失败:', error);
                this.recordProtocolError(socket, error, header);
                socket.destroy();
            });
        }
    }

    clientFor(socket) {
        const address = normalizeAddress(socket.remoteAddress);
        const client = this.clients.find(item => item.ipAddress === address);
        return client || { name: address, ipAddress: address, secret: this.config.sharedSecret, unknown: true };
    }

    async processPacket(socket, rawPacket, parsedHeader) {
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
        if (packet.sequence % 2 === 0) throw new Error('客户端请求的序列号必须为奇数');
        if (packet.type === HWTACACS_PACKET_TYPES.AUTHENTICATION) this.handleAuthentication(socket, packet, client);
        else if (packet.type === HWTACACS_PACKET_TYPES.AUTHORIZATION) this.handleAuthorization(socket, packet, client);
        else this.handleAccounting(socket, packet, client);
    }

    authKey(socket, sessionId) {
        return `${socket._hwtacacsId}:${sessionId}`;
    }

    handleAuthentication(socket, packet, client) {
        const key = this.authKey(socket, packet.sessionId);
        if (packet.sequence === 1) {
            const request = T.parseAuthenticationStart(packet.body);
            const state = { ...request, username: request.user, stage: 'start' };
            this.authStates.set(key, state);
            if (!state.username) {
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
        const request = T.parseAuthenticationContinue(packet.body);
        if (request.flags & 0x01) {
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
                0x01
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
        if (user && data.length >= 17) {
            const identifier = data.subarray(0, 1);
            const challenge = data.subarray(1, data.length - 16);
            const response = data.subarray(data.length - 16);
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
        const body = T.buildAuthenticationReply(responseStatus, message, data, replyFlags);
        this.sendReply(socket, packet, client.secret, body);
        this.addRecord(socket, packet, request, status, message, T.authStatusName(responseStatus));
    }

    commandFromArgs(args) {
        const command = args.find(arg => arg.startsWith('cmd='))?.slice(4) || '';
        const commandArgs = args
            .filter(arg => arg.startsWith('cmd-arg='))
            .map(arg => arg.slice(8))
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
        const passed = this.commandAllowed(user, command);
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
        const flagName = accountingFlagName(request.flags);
        const sessionKey = this.sessionKey(request, packet, socket);
        const now = formatTime();
        if (request.flags & HWTACACS_ACCT_FLAGS.STOP) {
            this.sessions.delete(sessionKey);
        } else {
            const existing = this.sessions.get(sessionKey) || { key: sessionKey, startedAt: now };
            this.sessions.set(sessionKey, {
                ...existing,
                userName: request.user,
                clientAddress: normalizeAddress(socket.remoteAddress),
                clientPort: socket.remotePort,
                remoteAddress: request.remoteAddress,
                port: request.port,
                service: request.arguments.find(arg => arg.startsWith('service='))?.slice(8) || '',
                command: this.commandFromArgs(request.arguments),
                taskId: request.arguments.find(arg => arg.startsWith('task_id='))?.slice(8) || '',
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
        const taskId = request.arguments.find(arg => arg.startsWith('task_id='))?.slice(8);
        return taskId
            ? `${normalizeAddress(socket.remoteAddress)}:${taskId}`
            : `${normalizeAddress(socket.remoteAddress)}:${request.user}:${request.port || packet.sessionId}`;
    }

    sendReply(socket, requestPacket, secret, body) {
        const response = T.buildPacket(
            {
                version: requestPacket.version,
                type: requestPacket.type,
                sequence: (requestPacket.sequence + 1) & 0xff,
                flags: requestPacket.flags,
                sessionId: requestPacket.sessionId
            },
            body,
            secret
        );
        socket.write(response);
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
