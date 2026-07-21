const assert = require('assert');
const net = require('net');
const path = require('path');

process.env.NODE_ENV = 'test';

const WorkerWithPromise = require(
    path.join(__dirname, '..', '..', 'electron', 'worker', 'core', 'workerWithPromise.js')
);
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

function packet(type, sessionId, sequence, body) {
    return T.buildPacket({ version: 0xc0, type, sequence, flags: 0, sessionId }, body, SECRET);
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

async function main() {
    const workerPath = path.join(__dirname, '..', '..', 'electron', 'worker', 'services', 'hwtacacsWorker.js');
    const worker = new WorkerWithPromise(workerPath).createLongRunningWorker();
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

        await worker.sendRequest(C.HWTACACS_REQ_TYPES.STOP_HWTACACS);
        console.log('HWTACACS+ protocol test passed');
    } finally {
        client?.socket.destroy();
        await worker.terminate();
    }
}

main().catch(error => {
    console.error(error);
    process.exitCode = 1;
});
