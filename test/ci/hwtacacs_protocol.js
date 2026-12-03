const assert = require('assert');
const net = require('net');
const path = require('path');
const crypto = require('crypto');

process.env.NODE_ENV = 'test';

const ProtocolProcessWithPromise = require(
    path.join(__dirname, '..', '..', 'electron', 'worker', 'core', 'protocolProcessWithPromise.js')
);
const { PROTOCOL_PROCESS_SERVICES } = require('../../electron/worker/core/protocolProcessServices');
const T = require(path.join(__dirname, '..', '..', 'electron', 'utils', 'hwtacacsUtils.js'));
const C = require(path.join(__dirname, '..', '..', 'electron', 'const', 'hwtacacsConst.js'));

const SECRET = 'tacacs-secret';

function stringBuffer(value) {
    return Buffer.from(String(value), 'utf8');
}

function authStartBody(user, authenType = C.HWTACACS_AUTHEN_TYPES.ASCII, data = Buffer.alloc(0)) {
    const values = [stringBuffer(user), stringBuffer('vty0'), stringBuffer('127.0.0.1'), Buffer.from(data)];
    return Buffer.concat([Buffer.from([1, 15, authenType, 1, ...values.map(value => value.length)]), ...values]);
}

function authContinueBody(message) {
    const value = stringBuffer(message);
    const head = Buffer.alloc(5);
    head.writeUInt16BE(value.length, 0);
    return Buffer.concat([head, value]);
}

function requestWithArgumentsBody({ accounting = false, flags = 0, user = 'demo', args = [] }) {
    const userBuffer = stringBuffer(user);
    const port = stringBuffer('vty0');
    const remote = stringBuffer('127.0.0.1');
    const argBuffers = args.map(stringBuffer);
    const fixed = accounting ? [flags, 1, 15, 1, 1] : [1, 15, 1, 1];
    return Buffer.concat([
        Buffer.from([...fixed, userBuffer.length, port.length, remote.length, argBuffers.length]),
        Buffer.from(argBuffers.map(arg => arg.length)),
        userBuffer,
        port,
        remote,
        ...argBuffers
    ]);
}

function packet(type, sessionId, sequence, body, options = {}) {
    return T.buildPacket(
        { version: options.version ?? 0xc0, type, sequence, flags: options.flags ?? 4, sessionId },
        body,
        SECRET
    );
}

function createClient(port) {
    const socket = net.createConnection({ host: '127.0.0.1', port });
    let buffered = Buffer.alloc(0);
    let pending = null;
    socket.on('data', chunk => {
        buffered = Buffer.concat([buffered, chunk]);
        if (!pending || buffered.length < T.HEADER_LENGTH) return;
        const header = T.parseHeader(buffered);
        if (buffered.length < T.HEADER_LENGTH + header.length) return;
        const raw = buffered.subarray(0, T.HEADER_LENGTH + header.length);
        buffered = buffered.subarray(T.HEADER_LENGTH + header.length);
        const resolve = pending;
        pending = null;
        resolve(T.parsePacket(raw, SECRET));
    });
    return {
        socket,
        ready: new Promise((resolve, reject) => {
            socket.once('connect', resolve);
            socket.once('error', reject);
        }),
        send(raw) {
            return new Promise((resolve, reject) => {
                pending = resolve;
                const timer = setTimeout(() => {
                    pending = null;
                    reject(new Error('HWTACACS+ response timeout'));
                }, 3000);
                pending = value => {
                    clearTimeout(timer);
                    resolve(value);
                };
                socket.write(raw);
            });
        }
    };
}

function rejectedConnection(client, raw) {
    return new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error('HWTACACS+ connection was not rejected')), 3000);
        client.socket.once('close', () => {
            clearTimeout(timer);
            resolve();
        });
        client.socket.write(raw);
    });
}

async function main() {
    const workerPath = path.join(__dirname, '..', '..', 'electron', 'worker', 'services', 'hwtacacsWorker.js');
    const worker = new ProtocolProcessWithPromise(workerPath, {
        serviceName: PROTOCOL_PROCESS_SERVICES.HWTACACS,
        defaultTimeoutMs: 10000
    }).createLongRunningProcess();
    if (process.env.NETNEXUS_EXPECT_UTILITY_PROCESS === '1') assert.equal(worker.transport, 'utility-process');
    assert.equal(
        T.cryptBody(
            Buffer.from('010f01010404090064656d6f767479303132372e302e302e31', 'hex'),
            { sessionId: 0x01020304, version: 0xc0, sequence: 1, flags: 0 },
            SECRET
        ).toString('hex'),
        '402e5bf6cbe0611e1a803d24e32287722685cd0db1a9592450',
        'fixed RFC 8907 MD5-pad vector must agree across two pad blocks'
    );
    let client;
    try {
        const start = await worker.sendRequest(C.HWTACACS_REQ_TYPES.START_HWTACACS, {
            port: 0,
            bindAddress: '127.0.0.1',
            enableIpv6: false,
            sharedSecret: SECRET,
            clients: [{ name: 'test', ipAddress: '127.0.0.1', secret: SECRET }],
            users: [
                {
                    username: 'demo',
                    password: 'demo',
                    privilegeLevel: 15,
                    permitCommands: ['.*'],
                    denyCommands: ['^reboot$']
                }
            ]
        });
        assert.ok(start.data.port > 0, 'ephemeral HWTACACS+ TCP port assigned');
        client = createClient(start.data.port);
        await client.ready;

        const authStart = await client.send(
            packet(C.HWTACACS_PACKET_TYPES.AUTHENTICATION, 1001, 1, authStartBody('demo'))
        );
        assert.equal(authStart.sequence, 2);
        assert.equal(authStart.body[0], C.HWTACACS_AUTHEN_STATUS.GETPASS);
        const authResult = await client.send(
            packet(C.HWTACACS_PACKET_TYPES.AUTHENTICATION, 1001, 3, authContinueBody('demo'))
        );
        assert.equal(authResult.body[0], C.HWTACACS_AUTHEN_STATUS.PASS);

        const pap = async (id, user = 'demo', password = 'demo', options = {}) =>
            client.send(
                packet(1, id, 1, authStartBody(user, C.HWTACACS_AUTHEN_TYPES.PAP, stringBuffer(password)), {
                    version: 0xc1,
                    ...options
                })
            );
        assert.equal((await pap(1101)).body[0], C.HWTACACS_AUTHEN_STATUS.PASS);
        assert.equal((await pap(1102, 'demo', 'wrong-password')).body[0], C.HWTACACS_AUTHEN_STATUS.FAIL);
        assert.equal((await pap(1103, '')).body[0], C.HWTACACS_AUTHEN_STATUS.FAIL);
        assert.equal((await pap(1104, 'demo', 'demo', { version: 0xc0 })).body[0], C.HWTACACS_AUTHEN_STATUS.ERROR);
        const changedAction = authStartBody('demo');
        changedAction[0] = C.HWTACACS_AUTHEN_ACTIONS.CHPASS;
        assert.equal((await client.send(packet(1, 1105, 1, changedAction))).body[0], C.HWTACACS_AUTHEN_STATUS.FAIL);
        const chapId = Buffer.from([7]);
        const challenge = Buffer.from('1020304050607080', 'hex');
        const response = crypto
            .createHash('md5')
            .update(Buffer.concat([chapId, stringBuffer('demo'), challenge]))
            .digest();
        assert.equal(
            (
                await client.send(
                    packet(
                        1,
                        1106,
                        1,
                        authStartBody(
                            'demo',
                            C.HWTACACS_AUTHEN_TYPES.CHAP,
                            Buffer.concat([chapId, challenge, response])
                        ),
                        { version: 0xc1 }
                    )
                )
            ).body[0],
            C.HWTACACS_AUTHEN_STATUS.PASS
        );
        assert.equal(
            (await client.send(packet(1, 1107, 1, authStartBody('')))).body[0],
            C.HWTACACS_AUTHEN_STATUS.GETUSER
        );
        assert.equal(
            (await client.send(packet(1, 1107, 3, authContinueBody('demo')))).body[0],
            C.HWTACACS_AUTHEN_STATUS.GETPASS
        );
        assert.equal(
            (await client.send(packet(1, 1107, 5, authContinueBody('demo')))).body[0],
            C.HWTACACS_AUTHEN_STATUS.PASS
        );

        const author = await client.send(
            packet(
                C.HWTACACS_PACKET_TYPES.AUTHORIZATION,
                1002,
                1,
                requestWithArgumentsBody({ args: ['service=shell', 'cmd=display', 'cmd-arg=version', 'cmd-arg=<cr>'] })
            )
        );
        assert.equal(author.body[0], C.HWTACACS_AUTHOR_STATUS.PASS_ADD);
        const denied = await client.send(
            packet(
                C.HWTACACS_PACKET_TYPES.AUTHORIZATION,
                1003,
                1,
                requestWithArgumentsBody({ args: ['service=shell', 'cmd=reboot', 'cmd-arg=<cr>'] })
            )
        );
        assert.equal(denied.body[0], C.HWTACACS_AUTHOR_STATUS.FAIL);

        const accountingStart = await client.send(
            packet(
                C.HWTACACS_PACKET_TYPES.ACCOUNTING,
                1004,
                1,
                requestWithArgumentsBody({
                    accounting: true,
                    flags: C.HWTACACS_ACCT_FLAGS.START,
                    args: ['service=shell', 'task_id=42']
                })
            )
        );
        assert.equal(accountingStart.body[4], C.HWTACACS_ACCT_STATUS.SUCCESS);
        let sessions = await worker.sendRequest(C.HWTACACS_REQ_TYPES.GET_SESSION_LIST);
        assert.equal(sessions.data.length, 1);
        assert.equal(sessions.data[0].taskId, '42');

        await client.send(
            packet(
                C.HWTACACS_PACKET_TYPES.ACCOUNTING,
                1005,
                1,
                requestWithArgumentsBody({
                    accounting: true,
                    flags: C.HWTACACS_ACCT_FLAGS.STOP,
                    args: ['service=shell', 'task_id=42']
                })
            )
        );
        sessions = await worker.sendRequest(C.HWTACACS_REQ_TYPES.GET_SESSION_LIST);
        assert.equal(sessions.data.length, 0);
        const history = await worker.sendRequest(C.HWTACACS_REQ_TYPES.GET_REQUEST_LIST);
        assert.ok(history.data.length >= 6);
        assert.equal(
            JSON.stringify(history.data).includes('wrong-password'),
            false,
            'passwords must not enter history'
        );
        assert.equal(JSON.stringify(history.data).includes(SECRET), false, 'shared secrets must not enter history');

        for (const sequence of [5, 255]) {
            const invalid = createClient(start.data.port);
            try {
                await invalid.ready;
                await invalid.send(packet(1, 1200 + sequence, 1, authStartBody('demo')));
                await new Promise((resolve, reject) => {
                    const timer = setTimeout(() => reject(new Error('Invalid sequence was not rejected')), 3000);
                    invalid.socket.once('close', () => {
                        clearTimeout(timer);
                        resolve();
                    });
                    invalid.socket.write(packet(1, 1200 + sequence, sequence, authContinueBody('demo')));
                });
            } finally {
                invalid.socket.destroy();
            }
        }

        const invalidFlags = await client.send(
            packet(3, 1300, 1, requestWithArgumentsBody({ accounting: true, flags: 6 }))
        );
        assert.equal(invalidFlags.body[4], C.HWTACACS_ACCT_STATUS.ERROR);

        await worker.sendRequest(C.HWTACACS_REQ_TYPES.STOP_HWTACACS);
        client.socket.destroy();
        for (const users of [[], [{ username: 'demo', password: 'demo', enabled: false }], undefined]) {
            const restarted = await worker.sendRequest(C.HWTACACS_REQ_TYPES.START_HWTACACS, {
                port: 0,
                bindAddress: '127.0.0.1',
                enableIpv6: false,
                sharedSecret: SECRET,
                users
            });
            client = createClient(restarted.data.port);
            await client.ready;
            const deniedLogin = await client.send(
                packet(1, 1400, 1, authStartBody('demo', C.HWTACACS_AUTHEN_TYPES.PAP, stringBuffer('demo')), {
                    version: 0xc1
                })
            );
            assert.equal(
                deniedLogin.body[0],
                C.HWTACACS_AUTHEN_STATUS.FAIL,
                'empty or disabled users must not re-enable default demo credentials'
            );
            client.socket.destroy();
            await worker.sendRequest(C.HWTACACS_REQ_TYPES.STOP_HWTACACS);
        }
        const runtimeConfig = {
            port: 0,
            bindAddress: '127.0.0.1',
            enableIpv6: false,
            sharedSecret: SECRET,
            users: [{ username: 'demo', password: 'demo' }]
        };
        const runPapCase = async (config, options = {}, mustClose = false) => {
            const started = await worker.sendRequest(C.HWTACACS_REQ_TYPES.START_HWTACACS, {
                ...runtimeConfig,
                ...config
            });
            client = createClient(started.data.port);
            await client.ready;
            const raw = packet(1, 1500, 1, authStartBody('demo', C.HWTACACS_AUTHEN_TYPES.PAP, stringBuffer('demo')), {
                version: 0xc1,
                ...options
            });
            try {
                if (mustClose) await rejectedConnection(client, raw);
                else assert.equal((await client.send(raw)).body[0], C.HWTACACS_AUTHEN_STATUS.PASS);
            } finally {
                client.socket.destroy();
                await worker.sendRequest(C.HWTACACS_REQ_TYPES.STOP_HWTACACS);
            }
        };
        await runPapCase({
            sharedSecret: 'different-global-secret',
            clients: [{ ipAddress: '127.0.0.1', secret: SECRET }]
        });
        await runPapCase({ clients: [{ ipAddress: '127.0.0.1' }] });
        await runPapCase({ rejectUnknownClients: true, clients: [] }, {}, true);
        await runPapCase({}, { flags: C.HWTACACS_FLAGS.SINGLE_CONNECT | C.HWTACACS_FLAGS.UNENCRYPTED }, true);
        await runPapCase(
            { allowUnencrypted: true },
            { flags: C.HWTACACS_FLAGS.SINGLE_CONNECT | C.HWTACACS_FLAGS.UNENCRYPTED }
        );
        const coalescedStart = await worker.sendRequest(C.HWTACACS_REQ_TYPES.START_HWTACACS, runtimeConfig);
        client = createClient(coalescedStart.data.port);
        await client.ready;
        let replyBytes = 0;
        client.socket.on('data', chunk => {
            replyBytes += chunk.length;
        });
        await rejectedConnection(
            client,
            Buffer.concat([
                packet(1, 1600, 1, Buffer.alloc(0)),
                packet(1, 1601, 1, authStartBody('demo', C.HWTACACS_AUTHEN_TYPES.PAP, stringBuffer('demo')), {
                    version: 0xc1
                })
            ])
        );
        const coalescedHistory = await worker.sendRequest(C.HWTACACS_REQ_TYPES.GET_REQUEST_LIST);
        assert(
            coalescedHistory.data.some(record => record.sessionId === 1600 && record.status === 'error'),
            'the malformed first frame must be recorded'
        );
        assert(
            !coalescedHistory.data.some(record => record.sessionId === 1601),
            'a malformed frame must stop processing later coalesced frames on that connection'
        );
        assert.equal(replyBytes, 0, 'no later frame may receive an authentication reply after a protocol error');
        await worker.sendRequest(C.HWTACACS_REQ_TYPES.STOP_HWTACACS);
        await assert.rejects(
            worker.sendRequest(C.HWTACACS_REQ_TYPES.START_HWTACACS, {
                port: 0,
                bindAddress: '127.0.0.1',
                sharedSecret: SECRET,
                users: [],
                idleTimeoutMs: -1
            }),
            /超时/
        );
        console.log('HWTACACS+ protocol test passed');
    } finally {
        client?.socket.destroy();
        await worker.terminate();
    }
}

if (require.main === module)
    main().catch(error => {
        console.error(error);
        process.exitCode = 1;
    });
module.exports = main;
