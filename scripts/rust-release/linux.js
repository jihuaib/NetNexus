const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const { author, homepage } = require('../../package.json');
const {
    directorySizeBytes,
    normalizeTreeModes,
    renderControl,
    renderDesktopEntry,
    renderPostRemove,
    renderPreRemove
} = require('../build-linux-deb');
const { assertNativeLinuxBuild } = require('../prepare-linux-package');
const { ELF_MACHINE_BY_ARCH, readElfHeader } = require('../verify-packaging-runtime');

// dpkg and update-alternatives both need the identities registered by 5.0.9.
const name = 'net-nexus';
const productName = 'NetNexus';
const executable = `/opt/${productName}/${name}`;

function dependencies(cwd, binary) {
    // Let dpkg calculate versioned GTK, WebKit and libc dependencies for the actual build host.
    fs.mkdirSync(path.join(cwd, 'debian'));
    fs.writeFileSync(path.join(cwd, 'debian/control'), `Source: ${name}\n\nPackage: ${name}\nArchitecture: any\n`);
    const result = execFileSync('dpkg-shlibdeps', ['-O', binary], { cwd, encoding: 'utf8' });
    const linked = /^shlibs:Depends=(.+)$/mu.exec(result)?.[1];
    if (!linked || !linked.includes('libwebkit2gtk-')) {
        throw new Error('Expected a Tauri desktop binary with WebKitGTK');
    }
    return [
        linked,
        'libayatana-appindicator3-1 | libappindicator3-1', // Loaded at runtime by the tray.
        'libcap2-bin',
        'iproute2',
        'xdg-utils',
        'fonts-noto-cjk'
    ];
}

const postInstall = `#!/bin/sh
set -e
[ "$1" = configure ] || exit 0
update-alternatives --install /usr/bin/${name} ${name} ${executable} 100
setcap cap_net_bind_service=ep ${executable}
if [ "$(getcap ${executable})" != "${executable} cap_net_bind_service=ep" ]; then
    echo 'Failed to grant CAP_NET_BIND_SERVICE to ${executable}' >&2
    exit 1
fi
`;

function buildDeb({ binary, output, version, arch }) {
    assertNativeLinuxBuild({ targetArch: arch });
    if (!path.isAbsolute(binary) || !path.isAbsolute(output) || !output.endsWith('.deb') || binary === output) {
        throw new Error('Expected absolute paths to the desktop binary and output .deb');
    }
    if (!/^\d+\.\d+\.\d+$/u.test(version)) throw new Error(`Invalid desktop version: ${version}`);
    const elf = fs.lstatSync(binary).isFile() && readElfHeader(binary);
    if (!elf || elf.elfClass !== 2 || elf.machine !== ELF_MACHINE_BY_ARCH[arch]) {
        throw new Error(`Expected a 64-bit Linux ${arch} executable: ${binary}`);
    }

    const parent = path.dirname(output);
    fs.mkdirSync(parent, { recursive: true });
    const work = fs.mkdtempSync(path.join(parent, '.netnexus-deb-'));
    try {
        const root = path.join(work, 'package');
        const app = path.join(root, executable);
        const icon = path.join(root, 'usr/share/icons/hicolor/512x512/apps', `${name}.png`);
        const desktop = path.join(root, 'usr/share/applications', `${name}.desktop`);
        const docs = path.join(root, 'usr/share/doc', name);
        for (const file of [app, icon, desktop]) fs.mkdirSync(path.dirname(file), { recursive: true });
        fs.copyFileSync(binary, app);
        fs.chmodSync(app, 0o755);
        fs.copyFileSync(path.join(__dirname, '../../electron/assets/logo.png'), icon);
        fs.mkdirSync(docs, { recursive: true });
        for (const file of ['LICENSE', 'THIRD_PARTY_NOTICES.md']) {
            fs.copyFileSync(path.join(__dirname, '../..', file), path.join(docs, file));
        }
        const metadata = {
            name,
            version,
            author,
            homepage,
            description: 'NetNexus desktop toolkit for network protocol simulation and packet analysis.',
            build: { productName, deb: { depends: dependencies(work, app) } }
        };
        fs.writeFileSync(desktop, renderDesktopEntry(metadata, name, productName));
        const control = path.join(root, 'DEBIAN');
        fs.mkdirSync(control);
        fs.writeFileSync(path.join(control, 'control'), renderControl(metadata, arch, directorySizeBytes(root) / 1024));
        fs.writeFileSync(path.join(control, 'postinst'), postInstall, { mode: 0o755 });
        fs.writeFileSync(path.join(control, 'prerm'), renderPreRemove(name, productName), { mode: 0o755 });
        fs.writeFileSync(path.join(control, 'postrm'), renderPostRemove(name, productName), { mode: 0o755 });
        normalizeTreeModes(root);
        const archive = path.join(work, 'net-nexus.deb');
        execFileSync('dpkg-deb', ['--root-owner-group', '-Zxz', '--build', root, archive], { stdio: 'inherit' });
        fs.renameSync(archive, output);
        return output;
    } finally {
        fs.rmSync(work, { recursive: true, force: true });
    }
}

module.exports = { buildDeb };
