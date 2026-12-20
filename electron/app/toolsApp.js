const crypto = require('crypto');
const http = require('http');
const https = require('https');
const { successResponse, errorResponse } = require('../utils/responseUtils');
const logger = require('../log/logger');
const { resolveWorkerPath } = require('../worker/core/workerPathResolver');
const WorkerWithPromise = require('../worker/core/workerWithPromise');
const { DEFAULT_TOOLS_SETTINGS } = require('../const/toolsConst');
const { createHashCompat, createHmacCompat } = require('../utils/hashUtils');
const EventDispatcher = require('../utils/eventDispatcher');
const { TcpClientManager } = require('../utils/tcpClientManager');
const { UdpClientManager } = require('../utils/udpClientManager');

const { IP_PROTOCOL, IPV4_HEADER_LEN, IPV6_HEADER_LEN } = require('../pktParser/ipPacketParser');

const HTTP_LIMITS = {
    connections: 100,
    id: 128,
    name: 80,
    url: 2048,
    headers: 100,
    headerName: 256,
    headerValue: 4096,
    body: 1024 * 1024
};
const HTTP_TIMEOUT_MS = { min: 1000, max: 600000, default: 15000 };
const ASCII_LAST_CONTROL = 0x1f;
const ASCII_DELETE = 0x7f;
const IP_VERSION_SHIFT = 4;
const IP_HEADER_WORD_BYTES = 4;
const IPV4_IHL_MASK = 0x0f;
const IPV4 = { VERSION: 4, TOTAL_LENGTH: 2, PROTOCOL: 9, SOURCE: 12, DESTINATION: 16 };
const IPV6 = { VERSION: 6, PAYLOAD_LENGTH: 4, NEXT_HEADER: 6, SOURCE: 8, DESTINATION: 24 };
const IPV4_PSEUDO = { DESTINATION: 4, PROTOCOL: 9, LENGTH: 10, BYTES: 12 };
const IPV6_PSEUDO = { DESTINATION: 16, LENGTH: 32, NEXT_HEADER: 39, BYTES: 40 };
const IPV6_EXTENSION = {
    HOP_BY_HOP: 0,
    ROUTING: 43,
    FRAGMENT: 44,
    AUTHENTICATION: 51,
    DESTINATION: 60,
    MOBILITY: 135,
    HIP: 139,
    SHIM6: 140
};
const EXTENSION_HEADERS = new Set(Object.values(IPV6_EXTENSION));
const EXTENSION_PREFIX_BYTES = 2;
const FRAGMENT_HEADER_BYTES = 8;
const EXTENSION_LENGTH_UNIT = 8;
const TCP_HEADER = {
    SOURCE_PORT: 0,
    DESTINATION_PORT: 2,
    SEQUENCE: 4,
    ACK: 8,
    DATA_OFFSET: 12,
    CHECKSUM: 16,
    MIN_BYTES: 20
};
const TCP_DATA_OFFSET_SHIFT = 4;
const TCP_OPTION = { END: 0, NOP: 1, AUTHENTICATION: 29 };
const TCP_OPTION_HEADER_BYTES = 2;
const TCP_AO_HEADER_BYTES = 4; // Kind, length, KeyID, RNextKeyID
const TCP_AO_DEFAULT_MAC_BYTES = 12;
const TCP_AO_KDF_COUNTER = 1;
const TCP_AO_KDF_LENGTH_BYTES = 2;
const TCP_AO_CONTEXT_BYTES = 12; // Two ports and two initial sequence numbers, after the address pair
const AES_BLOCK_BYTES = 16;
const AES_CMAC_MSB = 0x80;
const MAX_ISN = 0xffffffff;

function httpTimeoutMs(value) {
    return Number.isInteger(value) && value >= HTTP_TIMEOUT_MS.min && value <= HTTP_TIMEOUT_MS.max
        ? value
        : HTTP_TIMEOUT_MS.default;
}

function tcpHeaderLength(segment) {
    return (segment[TCP_HEADER.DATA_OFFSET] >> TCP_DATA_OFFSET_SHIFT) * IP_HEADER_WORD_BYTES;
}

function* tcpAoOptions(segment) {
    const end = Math.min(tcpHeaderLength(segment), segment.length);
    for (let offset = TCP_HEADER.MIN_BYTES; offset < end; ) {
        const kind = segment[offset];
        if (kind === TCP_OPTION.END) break;
        if (kind === TCP_OPTION.NOP) {
            offset++;
            continue;
        }
        if (offset + TCP_OPTION_HEADER_BYTES > end) break;
        const length = segment[offset + 1];
        if (length < TCP_OPTION_HEADER_BYTES || offset + length > end) break;
        if (kind === TCP_OPTION.AUTHENTICATION) yield { offset, length };
        offset += length;
    }
}

class ToolsApp {
    constructor(ipc, store) {
        this.stringGeneratorConfigFileKey = 'string-generator';
        this.packetParserConfigFileKey = 'packet-parser';
        this.tcpAoMacStateKey = 'tcp-ao-mac';
        this.httpApiTesterConfigFileKey = 'http-api-tester';

        // TCP 工具：连接管理器与事件推送
        this.tcpEventDispatcher = new EventDispatcher();
        this.tcpClientManager = new TcpClientManager((eventType, data) => {
            this.tcpEventDispatcher.emit(eventType, data);
        });

        // UDP 工具：收发管理器与事件推送
        this.udpEventDispatcher = new EventDispatcher();
        this.udpClientManager = new UdpClientManager((eventType, data) => {
            this.udpEventDispatcher.emit(eventType, data);
        });

        this.registerHandlers(ipc);
        this.store = store;

        this.maxMessageHistory = DEFAULT_TOOLS_SETTINGS.packetParser.maxMessageHistory;
        this.maxStringHistory = DEFAULT_TOOLS_SETTINGS.stringGenerator.maxStringHistory;
    }

    registerHandlers(ipc) {
        // 字符串生成器
        ipc.handle('tools:generateString', async (event, templateData) =>
            this.handleGenerateString(event, templateData)
        );
        ipc.handle('tools:getGenerateStringHistory', async () => this.handleGetGenerateStringHistory());
        ipc.handle('tools:clearGenerateStringHistory', async () => this.handleClearGenerateStringHistory());

        // 报文解析器
        ipc.handle('tools:parsePacket', async (event, packetData) => this.handleParsePacket(event, packetData));
        ipc.handle('tools:parsePacketNoSaveHistory', async (event, packetData) =>
            this.handleParsePacketNoSaveHistory(event, packetData)
        );
        ipc.handle('tools:getPacketParserHistory', async () => this.handleGetPacketParserHistory());
        ipc.handle('tools:clearPacketParserHistory', async () => this.handleClearPacketParserHistory());

        // TCP-AO MAC 计算器
        ipc.handle('tools:calculateTcpAoMac', async (event, data) => this.handleCalculateTcpAoMac(event, data));
        ipc.handle('tools:saveTcpAoMacState', async (_event, state) => this.handleSaveTcpAoMacState(state));
        ipc.handle('tools:getTcpAoMacState', async () => this.handleGetTcpAoMacState());

        // HTTP API 测试
        ipc.handle('tools:sendHttpApiRequest', async (_event, requestConfig) =>
            this.handleSendHttpApiRequest(requestConfig)
        );
        ipc.handle('tools:getHttpApiConnections', async () => this.handleGetHttpApiConnections());
        ipc.handle('tools:saveHttpApiConnections', async (_event, connections) =>
            this.handleSaveHttpApiConnections(connections)
        );
        ipc.handle('tools:resetHttpApiConnections', async () => this.handleResetHttpApiConnections());

        // TCP 报文工具
        ipc.handle('tools:tcpConnect', async (event, options) => this.handleTcpConnect(event, options));
        ipc.handle('tools:tcpSend', async (_event, payload) => this.handleTcpSend(payload));
        ipc.handle('tools:tcpClose', async (_event, payload) => this.handleTcpClose(payload));

        // UDP 报文工具
        ipc.handle('tools:udpOpen', async (event, options) => this.handleUdpOpen(event, options));
        ipc.handle('tools:udpSend', async (_event, payload) => this.handleUdpSend(payload));
        ipc.handle('tools:udpClose', async (_event, payload) => this.handleUdpClose(payload));
    }

    handleTcpConnect(event, options) {
        try {
            this.tcpEventDispatcher.setWebContents(event.sender);
            const result = this.tcpClientManager.connect(options || {});
            return successResponse(result, 'TCP连接已发起');
        } catch (error) {
            logger.error('TCP连接失败:', error.message);
            return errorResponse(error.message);
        }
    }

    handleTcpSend(payload = {}) {
        try {
            const result = this.tcpClientManager.send(payload.id, payload);
            return successResponse(result, 'TCP报文已发送');
        } catch (error) {
            logger.error('TCP报文发送失败:', error.message);
            return errorResponse(error.message);
        }
    }

    handleTcpClose(payload = {}) {
        try {
            const result = this.tcpClientManager.close(payload.id);
            return successResponse(result, 'TCP连接已关闭');
        } catch (error) {
            logger.error('TCP连接关闭失败:', error.message);
            return errorResponse(error.message);
        }
    }

    handleUdpOpen(event, options) {
        try {
            this.udpEventDispatcher.setWebContents(event.sender);
            const result = this.udpClientManager.open(options || {});
            return successResponse(result, 'UDP socket已打开');
        } catch (error) {
            logger.error('UDP打开失败:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleUdpSend(payload = {}) {
        try {
            const result = await this.udpClientManager.send(payload.id, payload);
            return successResponse(result, 'UDP报文已发送');
        } catch (error) {
            logger.error('UDP报文发送失败:', error.message);
            return errorResponse(error.message);
        }
    }

    handleUdpClose(payload = {}) {
        try {
            const result = this.udpClientManager.close(payload.id);
            return successResponse(result, 'UDP socket已关闭');
        } catch (error) {
            logger.error('UDP socket关闭失败:', error.message);
            return errorResponse(error.message);
        }
    }

    cloneJson(value) {
        return JSON.parse(JSON.stringify(value));
    }

    makeHttpApiConnectionId(prefix = 'http-api') {
        if (typeof crypto.randomUUID === 'function') {
            return `${prefix}-${crypto.randomUUID()}`;
        }
        return `${prefix}-${Date.now()}-${Math.random().toString(16).slice(2)}`;
    }

    jsonBody(value) {
        return JSON.stringify(value, null, 4);
    }

    createDefaultHttpApiConnections() {
        return this.cloneJson(require('../../shared/httpApiConnections.json'));
    }

    normalizeHeaderRows(headers) {
        if (!Array.isArray(headers)) {
            return [];
        }

        return headers
            .slice(0, HTTP_LIMITS.headers)
            .map(header => ({
                enabled: header.enabled !== false,
                key: String(header.key || '')
                    .trim()
                    .slice(0, HTTP_LIMITS.headerName),
                value: String(header.value || '').slice(0, HTTP_LIMITS.headerValue)
            }))
            .filter(header => header.key || header.value);
    }

    hasControlChars(value) {
        const text = String(value || '');
        for (let i = 0; i < text.length; i++) {
            const code = text.charCodeAt(i);
            if (code <= ASCII_LAST_CONTROL || code === ASCII_DELETE) {
                return true;
            }
        }
        return false;
    }

    normalizeHttpApiConnections(connections) {
        if (!Array.isArray(connections)) {
            throw new Error('API连接信息必须是数组');
        }
        if (connections.length > HTTP_LIMITS.connections) {
            throw new Error('API连接信息最多保存100条');
        }

        const methods = new Set(['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS']);
        return connections.map((connection, index) => {
            const method = String(connection.method || 'GET').toUpperCase();
            const body =
                typeof connection.body === 'string'
                    ? connection.body
                    : connection.body === undefined || connection.body === null
                      ? ''
                      : this.jsonBody(connection.body);
            const timeout = Number(connection.timeout);

            return {
                id: String(connection.id || this.makeHttpApiConnectionId()).slice(0, HTTP_LIMITS.id),
                name: String(connection.name || `API ${index + 1}`)
                    .trim()
                    .slice(0, HTTP_LIMITS.name),
                method: methods.has(method) ? method : 'GET',
                url: String(connection.url || '')
                    .trim()
                    .slice(0, HTTP_LIMITS.url),
                headers: this.normalizeHeaderRows(connection.headers),
                body: body.slice(0, HTTP_LIMITS.body),
                timeout: httpTimeoutMs(timeout)
            };
        });
    }

    buildRequestHeaders(headers) {
        const requestHeaders = {};
        for (const header of this.normalizeHeaderRows(headers)) {
            if (!header.enabled || !header.key) {
                continue;
            }
            if (this.hasControlChars(header.key) || this.hasControlChars(header.value)) {
                throw new Error(`请求头包含非法控制字符: ${header.key}`);
            }
            requestHeaders[header.key] = header.value;
        }
        return requestHeaders;
    }

    async handleGetHttpApiConnections() {
        try {
            const savedConnections = this.store.get(this.httpApiTesterConfigFileKey);
            const connections = Array.isArray(savedConnections)
                ? this.normalizeHttpApiConnections(savedConnections)
                : this.createDefaultHttpApiConnections();
            return successResponse(this.cloneJson(connections), '获取HTTP API连接信息成功');
        } catch (error) {
            logger.error('获取HTTP API连接信息失败:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleSaveHttpApiConnections(connections) {
        try {
            const normalizedConnections = this.normalizeHttpApiConnections(connections);
            this.store.set(this.httpApiTesterConfigFileKey, normalizedConnections);
            return successResponse(this.cloneJson(normalizedConnections), '保存HTTP API连接信息成功');
        } catch (error) {
            logger.error('保存HTTP API连接信息失败:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleResetHttpApiConnections() {
        try {
            const defaults = this.createDefaultHttpApiConnections();
            this.store.set(this.httpApiTesterConfigFileKey, defaults);
            return successResponse(this.cloneJson(defaults), '重置HTTP API连接信息成功');
        } catch (error) {
            logger.error('重置HTTP API连接信息失败:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleSendHttpApiRequest(requestConfig) {
        try {
            const method = String(requestConfig.method || 'GET').toUpperCase();
            const allowedMethods = new Set(['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS']);
            if (!allowedMethods.has(method)) {
                throw new Error(`不支持的HTTP方法: ${method}`);
            }

            const targetUrl = new URL(String(requestConfig.url || '').trim());
            if (targetUrl.protocol !== 'http:' && targetUrl.protocol !== 'https:') {
                throw new Error('仅支持HTTP和HTTPS协议');
            }

            const timeout = Number(requestConfig.timeout);
            const timeoutMs = httpTimeoutMs(timeout);
            const requestBody = method === 'GET' || method === 'HEAD' ? '' : String(requestConfig.body || '');
            const headers = this.buildRequestHeaders(requestConfig.headers);
            if (requestBody && !Object.keys(headers).some(key => key.toLowerCase() === 'content-length')) {
                headers['Content-Length'] = Buffer.byteLength(requestBody);
            }

            const startedAt = Date.now();
            const client = targetUrl.protocol === 'https:' ? https : http;
            const requestOptions = {
                protocol: targetUrl.protocol,
                hostname: targetUrl.hostname,
                port: targetUrl.port,
                method,
                path: `${targetUrl.pathname}${targetUrl.search}`,
                headers
            };

            if (targetUrl.protocol === 'https:') {
                requestOptions.rejectUnauthorized = requestConfig.rejectUnauthorized !== false;
            }

            const result = await new Promise((resolve, reject) => {
                const req = client.request(requestOptions, res => {
                    const chunks = [];
                    let sizeBytes = 0;

                    res.on('data', chunk => {
                        chunks.push(chunk);
                        sizeBytes += chunk.length;
                    });

                    res.on('end', () => {
                        const responseBuffer = Buffer.concat(chunks);
                        resolve({
                            statusCode: res.statusCode,
                            statusMessage: res.statusMessage,
                            headers: res.headers,
                            body: responseBuffer.toString('utf8'),
                            durationMs: Date.now() - startedAt,
                            sizeBytes,
                            method,
                            url: targetUrl.toString()
                        });
                    });
                });

                req.on('error', reject);
                req.setTimeout(timeoutMs, () => {
                    req.destroy(new Error(`请求超时（${timeoutMs}ms）`));
                });

                if (requestBody) {
                    req.write(requestBody);
                }
                req.end();
            });

            return successResponse(result, 'HTTP API请求完成');
        } catch (error) {
            logger.error('HTTP API请求失败:', error.message);
            return errorResponse(error.message);
        }
    }

    async handleGetGenerateStringHistory() {
        const config = this.store.get(this.stringGeneratorConfigFileKey);
        if (!config) {
            return successResponse([], '获取字符串生成历史记录成功');
        }
        return successResponse(config, '获取字符串生成历史记录成功');
    }

    async handleClearGenerateStringHistory() {
        this.store.set(this.stringGeneratorConfigFileKey, []);
        return successResponse(null, '清空字符串生成历史记录成功');
    }

    async handleGenerateString(event, templateData) {
        logger.info(`${JSON.stringify(templateData)}`);

        try {
            const workerPath = resolveWorkerPath('tools/stringGeneratorWorker.js');

            const workerFactory = new WorkerWithPromise(workerPath);
            const result = await workerFactory.runWorkerWithPromise(workerPath, templateData);

            this.saveGenerateStringToHistory(templateData);

            logger.info('Worker处理结果:', result);
            return successResponse(result, 'Worker处理成功');
        } catch (err) {
            logger.error('Worker处理错误:', err.message);
            return errorResponse(err.message);
        }
    }

    async saveGenerateStringToHistory(result) {
        let config = this.store.get(this.stringGeneratorConfigFileKey);
        if (!config) {
            config = [];
        }

        let isExist = false;
        config.forEach(element => {
            if (
                element.template === result.template &&
                element.placeholder === result.placeholder &&
                element.start === result.start &&
                element.end === result.end
            ) {
                isExist = true;
            }
        });

        if (isExist) {
            return;
        }

        if (config.length >= this.maxStringHistory) {
            config.splice(0, 1);
        }

        config.push(result);
        this.store.set(this.stringGeneratorConfigFileKey, config);
    }

    async saveToHistory(data) {
        let config = this.store.get(this.packetParserConfigFileKey);
        if (!config) {
            config = [];
        }

        let isExist = false;
        config.forEach(element => {
            if (
                element.packetData === data.packetData &&
                element.protocolPort === data.protocolPort &&
                element.protocolType === data.protocolType &&
                element.transportProtocol === data.transportProtocol &&
                element.startLayer === data.startLayer
            ) {
                isExist = true;
            }
        });

        if (isExist) {
            return;
        }

        if (config.length >= this.maxMessageHistory) {
            config.splice(0, 1);
        }

        config.push(data);
        this.store.set(this.packetParserConfigFileKey, config);
    }

    async handleParsePacket(event, packetData) {
        logger.info(`解析报文: ${JSON.stringify(packetData)}`);

        try {
            const workerPath = resolveWorkerPath('tools/packetParserWorker.js');

            // 保存到历史记录
            this.saveToHistory(packetData);

            const workerFactory = new WorkerWithPromise(workerPath);
            const result = await workerFactory.runWorkerWithPromise(workerPath, packetData);

            logger.info('报文解析结果:', result);
            return successResponse(result, '报文解析成功');
        } catch (err) {
            logger.error('报文解析错误:', err.message);
            return errorResponse(err.message);
        }
    }

    async handleParsePacketNoSaveHistory(event, packetData) {
        logger.info(`解析报文: ${JSON.stringify(packetData)}`);

        try {
            const workerPath = resolveWorkerPath('tools/packetParserWorker.js');

            const workerFactory = new WorkerWithPromise(workerPath);
            const result = await workerFactory.runWorkerWithPromise(workerPath, packetData);

            logger.info('报文解析结果:', result);
            return successResponse(result, '报文解析成功');
        } catch (err) {
            logger.error('报文解析错误:', err.message);
            return errorResponse(err.message);
        }
    }

    async handleClearPacketParserHistory() {
        this.store.set(this.packetParserConfigFileKey, []);
        return successResponse(null, '清空报文解析历史记录成功');
    }

    async handleGetPacketParserHistory() {
        const config = this.store.get(this.packetParserConfigFileKey);
        if (!config) {
            return successResponse([], '获取报文解析历史记录成功');
        }

        return successResponse(config, '获取报文解析历史记录成功');
    }

    hexToBuffer(hex) {
        const cleaned = hex.replace(/\s+/g, '').replace(/:/g, '');
        if (cleaned.length === 0) return Buffer.alloc(0);
        if (cleaned.length % 2 !== 0) throw new Error(`十六进制字符串长度不合法: "${hex}"`);
        if (!/^[0-9a-fA-F]+$/.test(cleaned)) throw new Error(`十六进制字符串包含非法字符: "${hex}"`);
        return Buffer.from(cleaned, 'hex');
    }

    parseIpPacket(buf) {
        if (buf.length < 1) throw new Error('IP 报文长度不足');
        const version = buf[0] >> IP_VERSION_SHIFT;
        if (version === IPV4.VERSION) return this.parseIpv4Packet(buf);
        if (version === IPV6.VERSION) return this.parseIpv6Packet(buf);
        throw new Error(`不支持的 IP 版本号: ${version}`);
    }

    parseIpv4Packet(buf) {
        if (buf.length < IPV4_HEADER_LEN) throw new Error('IPv4 报文长度不足（最少 20 字节）');

        const ihl = (buf[0] & IPV4_IHL_MASK) * IP_HEADER_WORD_BYTES;
        if (ihl < IPV4_HEADER_LEN) throw new Error(`IP 头部长度非法: ${ihl}`);

        const totalLength = buf.readUInt16BE(IPV4.TOTAL_LENGTH);
        if (buf.length < totalLength)
            throw new Error(`报文实际长度 ${buf.length} 小于 Total Length 字段 ${totalLength}`);

        const protocol = buf[IPV4.PROTOCOL];
        if (protocol !== IP_PROTOCOL.TCP) throw new Error(`IPv4 协议字段不是 TCP，实际: ${protocol}`);

        const srcIp = Buffer.from(buf.subarray(IPV4.SOURCE, IPV4.DESTINATION));
        const dstIp = Buffer.from(buf.subarray(IPV4.DESTINATION, IPV4_HEADER_LEN));

        const tcpLength = totalLength - ihl;
        if (tcpLength < TCP_HEADER.MIN_BYTES) throw new Error(`TCP 段长度不足（最少 20 字节）: ${tcpLength}`);

        const rawTcpSegment = Buffer.from(buf.subarray(ihl, totalLength));

        // IPv4 伪头部：源IP(4) + 目的IP(4) + 00(1) + 协议(1) + TCP段长度(2)
        const pseudoHeader = Buffer.alloc(IPV4_PSEUDO.BYTES);
        srcIp.copy(pseudoHeader, 0);
        dstIp.copy(pseudoHeader, IPV4_PSEUDO.DESTINATION);
        pseudoHeader[IPV4_PSEUDO.PROTOCOL] = protocol;
        pseudoHeader.writeUInt16BE(tcpLength, IPV4_PSEUDO.LENGTH);

        return { version: IPV4.VERSION, pseudoHeader, rawTcpSegment, srcIp, dstIp };
    }

    parseIpv6Packet(buf) {
        if (buf.length < IPV6_HEADER_LEN) throw new Error('IPv6 报文长度不足（最少 40 字节）');

        const payloadLength = buf.readUInt16BE(IPV6.PAYLOAD_LENGTH);
        let nextHeader = buf[IPV6.NEXT_HEADER];
        const srcIp = Buffer.from(buf.subarray(IPV6.SOURCE, IPV6.DESTINATION));
        const dstIp = Buffer.from(buf.subarray(IPV6.DESTINATION, IPV6_HEADER_LEN));

        const declaredEnd = IPV6_HEADER_LEN + payloadLength;
        if (buf.length < declaredEnd) {
            throw new Error(`报文实际长度 ${buf.length} 小于 IPv6 Payload Length+40 字段 ${declaredEnd}`);
        }

        // 需要按 Next Header 链逐级跳过扩展头，直到遇到 TCP(6)。
        let offset = IPV6_HEADER_LEN;
        while (EXTENSION_HEADERS.has(nextHeader)) {
            if (offset + EXTENSION_PREFIX_BYTES > declaredEnd) throw new Error('IPv6 扩展头部解析越界');
            const kind = nextHeader;
            nextHeader = buf[offset];
            let extLen;
            if (kind === IPV6_EXTENSION.FRAGMENT) {
                extLen = FRAGMENT_HEADER_BYTES; // Fragment header
            } else if (kind === IPV6_EXTENSION.AUTHENTICATION) {
                extLen = (buf[offset + 1] + 2) * IP_HEADER_WORD_BYTES; // AH: Payload Length 以 4 字节为单位，再 +2
            } else {
                extLen = (buf[offset + 1] + 1) * EXTENSION_LENGTH_UNIT; // 其它扩展头: Hdr Ext Len 以 8 字节为单位，再 +1
            }
            offset += extLen;
            if (offset > declaredEnd) throw new Error('IPv6 扩展头部超出 Payload Length');
        }

        if (nextHeader !== IP_PROTOCOL.TCP) throw new Error(`IPv6 上层协议不是 TCP，实际: ${nextHeader}`);

        const tcpLength = declaredEnd - offset;
        if (tcpLength < TCP_HEADER.MIN_BYTES) throw new Error(`TCP 段长度不足（最少 20 字节）: ${tcpLength}`);

        const rawTcpSegment = Buffer.from(buf.subarray(offset, declaredEnd));

        // IPv6 伪头部 (RFC 8200 §8.1)：源IP(16) + 目的IP(16) + 上层包长度(4) + 零(3) + Next Header(1)
        const pseudoHeader = Buffer.alloc(IPV6_PSEUDO.BYTES);
        srcIp.copy(pseudoHeader, 0);
        dstIp.copy(pseudoHeader, IPV6_PSEUDO.DESTINATION);
        pseudoHeader.writeUInt32BE(tcpLength, IPV6_PSEUDO.LENGTH);
        pseudoHeader[IPV6_PSEUDO.NEXT_HEADER] = IP_PROTOCOL.TCP;

        return { version: IPV6.VERSION, pseudoHeader, rawTcpSegment, srcIp, dstIp };
    }

    extractTcpAoOptions(tcpSegment) {
        const dataOffset = tcpHeaderLength(tcpSegment);
        if (dataOffset <= TCP_HEADER.MIN_BYTES || dataOffset > tcpSegment.length) return Buffer.alloc(0);
        const options = [];
        for (const { offset, length } of tcpAoOptions(tcpSegment)) {
            options.push(Buffer.from(tcpSegment.subarray(offset, offset + length)));
        }
        return Buffer.concat(options);
    }

    buildTcpSegmentForMac(rawTcpSegment, includeOtherOptions) {
        const normalized = Buffer.from(rawTcpSegment);
        normalized[TCP_HEADER.CHECKSUM] = 0;
        normalized[TCP_HEADER.CHECKSUM + 1] = 0;

        const dataOffset = tcpHeaderLength(normalized);
        if (dataOffset < TCP_HEADER.MIN_BYTES || dataOffset > rawTcpSegment.length) {
            throw new Error(`TCP Data Offset 非法: ${dataOffset}`);
        }

        const header = Buffer.from(normalized.subarray(0, TCP_HEADER.MIN_BYTES));
        const options = includeOtherOptions
            ? Buffer.from(normalized.subarray(TCP_HEADER.MIN_BYTES, dataOffset))
            : this.extractTcpAoOptions(normalized);
        const payload = Buffer.from(normalized.subarray(dataOffset));

        return Buffer.concat([header, options, payload]);
    }

    // RFC 4615: 将任意长度的 master key 规范化为 16 字节 AES 密钥
    normalizeAesKey(keyBuf) {
        if (keyBuf.length === AES_BLOCK_BYTES) return keyBuf;
        return this.computeAesCmac(Buffer.alloc(AES_BLOCK_BYTES, 0), keyBuf);
    }

    // RFC 4493: AES-128-CMAC
    computeAesCmac(key, msg) {
        const Rb = Buffer.from('00000000000000000000000000000087', 'hex');
        const aesBlock = data => {
            const c = crypto.createCipheriv('aes-128-ecb', key, null);
            c.setAutoPadding(false);
            return Buffer.concat([c.update(data), c.final()]);
        };
        const shiftLeft = buf => {
            const out = Buffer.allocUnsafe(AES_BLOCK_BYTES);
            for (let i = 0; i < AES_BLOCK_BYTES - 1; i++) out[i] = ((buf[i] << 1) | (buf[i + 1] >> 7)) & 0xff;
            out[AES_BLOCK_BYTES - 1] = (buf[AES_BLOCK_BYTES - 1] << 1) & 0xff;
            return out;
        };
        const xor16 = (a, b) => {
            const r = Buffer.allocUnsafe(AES_BLOCK_BYTES);
            for (let i = 0; i < AES_BLOCK_BYTES; i++) r[i] = a[i] ^ b[i];
            return r;
        };
        const L = aesBlock(Buffer.alloc(AES_BLOCK_BYTES, 0));
        const K1 = shiftLeft(L);
        if (L[0] & AES_CMAC_MSB) for (let i = 0; i < AES_BLOCK_BYTES; i++) K1[i] ^= Rb[i];
        const K2 = shiftLeft(K1);
        if (K1[0] & AES_CMAC_MSB) for (let i = 0; i < AES_BLOCK_BYTES; i++) K2[i] ^= Rb[i];

        const n = Math.max(1, Math.ceil(msg.length / AES_BLOCK_BYTES));
        const complete = msg.length > 0 && msg.length % AES_BLOCK_BYTES === 0;
        let last = Buffer.alloc(AES_BLOCK_BYTES, 0);
        if (complete) {
            msg.copy(last, 0, (n - 1) * AES_BLOCK_BYTES);
            last = xor16(last, K1);
        } else {
            const rem = msg.length % AES_BLOCK_BYTES;
            msg.copy(last, 0, msg.length - rem);
            last[rem] = 0x80;
            last = xor16(last, K2);
        }
        let X = Buffer.alloc(AES_BLOCK_BYTES, 0);
        for (let i = 0; i < n - 1; i++) {
            X = aesBlock(xor16(X, msg.subarray(i * AES_BLOCK_BYTES, (i + 1) * AES_BLOCK_BYTES)));
        }
        return aesBlock(xor16(X, last));
    }

    zeroTcpAoMacField(tcpSegment) {
        const result = Buffer.from(tcpSegment);
        for (const { offset, length } of tcpAoOptions(result)) {
            if (length >= TCP_AO_HEADER_BYTES) result.fill(0, offset + TCP_AO_HEADER_BYTES, offset + length);
        }
        return result;
    }

    getTcpAoMacFieldLength(tcpSegment) {
        for (const { length } of tcpAoOptions(tcpSegment)) {
            if (length >= TCP_AO_HEADER_BYTES) return length - TCP_AO_HEADER_BYTES;
        }
        return null;
    }

    extractTcpAoKdfContext(parsed, rawTcpSegment) {
        return {
            srcIp: parsed.srcIp,
            dstIp: parsed.dstIp,
            srcPort: rawTcpSegment.readUInt16BE(TCP_HEADER.SOURCE_PORT),
            dstPort: rawTcpSegment.readUInt16BE(TCP_HEADER.DESTINATION_PORT),
            isnA: rawTcpSegment.readUInt32BE(TCP_HEADER.SEQUENCE),
            isnB: rawTcpSegment.readUInt32BE(TCP_HEADER.ACK)
        };
    }

    buildTcpAoKdfInput(srcIp, dstIp, srcPort, dstPort, isnA, isnB, outputBits) {
        // RFC 5926 §3.1.1.2: CONTEXT = src_IP || dst_IP || src_port || dst_port || src_ISN || dst_ISN
        // IPv4 地址占 4 字节、IPv6 地址占 16 字节，上层端口和 ISN 字段宽度不变。
        if (srcIp.length !== dstIp.length) {
            throw new Error(`TCP-AO KDF context 中源/目的地址长度不一致: ${srcIp.length} vs ${dstIp.length}`);
        }
        const label = Buffer.from('TCP-AO', 'ascii');
        const ipLen = srcIp.length;
        const context = Buffer.alloc(ipLen * 2 + TCP_AO_CONTEXT_BYTES);
        srcIp.copy(context, 0);
        dstIp.copy(context, ipLen);
        context.writeUInt16BE(srcPort, ipLen * 2);
        context.writeUInt16BE(dstPort, ipLen * 2 + 2);
        context.writeUInt32BE(isnA, ipLen * 2 + 4);
        context.writeUInt32BE(isnB, ipLen * 2 + 8);

        const length = Buffer.alloc(TCP_AO_KDF_LENGTH_BYTES);
        length.writeUInt16BE(outputBits, 0);
        return Buffer.concat([Buffer.from([TCP_AO_KDF_COUNTER]), label, context, length]);
    }

    computePlainHashWithKey(algorithm, keyBuf, msgBuf) {
        const hash = createHashCompat(algorithm);
        hash.update(msgBuf);
        hash.update(keyBuf);
        return hash.digest();
    }

    parseOptionalUint32Input(value, fieldName) {
        if (value === undefined || value === null) return null;
        const text = String(value).trim();
        if (!text) return null;

        let num;
        if (/^0x[0-9a-fA-F]+$/.test(text)) {
            num = Number.parseInt(text.slice(2), 16);
        } else if (/^\d+$/.test(text)) {
            num = Number.parseInt(text, 10);
        } else {
            throw new Error(`${fieldName} 必须是十进制或 0x 十六进制的 32 位无符号整数`);
        }

        if (!Number.isInteger(num) || num < 0 || num > MAX_ISN) {
            throw new Error(`${fieldName} 超出 32 位无符号整数范围`);
        }
        return num >>> 0;
    }

    deriveTrafficKey(masterKeyBuf, srcIp, dstIp, srcPort, dstPort, isnA, isnB, hashAlgo) {
        // RFC 5926 标准定义了 HMAC-SHA1 / AES-128-CMAC。
        // 这里保留 SHA-256 / HMAC-MD5 这类实验性 PRF，方便和厂商实现做比对。
        const lengthBitsMap = {
            sha1: 0x00a0,
            md5: 0x0080,
            sha256: 0x0100,
            sha384: 0x0180,
            sha512: 0x0200,
            sm3: 0x0100,
            'aes-cmac': 0x0080
        };
        const outputBits = lengthBitsMap[hashAlgo];
        if (!outputBits) {
            throw new Error(`Unsupported TCP-AO KDF algorithm: ${hashAlgo}`);
        }

        const kdfInput = this.buildTcpAoKdfInput(srcIp, dstIp, srcPort, dstPort, isnA, isnB, outputBits);
        if (hashAlgo === 'aes-cmac') {
            return this.computeAesCmac(this.normalizeAesKey(masterKeyBuf), kdfInput);
        }

        const prfMap = {
            sha1: 'sha1',
            md5: 'md5',
            sha256: 'sha256',
            sha384: 'sha384',
            sha512: 'sha512',
            sm3: 'sm3'
        };
        const prfAlgo = prfMap[hashAlgo];
        if (!prfAlgo) {
            throw new Error(`Unsupported TCP-AO PRF algorithm: ${hashAlgo}`);
        }

        return createHmacCompat(prfAlgo, masterKeyBuf).update(kdfInput).digest();
    }

    derivePlainTrafficKey(masterKeyBuf, srcIp, dstIp, srcPort, dstPort, isnA, isnB, algorithm) {
        const outputBitsMap = { md5: 0x0080, sha1: 0x00a0, sha256: 0x0100, sm3: 0x0100 };
        const outputBits = outputBitsMap[algorithm];
        if (!outputBits) {
            throw new Error(`Unsupported plain KDF algorithm: ${algorithm}`);
        }

        const kdfInput = this.buildTcpAoKdfInput(srcIp, dstIp, srcPort, dstPort, isnA, isnB, outputBits);
        return this.computePlainHashWithKey(algorithm, masterKeyBuf, kdfInput);
    }

    async handleCalculateTcpAoMac(
        _event,
        { key, sne, ipPacket, includeOtherOptions, algorithm, skipKdf, isnA, isnB, includePseudoHeader }
    ) {
        try {
            const keyBuf = Buffer.from(key, 'utf8');
            const sneBuf = sne && sne.trim() ? this.hexToBuffer(sne) : Buffer.alloc(0);
            const ipBuf = this.hexToBuffer(ipPacket);

            const parsed = this.parseIpPacket(ipBuf);
            const { pseudoHeader, rawTcpSegment } = parsed;
            const tcpSegment = this.buildTcpSegmentForMac(this.zeroTcpAoMacField(rawTcpSegment), includeOtherOptions);

            const pseudoPart = includePseudoHeader ? pseudoHeader : Buffer.alloc(0);
            const msgBuf = Buffer.concat([sneBuf, pseudoPart, tcpSegment]);
            let macFull,
                trafficKeyHex = null;

            // 各算法标准 MAC 截断长度（字节）
            const macLenMap = {
                'hmac-sha1': TCP_AO_DEFAULT_MAC_BYTES,
                'hmac-sha1-20': 20,
                'hmac-md5': TCP_AO_DEFAULT_MAC_BYTES,
                'hmac-sha256': TCP_AO_DEFAULT_MAC_BYTES,
                'hmac-sha384': TCP_AO_DEFAULT_MAC_BYTES,
                'hmac-sha512': TCP_AO_DEFAULT_MAC_BYTES,
                'hmac-sm3': TCP_AO_DEFAULT_MAC_BYTES,
                'aes-cmac': TCP_AO_DEFAULT_MAC_BYTES,
                md5: 16,
                sha1: 20,
                sha256: 32,
                sm3: 32
            };
            const packetMacLen = this.getTcpAoMacFieldLength(rawTcpSegment);
            const macLen = packetMacLen ?? macLenMap[algorithm] ?? TCP_AO_DEFAULT_MAC_BYTES;
            const kdfContext = this.extractTcpAoKdfContext(parsed, rawTcpSegment);
            const effectiveIsnA = this.parseOptionalUint32Input(isnA, 'ISN A') ?? kdfContext.isnA;
            const effectiveIsnB = this.parseOptionalUint32Input(isnB, 'ISN B') ?? kdfContext.isnB;

            const PLAIN_ALGOS = ['md5', 'sha1', 'sha256', 'sm3'];
            if (PLAIN_ALGOS.includes(algorithm)) {
                let plainKeyBuf = keyBuf;
                if (!skipKdf) {
                    plainKeyBuf = this.derivePlainTrafficKey(
                        keyBuf,
                        kdfContext.srcIp,
                        kdfContext.dstIp,
                        kdfContext.srcPort,
                        kdfContext.dstPort,
                        effectiveIsnA,
                        effectiveIsnB,
                        algorithm
                    );
                    trafficKeyHex = plainKeyBuf.toString('hex').toUpperCase();
                }
                macFull = this.computePlainHashWithKey(algorithm, plainKeyBuf, msgBuf);
            } else {
                // HMAC / AES-128-CMAC
                const kdfAlgoMap = {
                    'hmac-sha1': 'sha1',
                    'hmac-sha1-20': 'sha1',
                    'hmac-md5': 'md5',
                    'hmac-sha256': 'sha256',
                    'hmac-sha384': 'sha384',
                    'hmac-sha512': 'sha512',
                    'hmac-sm3': 'sm3',
                    'aes-cmac': 'aes-cmac'
                };
                let hmacKey;
                if (skipKdf) {
                    hmacKey = keyBuf;
                } else {
                    hmacKey = this.deriveTrafficKey(
                        keyBuf,
                        kdfContext.srcIp,
                        kdfContext.dstIp,
                        kdfContext.srcPort,
                        kdfContext.dstPort,
                        effectiveIsnA,
                        effectiveIsnB,
                        kdfAlgoMap[algorithm]
                    );
                    trafficKeyHex = hmacKey.toString('hex').toUpperCase();
                }
                if (algorithm === 'aes-cmac') {
                    macFull = this.computeAesCmac(this.normalizeAesKey(hmacKey), msgBuf);
                } else {
                    const nodeAlgo = {
                        'hmac-sha1': 'sha1',
                        'hmac-sha1-20': 'sha1',
                        'hmac-md5': 'md5',
                        'hmac-sha256': 'sha256',
                        'hmac-sha384': 'sha384',
                        'hmac-sha512': 'sha512',
                        'hmac-sm3': 'sm3'
                    }[algorithm];
                    if (!nodeAlgo) {
                        throw new Error(`Unsupported TCP-AO MAC algorithm: ${algorithm}`);
                    }
                    macFull = createHmacCompat(nodeAlgo, hmacKey).update(msgBuf).digest();
                }
            }

            const mac96 = macFull.subarray(0, macLen).toString('hex').toUpperCase();
            return successResponse(
                {
                    ipVersion: parsed.version,
                    pseudoHeaderHex: pseudoHeader.toString('hex').toUpperCase(),
                    messageHex: msgBuf.toString('hex').toUpperCase(),
                    trafficKeyHex,
                    mac: macFull.toString('hex').toUpperCase(),
                    mac96,
                    macLen
                },
                'TCP-AO MAC 计算成功'
            );
        } catch (err) {
            logger.error('TCP-AO MAC 计算错误:', err.message);
            return errorResponse(err.message);
        }
    }

    handleSaveTcpAoMacState(state) {
        this.store.set(this.tcpAoMacStateKey, state);
        return successResponse(null, '保存成功');
    }

    handleGetTcpAoMacState() {
        const state = this.store.get(this.tcpAoMacStateKey);
        return successResponse(state || null, '获取成功');
    }

    setMaxMessageHistory(maxMessageHistory) {
        this.maxMessageHistory = maxMessageHistory;
    }

    setMaxStringHistory(maxStringHistory) {
        this.maxStringHistory = maxStringHistory;
    }
}

module.exports = ToolsApp;
