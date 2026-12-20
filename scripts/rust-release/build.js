const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const { root, manifest, releases, rust, releaseInfo, verifyArtifacts } = require('./common');

// Only the signer needs the update secret. Never pass it to Vite, Cargo, the bundler or command-line arguments.
function signerEnvironment(preview) {
    const secret = {};
    for (const name of [
        'TAURI_SIGNING_PRIVATE_KEY',
        'TAURI_SIGNING_PRIVATE_KEY_PATH',
        'TAURI_SIGNING_PRIVATE_KEY_PASSWORD'
    ]) {
        if (process.env[name] !== undefined) {
            secret[name] = process.env[name];
            delete process.env[name];
        }
    }
    if (preview) return null;
    if (!!secret.TAURI_SIGNING_PRIVATE_KEY === !!secret.TAURI_SIGNING_PRIVATE_KEY_PATH) {
        throw new Error('Set exactly one of TAURI_SIGNING_PRIVATE_KEY or TAURI_SIGNING_PRIVATE_KEY_PATH');
    }
    if (secret.TAURI_SIGNING_PRIVATE_KEY_PATH) {
        secret.TAURI_SIGNING_PRIVATE_KEY_PATH = path.resolve(secret.TAURI_SIGNING_PRIVATE_KEY_PATH);
    }
    return { ...process.env, ...secret };
}

function desktopConfig(info) {
    const updater = {
        pubkey: info.pubkey,
        endpoints: info.pubkey ? [`${releases}/latest/download/latest.json`] : [],
        requireSignedVersion: true
    };
    if (process.platform === 'win32') {
        updater.windows = { installMode: 'quiet', installerArgs: ['--updated', '--force-run'] };
    }
    return JSON.stringify({ plugins: { updater } });
}

async function buildDesktop(info, directory) {
    const { arch, platform } = process;
    const { target, version } = info;
    const mac = platform === 'darwin';
    const windows = platform === 'win32';
    const bundles = mac ? ['--bundles', 'app,dmg'] : ['--no-bundle'];
    rust(['tauri', 'build', '--ci', '--config', desktopConfig(info), ...bundles, '--', '--locked']);
    if (mac) {
        const archive = path.join(directory, `${info.mac(arch)}.app.tar.gz`);
        const dmg = path.join(directory, `${info.mac(arch)}.dmg`);
        const cpu = arch === 'arm64' ? 'aarch64' : 'x64';
        fs.copyFileSync(path.join(target, 'bundle/dmg', `NetNexus_${version}_${cpu}.dmg`), dmg);
        execFileSync('tar', ['-czf', archive, '-C', path.join(target, 'bundle/macos'), 'NetNexus.app'], {
            env: { ...process.env, COPYFILE_DISABLE: '1' }
        });
        return [archive, dmg];
    }

    const output = path.join(directory, windows ? info.windows : info.deb(arch));
    const binary = path.join(target, windows ? 'netnexus-desktop.exe' : 'netnexus-desktop');
    if (windows) {
        await require('./windows').buildWindows({ binary, output, version, arch });
    } else {
        require('./linux').buildDeb({ binary, output, version, arch });
    }
    return [output];
}

function buildServer(info, directory) {
    rust(['cargo', 'build', ...manifest, '--release', '-p', 'netnexus-server']);
    const program = 'netnexus-server';
    const version = execFileSync(path.join(info.target, program), ['--version'], { encoding: 'utf8' }).trim();
    if (version !== `${program} ${info.version}`) throw new Error(`Unexpected server version: ${version}`);
    const archive = path.join(directory, info.server(process.arch));
    execFileSync('tar', ['-czf', archive, '-C', info.target, program, '-C', root, 'LICENSE', 'THIRD_PARTY_NOTICES.md']);
    return archive;
}

async function main(args) {
    if (
        args.some(arg => !['--desktop', '--server', '--preview'].includes(arg)) ||
        (args.includes('--desktop') && args.includes('--server'))
    ) {
        throw new Error('Usage: npm run dist:rust -- [--desktop | --server] [--preview]');
    }
    const { arch, platform } = process;
    const linux = platform === 'linux';
    if (
        !['darwin', 'win32', 'linux'].includes(platform) ||
        !['x64', 'arm64'].includes(arch) ||
        (platform === 'win32' && arch !== 'x64') ||
        (!linux && args.includes('--server')) ||
        process.env.CARGO_BUILD_TARGET
    ) {
        throw new Error('Use native Windows x64, macOS or Linux x64/arm64. Server packages require Linux.');
    }
    const preview = args.includes('--preview');
    const signer = signerEnvironment(preview);
    const info = releaseInfo({ preview });
    if (!process.env.npm_execpath) throw new Error('Run through npm run dist:rust');
    execFileSync(process.execPath, [process.env.npm_execpath, 'run', 'build:rust-ui'], { cwd: root, stdio: 'inherit' });
    fs.mkdirSync(info.output, { recursive: true });
    const work = fs.mkdtempSync(path.join(info.output, '.build-'));
    try {
        const files = args.includes('--server') ? [] : await buildDesktop(info, work);
        if (linux && !args.includes('--desktop')) files.push(buildServer(info, work));
        if (signer) {
            for (const file of files) {
                rust(['tauri', 'signer', 'sign', '--app-version', info.version, file], {
                    env: signer,
                    stdio: ['ignore', 'ignore', 'inherit']
                });
            }
            verifyArtifacts(files);
        }
        for (const file of files) {
            const destination = path.join(info.output, path.basename(file));
            fs.renameSync(file, destination);
            if (signer) fs.renameSync(`${file}.sig`, `${destination}.sig`);
            console.log(`${preview ? 'Preview without online updates' : 'Signed and verified'} ${destination}`);
        }
    } finally {
        fs.rmSync(work, { recursive: true, force: true });
    }
}

main(process.argv.slice(2)).catch(error => {
    console.error(error.message);
    process.exitCode = 1;
});
