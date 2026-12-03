const net = require('net');
const crypto = require('crypto');
const T = require('../electron/utils/hwtacacsUtils');
const C = require('../electron/const/hwtacacsConst');

const options = {
    host: '127.0.0.1',
    port: 49,
    secret: 'testing123',
    username: 'demo',
    password: 'demo',
    command: 'display version'
};
for (let index = 2; index < process.argv.length; index += 2) {
    const key = process.argv[index]?.replace(/^--/, '');
    if (!key || process.argv[index + 1] === undefined) continue;
    options[key] = key === 'port' ? Number(process.argv[index + 1]) : process.argv[index + 1];
}

if (process.argv.includes('--help')) {
    console.log(`Usage: npm run mock:hwtacacs -- [options]
  --host <ip>          server address (default 127.0.0.1)
  --port <port>        TCP port (default 49)
  --secret <secret>    shared secret (default testing123)
  --username <name>    login user (default demo)
  --password <value>   login password (default demo)
  --command <command>  command to authorize (default "display version")`);
    process.exit(0);
}

function text(value) {
    return Buffer.from(String(value), 'utf8');
}

function buildPacket(type, sessionId, sequence, body) {
    return T.buildPacket(
        { version: 0xc0, type, sequence, flags: C.HWTACACS_FLAGS.SINGLE_CONNECT, sessionId },
        body,
        options.secret
    );
}

function authenticationStart() {
    const values = [text(options.username), text('vty0'), text('127.0.0.1'), Buffer.alloc(0)];
    return Buffer.concat([
        Buffer.from([1, 15, C.HWTACACS_AUTHEN_TYPES.ASCII, 1, ...values.map(value => value.length)]),
        ...values
    ]);
}

function authenticationContinue() {
    const password = text(options.password);
    const head = Buffer.alloc(5);
    head.writeUInt16BE(password.length, 0);
    return Buffer.concat([head, password]);
}

function argsBody({ accounting = false, flags = 0, args = [] }) {
    const user = text(options.username);
    const port = text('vty0');
    const remote = text('127.0.0.1');
    const values = args.map(text);
    return Buffer.concat([
        Buffer.from([
            ...(accounting ? [flags] : []),
            1,
            15,
            1,
            1,
            user.length,
            port.length,
            remote.length,
            values.length
        ]),
        Buffer.from(values.map(value => value.length)),
        user,
        port,
        remote,
        ...values
    ]);
}

function commandArguments() {
    const parts = String(options.command).trim().split(/\s+/).filter(Boolean);
    return ['service=shell', `cmd=${parts.shift() || ''}`, ...parts.map(value => `cmd-arg=${value}`), 'cmd-arg=<cr>'];
}

async function main() {
    const socket = net.createConnection({ host: options.host, port: options.port });
    let buffer = Buffer.alloc(0);
    const waiting = [];
    socket.on('data', chunk => {
        buffer = Buffer.concat([buffer, chunk]);
        while (buffer.length >= T.HEADER_LENGTH) {
            const header = T.parseHeader(buffer);
            if (buffer.length < T.HEADER_LENGTH + header.length) return;
            const packet = T.parsePacket(buffer.subarray(0, T.HEADER_LENGTH + header.length), options.secret);
            buffer = buffer.subarray(T.HEADER_LENGTH + header.length);
            waiting.shift()?.(packet);
        }
    });
    await new Promise((resolve, reject) => {
        socket.once('connect', resolve);
        socket.once('error', reject);
    });
    const send = raw =>
        new Promise((resolve, reject) => {
            const timer = setTimeout(() => reject(new Error('HWTACACS+ response timeout')), 3000);
            waiting.push(packet => {
                clearTimeout(timer);
                resolve(packet);
            });
            socket.write(raw);
        });

    try {
        const authId = crypto.randomBytes(4).readUInt32BE();
        let response = await send(
            buildPacket(C.HWTACACS_PACKET_TYPES.AUTHENTICATION, authId, 1, authenticationStart())
        );
        console.log(`Authentication challenge: ${T.authStatusName(response.body[0])}`);
        response = await send(buildPacket(C.HWTACACS_PACKET_TYPES.AUTHENTICATION, authId, 3, authenticationContinue()));
        console.log(`Authentication result: ${T.authStatusName(response.body[0])}`);
        if (response.body[0] !== C.HWTACACS_AUTHEN_STATUS.PASS) throw new Error('authentication failed');

        response = await send(
            buildPacket(
                C.HWTACACS_PACKET_TYPES.AUTHORIZATION,
                crypto.randomBytes(4).readUInt32BE(),
                1,
                argsBody({ args: commandArguments() })
            )
        );
        console.log(`Authorization result: ${T.authorStatusName(response.body[0])}`);

        const taskId = String(Date.now());
        response = await send(
            buildPacket(
                C.HWTACACS_PACKET_TYPES.ACCOUNTING,
                crypto.randomBytes(4).readUInt32BE(),
                1,
                argsBody({
                    accounting: true,
                    flags: C.HWTACACS_ACCT_FLAGS.START,
                    args: ['service=shell', `task_id=${taskId}`, ...commandArguments().slice(1)]
                })
            )
        );
        console.log(`Accounting start: ${T.acctStatusName(response.body[4])}`);
        response = await send(
            buildPacket(
                C.HWTACACS_PACKET_TYPES.ACCOUNTING,
                crypto.randomBytes(4).readUInt32BE(),
                1,
                argsBody({
                    accounting: true,
                    flags: C.HWTACACS_ACCT_FLAGS.STOP,
                    args: ['service=shell', `task_id=${taskId}`, ...commandArguments().slice(1)]
                })
            )
        );
        console.log(`Accounting stop: ${T.acctStatusName(response.body[4])}`);
        socket.end();
    } finally {
        socket.destroy();
    }
}

main().catch(error => {
    console.error(error.message);
    process.exitCode = 1;
});
