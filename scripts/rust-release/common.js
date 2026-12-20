const { execFileSync } = require('node:child_process');
const path = require('node:path');
const { releaseNotesForVersion } = require('../generate-release-notes');

const root = path.resolve(__dirname, '../..');
const manifest = ['--locked', '--manifest-path', 'rust/Cargo.toml'];
const { owner, repo } = require('../../package.json').build.publish;
const repository = `${owner}/${repo}`;
const releases = `https://github.com/${repository}/releases`;

function rust(args, options = {}) {
    return execFileSync(process.execPath, ['scripts/run-rust.js', ...args], {
        cwd: root,
        stdio: 'inherit',
        ...options
    });
}

function releaseInfo({ preview = false } = {}) {
    const pubkey = preview ? '' : process.env.NETNEXUS_UPDATER_PUBLIC_KEY?.trim();
    if (
        !preview &&
        !Buffer.from(pubkey || '', 'base64')
            .toString()
            .startsWith('untrusted comment: minisign public key')
    ) {
        throw new Error('NETNEXUS_UPDATER_PUBLIC_KEY must contain the Tauri .pub file');
    }
    const metadata = JSON.parse(
        rust(['cargo', 'metadata', ...manifest, '--no-deps', '--format-version', '1'], {
            stdio: ['ignore', 'pipe', 'inherit'],
            encoding: 'utf8'
        })
    );
    const versions = ['desktop', 'server', 'api', 'process-metrics', 'release'].map(
        name => metadata.packages.find(pkg => pkg.name === `netnexus-${name}`)?.version
    );
    const [version] = versions;
    if (!/^6\.\d+\.\d+$/u.test(version) || new Set(versions).size !== 1) {
        throw new Error('Expected a consistent stable Rust 6.x version');
    }
    // The existing v* tag workflow still publishes Electron. Bare semver also works with electron-updater.
    return {
        ...releaseNotesForVersion(root, version, version),
        pubkey,
        output: path.join(root, 'release', preview ? 'rust-preview' : 'rust', version),
        target: path.join(metadata.target_directory, 'release'),
        windows: `NetNexus-Setup-${version}-win-x64.exe`,
        deb: arch => `NetNexus-${version}-linux-${arch}.deb`,
        server: arch => `netnexus-server-${version}-linux-${arch}.tar.gz`,
        mac: arch => `NetNexus-${version}-mac-${arch}`
    };
}

function verifyArtifacts(files) {
    rust(['cargo', 'run', '--quiet', ...manifest, '-p', 'netnexus-release', '--', ...files]);
}

module.exports = { root, manifest, releases, repository, rust, releaseInfo, verifyArtifacts };
