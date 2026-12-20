const { execFileSync } = require('node:child_process');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { Arch, Platform, build } = require('electron-builder');
const { author, devDependencies, license, name } = require('../../package.json');

const root = path.resolve(__dirname, '../..');
const webViewInstaller = 'MicrosoftEdgeWebView2RuntimeInstallerX64.exe';
const artifactName = 'NetNexus-Installer.exe';
// electron-builder's UUIDv5 for the 5.0.9 appId. Keep both registry hives and custom install paths discoverable.
const installGuid = '2e222735-33b9-5e85-ad11-e7b2ad44930c';

function verifyWebViewInstaller(file) {
    const powershell = path.join(process.env.SystemRoot, 'System32/WindowsPowerShell/v1.0/powershell.exe');
    const check = `
        $ErrorActionPreference = 'Stop'
        $sig = Get-AuthenticodeSignature -LiteralPath $env:NETNEXUS_WEBVIEW2_INSTALLER
        if ($sig.Status -ne 'Valid' -or
            $sig.SignerCertificate.GetNameInfo('SimpleName', $false) -ne 'Microsoft Corporation') {
            throw 'WebView2 offline installer does not have a valid Microsoft Authenticode signature'
        }`;
    execFileSync(powershell, ['-NoProfile', '-NonInteractive', '-Command', check], {
        env: { ...process.env, NETNEXUS_WEBVIEW2_INSTALLER: file },
        stdio: 'inherit'
    });
}

async function buildWindows({ binary, output, version, arch }) {
    if (arch !== 'x64' || process.platform !== 'win32') {
        throw new Error('Windows packaging requires a Windows host and an x64 target');
    }
    if (![binary, output].every(file => path.isAbsolute(file) && path.extname(file).toLowerCase() === '.exe')) {
        throw new Error('Windows packaging requires absolute .exe input and output paths');
    }
    const installer = process.env.NETNEXUS_WEBVIEW2_INSTALLER || '';
    if (!path.isAbsolute(installer) || path.basename(installer).toLowerCase() !== webViewInstaller.toLowerCase()) {
        throw new Error(`Set NETNEXUS_WEBVIEW2_INSTALLER to the absolute path of ${webViewInstaller}`);
    }

    // Isolate the NSIS target from the root Electron build hooks, dependencies, version and publish configuration.
    const projectDir = await fs.mkdtemp(path.join(os.tmpdir(), 'netnexus-nsis-'));
    try {
        const runtime = path.join(projectDir, webViewInstaller);
        await fs.copyFile(installer, runtime);
        verifyWebViewInstaller(runtime);

        const prepackaged = path.join(projectDir, 'payload');
        await fs.mkdir(prepackaged);
        await fs.copyFile(binary, path.join(prepackaged, 'NetNexus.exe'));
        for (const file of ['LICENSE', 'THIRD_PARTY_NOTICES.md']) {
            await fs.copyFile(path.join(root, file), path.join(prepackaged, file));
        }
        const metadata = { name, version, author, license, description: 'NetNexus network toolkit' };
        await fs.writeFile(path.join(projectDir, 'package.json'), JSON.stringify(metadata));
        await build({
            projectDir,
            prepackaged,
            targets: Platform.WINDOWS.createTarget(['nsis'], Arch.x64),
            publish: 'never',
            config: {
                appId: 'NetNexus',
                productName: 'NetNexus',
                // Required by the builder even for a prepackaged directory. No Electron runtime is downloaded or packed.
                electronVersion: devDependencies.electron,
                directories: { output: 'out', buildResources: path.join(root, 'electron/assets') },
                publish: null,
                win: { icon: 'icon.ico', artifactName },
                nsis: {
                    guid: installGuid,
                    oneClick: false,
                    perMachine: false,
                    allowToChangeInstallationDirectory: true,
                    license: path.join(root, 'LICENSE'),
                    differentialPackage: false,
                    packElevateHelper: false,
                    include: path.join(__dirname, 'windows.nsh')
                }
            }
        });
        await fs.mkdir(path.dirname(output), { recursive: true });
        await fs.copyFile(path.join(projectDir, 'out', artifactName), output);
    } finally {
        await fs.rm(projectDir, { recursive: true, force: true, maxRetries: 3 });
    }
}

module.exports = { buildWindows };
