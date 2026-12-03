const crypto = require('crypto');
const {
    HWTACACS_FLAGS,
    HWTACACS_PACKET_TYPES,
    HWTACACS_AUTHEN_STATUS,
    HWTACACS_AUTHOR_STATUS,
    HWTACACS_ACCT_STATUS
} = require('../const/hwtacacsConst');

const HEADER_LENGTH = 12;
const MAX_BODY_LENGTH = 1024 * 1024;

function readString(buffer, offset, length) {
    if (offset + length > buffer.length) throw new Error('HWTACACS+ 报文长度不完整');
    return { value: buffer.subarray(offset, offset + length).toString('utf8'), offset: offset + length };
}

function parseHeader(buffer) {
    if (!Buffer.isBuffer(buffer) || buffer.length < HEADER_LENGTH) throw new Error('HWTACACS+ 报文头长度不足');
    const header = {
        version: buffer[0],
        type: buffer[1],
        sequence: buffer[2],
        flags: buffer[3],
        sessionId: buffer.readUInt32BE(4),
        length: buffer.readUInt32BE(8)
    };
    if (![0xc0, 0xc1].includes(header.version))
        throw new Error(`不支持的 HWTACACS+ 版本 0x${header.version.toString(16)}`);
    if (!Object.values(HWTACACS_PACKET_TYPES).includes(header.type))
        throw new Error(`不支持的 HWTACACS+ 类型 ${header.type}`);
    if (header.sequence === 0) throw new Error('HWTACACS+ 序列号不能为 0');
    if (header.length > MAX_BODY_LENGTH) throw new Error('HWTACACS+ 报文体超过 1 MiB 限制');
    return header;
}

function cryptBody(body, header, secret) {
    const input = Buffer.isBuffer(body) ? body : Buffer.from(body || []);
    if (header.flags & HWTACACS_FLAGS.UNENCRYPTED) return Buffer.from(input);
    const key = Buffer.from(String(secret || ''), 'utf8');
    const session = Buffer.alloc(4);
    session.writeUInt32BE(header.sessionId >>> 0);
    const prefix = Buffer.concat([session, key, Buffer.from([header.version, header.sequence])]);
    const pad = Buffer.alloc(input.length);
    let previous = null;
    for (let offset = 0; offset < input.length; offset += 16) {
        const digest = crypto
            .createHash('md5')
            .update(previous ? Buffer.concat([prefix, previous]) : prefix)
            .digest();
        digest.copy(pad, offset, 0, Math.min(16, input.length - offset));
        previous = digest;
    }
    const output = Buffer.alloc(input.length);
    for (let index = 0; index < input.length; index += 1) output[index] = input[index] ^ pad[index];
    return output;
}

function parsePacket(buffer, secret = '') {
    const header = parseHeader(buffer);
    if (buffer.length !== HEADER_LENGTH + header.length) throw new Error('HWTACACS+ 报文长度与头部声明不一致');
    const encryptedBody = buffer.subarray(HEADER_LENGTH);
    return { ...header, body: cryptBody(encryptedBody, header, secret), encryptedBody };
}

function buildPacket(header, body, secret = '') {
    const plainBody = Buffer.isBuffer(body) ? body : Buffer.from(body || []);
    const normalized = { ...header, length: plainBody.length };
    const head = Buffer.alloc(HEADER_LENGTH);
    head[0] = normalized.version;
    head[1] = normalized.type;
    head[2] = normalized.sequence;
    head[3] = normalized.flags || 0;
    head.writeUInt32BE(normalized.sessionId >>> 0, 4);
    head.writeUInt32BE(plainBody.length, 8);
    return Buffer.concat([head, cryptBody(plainBody, normalized, secret)]);
}

function parseAuthenticationStart(body) {
    if (body.length < 8) throw new Error('认证 START 报文体长度不足');
    const result = {
        action: body[0],
        privilegeLevel: body[1],
        authenType: body[2],
        service: body[3]
    };
    const lengths = [body[4], body[5], body[6], body[7]];
    let offset = 8;
    [result.user, result.port, result.remoteAddress] = lengths.slice(0, 3).map(length => {
        const value = readString(body, offset, length);
        offset = value.offset;
        return value.value;
    });
    if (offset + lengths[3] > body.length) throw new Error('认证 START 数据长度不完整');
    result.dataBuffer = Buffer.from(body.subarray(offset, offset + lengths[3]));
    result.data = result.dataBuffer.toString('utf8');
    offset += lengths[3];
    if (offset !== body.length) throw new Error('认证 START 报文包含多余数据');
    return result;
}

function parseAuthenticationContinue(body) {
    if (body.length < 5) throw new Error('认证 CONTINUE 报文体长度不足');
    const userLength = body.readUInt16BE(0);
    const dataLength = body.readUInt16BE(2);
    const flags = body[4];
    let offset = 5;
    const user = readString(body, offset, userLength);
    offset = user.offset;
    const data = readString(body, offset, dataLength);
    offset = data.offset;
    if (offset !== body.length) throw new Error('认证 CONTINUE 报文包含多余数据');
    return { userMessage: user.value, data: data.value, flags };
}

function buildAuthenticationReply(status, message = '', data = '', flags = 0) {
    const messageBuffer = Buffer.from(String(message), 'utf8');
    const dataBuffer = Buffer.from(String(data), 'utf8');
    const body = Buffer.alloc(6 + messageBuffer.length + dataBuffer.length);
    body[0] = status;
    body[1] = flags;
    body.writeUInt16BE(messageBuffer.length, 2);
    body.writeUInt16BE(dataBuffer.length, 4);
    messageBuffer.copy(body, 6);
    dataBuffer.copy(body, 6 + messageBuffer.length);
    return body;
}

function parseRequestWithArguments(body, accounting = false) {
    const baseLength = accounting ? 9 : 8;
    if (body.length < baseLength) throw new Error(`${accounting ? '计费' : '授权'}请求报文体长度不足`);
    let offset = 0;
    const result = {};
    if (accounting) result.flags = body[offset++];
    result.authenMethod = body[offset++];
    result.privilegeLevel = body[offset++];
    result.authenType = body[offset++];
    result.service = body[offset++];
    const userLength = body[offset++];
    const portLength = body[offset++];
    const remoteLength = body[offset++];
    const argCount = body[offset++];
    if (offset + argCount > body.length) throw new Error('参数长度列表不完整');
    const argLengths = [...body.subarray(offset, offset + argCount)];
    offset += argCount;
    const user = readString(body, offset, userLength);
    result.user = user.value;
    offset = user.offset;
    const port = readString(body, offset, portLength);
    result.port = port.value;
    offset = port.offset;
    const remote = readString(body, offset, remoteLength);
    result.remoteAddress = remote.value;
    offset = remote.offset;
    result.arguments = argLengths.map(length => {
        const item = readString(body, offset, length);
        offset = item.offset;
        return item.value;
    });
    if (offset !== body.length) throw new Error('请求报文包含多余数据');
    return result;
}

function buildAuthorizationReply(status, argumentsList = [], message = '', data = '') {
    const args = argumentsList.map(value => Buffer.from(String(value), 'utf8'));
    if (args.some(arg => arg.length > 255)) throw new Error('授权参数长度不能超过 255 字节');
    const msg = Buffer.from(String(message), 'utf8');
    const dataBuffer = Buffer.from(String(data), 'utf8');
    const body = Buffer.alloc(
        6 + args.length + msg.length + dataBuffer.length + args.reduce((n, arg) => n + arg.length, 0)
    );
    body[0] = status;
    body[1] = args.length;
    body.writeUInt16BE(msg.length, 2);
    body.writeUInt16BE(dataBuffer.length, 4);
    let offset = 6;
    args.forEach(arg => {
        body[offset++] = arg.length;
    });
    msg.copy(body, offset);
    offset += msg.length;
    dataBuffer.copy(body, offset);
    offset += dataBuffer.length;
    args.forEach(arg => {
        arg.copy(body, offset);
        offset += arg.length;
    });
    return body;
}

function buildAccountingReply(status, message = '', data = '') {
    const msg = Buffer.from(String(message), 'utf8');
    const dataBuffer = Buffer.from(String(data), 'utf8');
    const body = Buffer.alloc(5 + msg.length + dataBuffer.length);
    body.writeUInt16BE(msg.length, 0);
    body.writeUInt16BE(dataBuffer.length, 2);
    body[4] = status;
    msg.copy(body, 5);
    dataBuffer.copy(body, 5 + msg.length);
    return body;
}

function typeName(type) {
    return { 1: 'Authentication', 2: 'Authorization', 3: 'Accounting' }[type] || `Type-${type}`;
}

function authStatusName(status) {
    return Object.entries(HWTACACS_AUTHEN_STATUS).find(([, value]) => value === status)?.[0] || String(status);
}

function authorStatusName(status) {
    return Object.entries(HWTACACS_AUTHOR_STATUS).find(([, value]) => value === status)?.[0] || String(status);
}

function acctStatusName(status) {
    return Object.entries(HWTACACS_ACCT_STATUS).find(([, value]) => value === status)?.[0] || String(status);
}

module.exports = {
    HEADER_LENGTH,
    MAX_BODY_LENGTH,
    parseHeader,
    cryptBody,
    parsePacket,
    buildPacket,
    parseAuthenticationStart,
    parseAuthenticationContinue,
    buildAuthenticationReply,
    parseAuthorizationRequest: body => parseRequestWithArguments(body, false),
    parseAccountingRequest: body => parseRequestWithArguments(body, true),
    buildAuthorizationReply,
    buildAccountingReply,
    typeName,
    authStatusName,
    authorStatusName,
    acctStatusName
};
