const { spawnSync } = require('node:child_process');
const { copyFileSync, renameSync, rmSync } = require('node:fs');
const { join } = require('node:path');
const { randomUUID } = require('node:crypto');

const target = process.env.TAURI_ENV_TARGET_TRIPLE || 'x86_64-pc-windows-msvc';

if (process.platform === 'win32' && target === 'x86_64-pc-windows-msvc') {
    const root = join(__dirname, '..');
    const runtime = join(root, 'sdk', 'plugins', 'runtime-probe');
    const artifacts = join(runtime, 'target');
    const build = spawnSync(
        'cargo.exe',
        [
            'build',
            '--locked',
            '--release',
            '--target',
            target,
            '--target-dir',
            artifacts,
            '--features',
            'component-proof',
            '--bin',
            'mundam-runtime-probe',
            '--manifest-path',
            join(runtime, 'Cargo.toml')
        ],
        { cwd: root, stdio: 'inherit' }
    );
    if (build.error) throw build.error;
    if (build.status !== 0) process.exit(build.status ?? 1);

    const resourceRoot = join(root, 'src-tauri', 'resources', 'plugin-runtime');
    const executable = join(resourceRoot, 'windows-x64', 'mundam-worker.exe');
    const pending = join(resourceRoot, `mundam-worker.${randomUUID()}.pending`);
    try {
        copyFileSync(join(artifacts, target, 'release', 'mundam-runtime-probe.exe'), pending);
        renameSync(pending, executable);
    } finally {
        rmSync(pending, { force: true });
    }
    console.log('Prepared the Windows x64 plugin worker resource.');
}
