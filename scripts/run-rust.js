const { spawnSync } = require('node:child_process');
const os = require('node:os');
const path = require('node:path');

// Keep an explicitly selected toolchain first. Tauri also needs cargo on its own PATH.
const cargoHome = process.env.CARGO_HOME || path.join(os.homedir(), '.cargo');
const cargoBin = path.resolve(cargoHome, 'bin');
process.env.PATH = [process.env.PATH, cargoBin].filter(Boolean).join(path.delimiter);

const [tool, ...args] = process.argv.slice(2);
if (tool !== 'cargo' && tool !== 'tauri') {
    console.error('Usage: node scripts/run-rust.js <cargo|tauri> [...args]');
    process.exit(1);
}

const desktop = tool === 'tauri';
const root = path.resolve(__dirname, '..');
const result = spawnSync(
    desktop ? process.execPath : 'cargo',
    desktop ? [require.resolve('@tauri-apps/cli/tauri.js'), ...args] : args,
    { cwd: desktop ? path.join(root, 'rust/apps/desktop') : root, stdio: 'inherit' }
);

if (result.error) {
    if (!desktop && result.error.code === 'ENOENT') {
        console.error(`在 PATH 和 ${cargoBin} 中找不到 cargo。请安装 Rust stable 或检查 CARGO_HOME。`);
    } else {
        console.error(result.error.message);
    }
}
process.exitCode = result.status ?? 1;
