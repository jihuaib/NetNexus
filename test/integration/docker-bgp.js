const { spawnSync } = require('node:child_process');
const path = require('node:path');

const cwd = path.resolve(__dirname, '../..');
const image = 'netnexus-bgp-interop:local';
const settings = [
    'CI',
    'E2E_PORT',
    'GOBGP_BMP_E2E_TIMEOUT_MS',
    'GOBGP_BMP_ROUTES_PER_FAMILY',
    'GOBGP_BGP_LARGE_ROUTES',
    'BGP_MVPN_LARGE_ROUTES'
];

function docker(args) {
    const result = spawnSync('docker', args, { cwd, stdio: 'inherit' });
    if (result.error) console.error(result.error.message);
    if (result.status !== 0) process.exit(result.status ?? 1);
}

const info = spawnSync('docker', ['info', '--format', '{{.OSType}}'], { cwd, encoding: 'utf8' });
if (info.error || info.status !== 0 || info.stdout.trim() !== 'linux') {
    console.error('BGP 互通测试需要运行中的 Docker 和 Linux 容器。请检查 Docker Desktop 或 Docker Engine。');
    if (info.stderr) console.error(info.stderr.trim());
    process.exit(1);
}

console.log('构建 BGP 互通测试镜像，首次运行需要下载依赖。');
docker(['build', '--load', '-t', image, '-f', 'test/integration/bgp.Dockerfile', '.']);
docker([
    'run',
    '--rm',
    '--init',
    '--network=none',
    '--shm-size=1g',
    // Docker uses the capability list to permit unshare/setns. The image runs as an unprivileged user.
    '--cap-drop=ALL',
    '--cap-add=SYS_ADMIN',
    '--security-opt=no-new-privileges',
    ...settings.map(name => `--env=${name}`),
    image,
    ...process.argv.slice(2)
]);
