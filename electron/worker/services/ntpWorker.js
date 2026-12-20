const dgram = require('dgram');
const logger = require('../../log/logger');
const WorkerMessageHandler = require('../core/workerMessageHandler');
const NtpConst = require('../../const/ntpConst');

const NTP_PACKET_BYTES = 48;
const NTP_OFFSET = {
    CONTROL: 0,
    STRATUM: 1,
    POLL: 2,
    PRECISION: 3,
    ROOT_DELAY: 4,
    ROOT_DISPERSION: 8,
    REFERENCE_ID: 12,
    REFERENCE_TIME: 16,
    ORIGINATE_TIME: 24,
    RECEIVE_TIME: 32,
    TRANSMIT_TIME: 40
};
const LEAP_SHIFT = 6;
const LEAP_NORMAL = 0;
const VERSION_SHIFT = 3;
const VERSION_MASK = 0x07;
const MODE_MASK = 0x07;
const FIRST_VERSION = 1;
const CURRENT_VERSION = 4;
const MAX_STRATUM = 15;
const REFERENCE_ID_BYTES = 4;
const TIMESTAMP_BYTES = 8;
const FRACTION_OFFSET = 4;
const MS_PER_SECOND = 1000;
const MAX_SHORT_VALUE = 0xffffffff;
const MAX_PORT = 65535;
const NTP_EPOCH_OFFSET_MS = 2208988800000;
const NTP_FRACTION_SCALE = 0x100000000;
const NTP_SHORT_SCALE = 0x10000;

function writeTimestamp(buffer, offset, ms) {
    const ntpMs = ms + NTP_EPOCH_OFFSET_MS;
    const seconds = Math.floor(ntpMs / MS_PER_SECOND);
    const remainderMs = ntpMs - seconds * MS_PER_SECOND;
    const fraction = Math.floor((remainderMs / MS_PER_SECOND) * NTP_FRACTION_SCALE);

    buffer.writeUInt32BE(seconds >>> 0, offset);
    buffer.writeUInt32BE(fraction >>> 0, offset + FRACTION_OFFSET);
}

function readTimestamp(buffer, offset) {
    if (!buffer || buffer.length < offset + TIMESTAMP_BYTES) {
        return null;
    }

    const seconds = buffer.readUInt32BE(offset);
    const fraction = buffer.readUInt32BE(offset + FRACTION_OFFSET);
    if (seconds === 0 && fraction === 0) {
        return null;
    }

    const ms =
        seconds * MS_PER_SECOND - NTP_EPOCH_OFFSET_MS + Math.round((fraction / NTP_FRACTION_SCALE) * MS_PER_SECOND);
    return ms;
}

function writeShortFormat(buffer, offset, ms) {
    const safeMs = Math.max(0, Number(ms) || 0);
    const value = Math.min(MAX_SHORT_VALUE, Math.round((safeMs / MS_PER_SECOND) * NTP_SHORT_SCALE));
    buffer.writeUInt32BE(value >>> 0, offset);
}

function formatTime(ms) {
    if (ms === null || ms === undefined || Number.isNaN(ms)) {
        return '-';
    }
    return new Date(ms).toISOString();
}

function sanitizeReferenceId(referenceId) {
    const source = String(referenceId || NtpConst.DEFAULT_NTP_CONFIG.referenceId).slice(0, REFERENCE_ID_BYTES);
    const buffer = Buffer.alloc(REFERENCE_ID_BYTES, 0);
    buffer.write(source, 0, 'ascii');
    return buffer;
}

function modeName(mode) {
    const names = {
        [NtpConst.NTP_MODES.RESERVED]: 'Reserved',
        [NtpConst.NTP_MODES.SYMMETRIC_ACTIVE]: 'Sym Active',
        [NtpConst.NTP_MODES.SYMMETRIC_PASSIVE]: 'Sym Passive',
        [NtpConst.NTP_MODES.CLIENT]: 'Client',
        [NtpConst.NTP_MODES.SERVER]: 'Server',
        [NtpConst.NTP_MODES.BROADCAST]: 'Broadcast',
        [NtpConst.NTP_MODES.CONTROL]: 'Control',
        [NtpConst.NTP_MODES.PRIVATE]: 'Private'
    };
    return names[mode] || `Mode-${mode}`;
}

function buildStartErrorMessage(error, port) {
    let hint = '';
    if (error.code === 'EACCES' || error.code === 'EPERM') {
        hint = `（绑定 UDP ${port} 端口需要管理员/root 权限）`;
    } else if (error.code === 'EADDRINUSE') {
        hint = `（UDP ${port} 端口已被占用，可修改监听端口后重试）`;
    }
    return 'NTP服务器启动失败: ' + error.message + hint;
}

class NtpWorker {
    constructor() {
        this.server = null;
        this.ipv6Server = null;
        this.ntpConfig = null;
        this.requestHistory = [];
        this.requestCounter = 0;
        this.historyLimit = NtpConst.DEFAULT_NTP_SETTINGS.maxHistory;

        this.messageHandler = new WorkerMessageHandler();
        this.messageHandler.init();
        this.messageHandler.registerHandler(NtpConst.NTP_REQ_TYPES.START_NTP, this.startNtp.bind(this));
        this.messageHandler.registerHandler(NtpConst.NTP_REQ_TYPES.STOP_NTP, this.stopNtp.bind(this));
        this.messageHandler.registerHandler(NtpConst.NTP_REQ_TYPES.GET_REQUEST_LIST, this.getRequestList.bind(this));
        this.messageHandler.registerHandler(
            NtpConst.NTP_REQ_TYPES.CLEAR_REQUEST_HISTORY,
            this.clearRequestHistory.bind(this)
        );
    }

    validateConfig(config) {
        const port = Number(config.port);
        const stratum = Number(config.stratum);
        const timeOffsetMs = Number(config.timeOffsetMs);
        const rootDelayMs = Number(config.rootDelayMs);
        const rootDispersionMs = Number(config.rootDispersionMs);
        const referenceId = String(config.referenceId || '').trim();

        if (!Number.isInteger(port) || port < 1 || port > MAX_PORT) {
            throw new Error('监听端口范围应为 1-65535');
        }
        if (!Number.isInteger(stratum) || stratum < 1 || stratum > MAX_STRATUM) {
            throw new Error('Stratum 范围应为 1-15');
        }
        if (!Number.isFinite(timeOffsetMs)) {
            throw new Error('时间偏移必须为有效数字');
        }
        if (!Number.isFinite(rootDelayMs) || rootDelayMs < 0) {
            throw new Error('Root Delay 不能小于 0');
        }
        if (!Number.isFinite(rootDispersionMs) || rootDispersionMs < 0) {
            throw new Error('Root Dispersion 不能小于 0');
        }
        if (!/^[\x20-\x7e]{1,4}$/.test(referenceId)) {
            throw new Error('Reference ID 需为 1-4 位 ASCII 字符');
        }
    }

    async startNtp(messageId, config) {
        try {
            const mergedConfig = {
                ...NtpConst.DEFAULT_NTP_CONFIG,
                ...config
            };
            this.ntpConfig = mergedConfig;
            if (this.ntpConfig.logLevel) {
                logger.setLevel(this.ntpConfig.logLevel);
                logger.info(`Worker log level set to: ${this.ntpConfig.logLevel}`);
            }
            this.validateConfig(mergedConfig);
            this.requestHistory = [];
            this.requestCounter = 0;

            await this.startUdp4Server();
            await this.tryStartUdp6Server();

            const data = {
                port: this.ntpConfig.port,
                stratum: this.ntpConfig.stratum,
                referenceId: this.ntpConfig.referenceId,
                timeOffsetMs: this.ntpConfig.timeOffsetMs,
                requestCount: this.requestHistory.length
            };

            this.messageHandler.sendSuccessResponse(
                messageId,
                data,
                `NTP服务器启动成功，监听端口 ${this.ntpConfig.port}`
            );
            this.messageHandler.sendEvent(NtpConst.NTP_EVT_TYPES.NTP_EVT, {
                type: NtpConst.NTP_SUB_EVT_TYPES.SERVER_STATUS,
                data: {
                    status: 'running',
                    ...data
                }
            });
        } catch (error) {
            await this.closeSockets();
            logger.error('启动NTP服务器失败:', error);
            this.messageHandler.sendErrorResponse(messageId, buildStartErrorMessage(error, this.ntpConfig.port));
        }
    }

    startUdp4Server() {
        return new Promise((resolve, reject) => {
            this.server = dgram.createSocket({ type: 'udp4', reuseAddr: true });
            let listening = false;

            this.server.on('message', (msg, rinfo) => {
                this.handleNtpMessage(msg, rinfo, 'IPv4');
            });

            this.server.once('error', err => {
                if (!listening) {
                    reject(err);
                    return;
                }
                logger.error('NTP IPv4 服务器错误:', err);
            });

            this.server.once('listening', () => {
                listening = true;
                const address = this.server.address();
                logger.info(`NTP IPv4服务器监听: ${address.address}:${address.port}`);
                resolve();
            });

            this.server.bind(this.ntpConfig.port, '0.0.0.0');
        });
    }

    async tryStartUdp6Server() {
        try {
            await new Promise((resolve, reject) => {
                this.ipv6Server = dgram.createSocket({ type: 'udp6', reuseAddr: true });
                let listening = false;

                this.ipv6Server.on('message', (msg, rinfo) => {
                    this.handleNtpMessage(msg, rinfo, 'IPv6');
                });

                this.ipv6Server.once('error', err => {
                    if (!listening) {
                        reject(err);
                        return;
                    }
                    logger.error('NTP IPv6 服务器错误:', err);
                });

                this.ipv6Server.once('listening', () => {
                    listening = true;
                    const address = this.ipv6Server.address();
                    logger.info(`NTP IPv6服务器监听: ${address.address}:${address.port}`);
                    resolve();
                });

                this.ipv6Server.bind(this.ntpConfig.port, '::');
            });
        } catch (error) {
            if (this.ipv6Server) {
                this.ipv6Server.close();
                this.ipv6Server = null;
            }
            logger.warn(`NTP IPv6服务器未启动: ${error.message}`);
        }
    }

    handleNtpMessage(message, rinfo, ipVersion) {
        const requestReceivedAt = Date.now();
        const serverClockAtReceive = requestReceivedAt + this.ntpConfig.timeOffsetMs;

        try {
            if (message.length < NTP_PACKET_BYTES) {
                this.recordRequest({
                    timestamp: formatTime(requestReceivedAt),
                    clientAddress: rinfo.address,
                    clientPort: rinfo.port,
                    ipVersion,
                    version: '-',
                    mode: '-',
                    modeName: '-',
                    status: 'error',
                    message: `报文长度不足 ${NTP_PACKET_BYTES} 字节: ${message.length}`,
                    originateTime: '-',
                    receiveTime: '-',
                    transmitTime: '-',
                    clientTransmitTime: '-',
                    packetLength: message.length
                });
                return;
            }

            const firstByte = message.readUInt8(NTP_OFFSET.CONTROL);
            const leapIndicator = firstByte >> LEAP_SHIFT;
            const version = (firstByte >> VERSION_SHIFT) & VERSION_MASK;
            const mode = firstByte & MODE_MASK;
            const clientTransmitMs = readTimestamp(message, NTP_OFFSET.TRANSMIT_TIME);

            if (mode !== NtpConst.NTP_MODES.CLIENT) {
                this.recordRequest({
                    timestamp: formatTime(requestReceivedAt),
                    clientAddress: rinfo.address,
                    clientPort: rinfo.port,
                    ipVersion,
                    version,
                    mode,
                    modeName: modeName(mode),
                    status: 'ignored',
                    message: '仅响应 Client 模式请求',
                    originateTime: '-',
                    receiveTime: '-',
                    transmitTime: '-',
                    clientTransmitTime: formatTime(clientTransmitMs),
                    packetLength: message.length,
                    leapIndicator
                });
                return;
            }

            const responseVersion = version >= FIRST_VERSION && version <= CURRENT_VERSION ? version : CURRENT_VERSION;
            const response = Buffer.alloc(NTP_PACKET_BYTES, 0);
            response.writeUInt8(
                (LEAP_NORMAL << LEAP_SHIFT) | (responseVersion << VERSION_SHIFT) | NtpConst.NTP_MODES.SERVER,
                NTP_OFFSET.CONTROL
            );
            response.writeUInt8(Number(this.ntpConfig.stratum), NTP_OFFSET.STRATUM);
            response.writeUInt8(message.readUInt8(NTP_OFFSET.POLL), NTP_OFFSET.POLL);
            response.writeInt8(NtpConst.DEFAULT_NTP_SETTINGS.precision, NTP_OFFSET.PRECISION);
            writeShortFormat(response, NTP_OFFSET.ROOT_DELAY, this.ntpConfig.rootDelayMs);
            writeShortFormat(response, NTP_OFFSET.ROOT_DISPERSION, this.ntpConfig.rootDispersionMs);
            sanitizeReferenceId(this.ntpConfig.referenceId).copy(response, NTP_OFFSET.REFERENCE_ID);
            writeTimestamp(response, NTP_OFFSET.REFERENCE_TIME, serverClockAtReceive);
            message.copy(response, NTP_OFFSET.ORIGINATE_TIME, NTP_OFFSET.TRANSMIT_TIME, NTP_PACKET_BYTES);
            writeTimestamp(response, NTP_OFFSET.RECEIVE_TIME, serverClockAtReceive);

            const responseSocket = ipVersion === 'IPv6' && this.ipv6Server ? this.ipv6Server : this.server;
            const transmitAt = Date.now() + this.ntpConfig.timeOffsetMs;
            writeTimestamp(response, NTP_OFFSET.TRANSMIT_TIME, transmitAt);

            responseSocket.send(response, 0, response.length, rinfo.port, rinfo.address, err => {
                if (err) {
                    logger.error(`NTP响应发送失败 ${rinfo.address}:${rinfo.port}: ${err.message}`);
                    this.recordRequest({
                        timestamp: formatTime(requestReceivedAt),
                        clientAddress: rinfo.address,
                        clientPort: rinfo.port,
                        ipVersion,
                        version: responseVersion,
                        mode,
                        modeName: modeName(mode),
                        status: 'error',
                        message: '响应发送失败: ' + err.message,
                        originateTime: formatTime(clientTransmitMs),
                        receiveTime: formatTime(serverClockAtReceive),
                        transmitTime: formatTime(transmitAt),
                        clientTransmitTime: formatTime(clientTransmitMs),
                        packetLength: message.length,
                        leapIndicator
                    });
                    return;
                }

                logger.info(`NTP已响应 ${rinfo.address}:${rinfo.port} version=${responseVersion} mode=${mode}`);
                this.recordRequest({
                    timestamp: formatTime(requestReceivedAt),
                    clientAddress: rinfo.address,
                    clientPort: rinfo.port,
                    ipVersion,
                    version: responseVersion,
                    mode,
                    modeName: modeName(mode),
                    status: 'replied',
                    message: '已成功响应客户端请求',
                    originateTime: formatTime(clientTransmitMs),
                    receiveTime: formatTime(serverClockAtReceive),
                    transmitTime: formatTime(transmitAt),
                    clientTransmitTime: formatTime(clientTransmitMs),
                    packetLength: message.length,
                    leapIndicator
                });
            });
        } catch (error) {
            logger.error('处理NTP请求失败:', error);
            this.recordRequest({
                timestamp: formatTime(requestReceivedAt),
                clientAddress: rinfo.address,
                clientPort: rinfo.port,
                ipVersion,
                version: '-',
                mode: '-',
                modeName: '-',
                status: 'error',
                message: '处理失败: ' + error.message,
                originateTime: '-',
                receiveTime: '-',
                transmitTime: '-',
                clientTransmitTime: '-',
                packetLength: message.length
            });
        }
    }

    recordRequest(entry) {
        const record = {
            id: ++this.requestCounter,
            ...entry
        };
        this.requestHistory.unshift(record);
        if (this.requestHistory.length > this.historyLimit) {
            this.requestHistory.length = this.historyLimit;
        }

        this.messageHandler.sendEvent(NtpConst.NTP_EVT_TYPES.NTP_EVT, {
            type: NtpConst.NTP_SUB_EVT_TYPES.REQUEST_RECEIVED,
            data: record,
            stats: {
                requestCount: this.requestHistory.length,
                lastRequestAt: record.timestamp,
                lastClient: `${record.clientAddress}:${record.clientPort}`
            }
        });
    }

    getRequestList(messageId) {
        this.messageHandler.sendSuccessResponse(messageId, this.requestHistory, '获取NTP请求日志成功');
    }

    clearRequestHistory(messageId) {
        this.requestHistory = [];
        this.messageHandler.sendSuccessResponse(messageId, null, 'NTP请求日志已清空');
        this.messageHandler.sendEvent(NtpConst.NTP_EVT_TYPES.NTP_EVT, {
            type: NtpConst.NTP_SUB_EVT_TYPES.HISTORY_CLEARED,
            data: null,
            stats: {
                requestCount: 0,
                lastRequestAt: '-',
                lastClient: '-'
            }
        });
    }

    async stopNtp(messageId) {
        await this.closeSockets();
        this.requestHistory = [];
        this.messageHandler.sendEvent(NtpConst.NTP_EVT_TYPES.NTP_EVT, {
            type: NtpConst.NTP_SUB_EVT_TYPES.SERVER_STATUS,
            data: {
                status: 'stopped',
                port: this.ntpConfig ? this.ntpConfig.port : NtpConst.DEFAULT_NTP_CONFIG.port,
                stratum: this.ntpConfig ? this.ntpConfig.stratum : NtpConst.DEFAULT_NTP_CONFIG.stratum,
                referenceId: this.ntpConfig ? this.ntpConfig.referenceId : NtpConst.DEFAULT_NTP_CONFIG.referenceId,
                timeOffsetMs: this.ntpConfig ? this.ntpConfig.timeOffsetMs : NtpConst.DEFAULT_NTP_CONFIG.timeOffsetMs,
                requestCount: 0
            }
        });
        this.ntpConfig = null;
        this.messageHandler.sendSuccessResponse(messageId, null, 'NTP服务器已停止');
    }

    async closeSockets() {
        const closeTasks = [];
        if (this.server) {
            closeTasks.push(
                new Promise(resolve => {
                    this.server.close(() => resolve());
                })
            );
            this.server = null;
        }
        if (this.ipv6Server) {
            closeTasks.push(
                new Promise(resolve => {
                    this.ipv6Server.close(() => resolve());
                })
            );
            this.ipv6Server = null;
        }
        await Promise.all(closeTasks);
    }
}

new NtpWorker();
