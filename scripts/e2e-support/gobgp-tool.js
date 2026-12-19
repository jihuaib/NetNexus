const { execFile, spawn } = require('node:child_process');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const readline = require('node:readline');
const { promisify } = require('node:util');

const execFileAsync = promisify(execFile);
const moduleDirectory = path.join(__dirname, 'gobgp');

async function buildGoBgpTool(command, outputPath) {
    try {
        await execFileAsync('go', ['build', '-mod=readonly', '-o', outputPath, './cmd/' + command], {
            cwd: moduleDirectory,
            env: { ...process.env, GOWORK: 'off' },
            timeout: 10 * 60 * 1000
        });
    } catch (error) {
        if (error.code === 'ENOENT')
            throw new Error('Add Go 1.25 or newer to PATH to run GoBGP interoperability tests.');
        throw error;
    }
}

// Test peers write a JSON "ready" line and reply to each stdin line with one JSON value.
async function startGoBgpTool(command, args, launcher = []) {
    const directory = await fs.mkdtemp(path.join(os.tmpdir(), 'netnexus-gobgp-'));
    const binary = path.join(directory, process.platform === 'win32' ? 'peer.exe' : 'peer');
    let child;
    let finished;
    let diagnostics = '';

    async function close() {
        try {
            if (child && child.exitCode === null && !child.signalCode) {
                child.stdin.end();
                const timer = setTimeout(() => child.kill('SIGKILL'), 5000);
                try {
                    await finished;
                } finally {
                    clearTimeout(timer);
                }
            }
        } finally {
            await fs.rm(directory, { recursive: true, force: true });
        }
    }
    try {
        await buildGoBgpTool(command, binary);
        const [executable, ...argv] = [...launcher, binary, ...args];
        child = spawn(executable, argv);
        finished = new Promise(resolve => child.once('close', resolve));
        child.on('error', error => {
            diagnostics += String(error);
        });
        child.stderr.setEncoding('utf8');
        child.stderr.on('data', chunk => {
            diagnostics = (diagnostics + chunk).slice(-8192);
        });
        // stdout also closes if the peer exits before replying.
        child.stdin.on('error', () => {});
        const lines = readline.createInterface({ input: child.stdout })[Symbol.asyncIterator]();
        const readReply = async () => {
            const timer = setTimeout(() => {
                diagnostics += '\nGoBGP request timed out';
                child.kill('SIGKILL');
            }, 30000);
            try {
                const { done, value } = await lines.next();
                if (done) throw new Error(`GoBGP ${command} stopped: ${diagnostics.trim()}`);
                return JSON.parse(value);
            } finally {
                clearTimeout(timer);
            }
        };
        if ((await readReply()) !== 'ready') throw new Error(`GoBGP ${command} did not start`);
        const request = line => {
            child.stdin.write(String(line) + '\n');
            return readReply();
        };
        return { request, close };
    } catch (error) {
        await close();
        throw error;
    }
}

module.exports = { startGoBgpTool };
