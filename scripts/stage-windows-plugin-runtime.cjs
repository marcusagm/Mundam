const { spawnSync } = require('node:child_process');
const { copyFileSync, renameSync, rmSync, writeFileSync } = require('node:fs');
const { dirname, join } = require('node:path');
const { randomUUID } = require('node:crypto');
const { readSigningSettings, sha256, signArtifact, workerPath } = require('./sign-windows-artifact.cjs');

function publishWorker(source, destination, receipt, sign) {
    const pending = join(dirname(dirname(destination)), `mundam-worker.${randomUUID()}.pending.exe`);
    try {
        copyFileSync(source, pending);
        if (receipt) sign(pending);
        const digest = receipt && sha256(pending);
        renameSync(pending, destination);
        if (receipt) writeFileSync(receipt, `${digest}\n`, { flag: 'wx' });
    } finally {
        rmSync(pending, { force: true });
    }
}

function stage() {
    const target = process.env.TAURI_ENV_TARGET_TRIPLE || 'x86_64-pc-windows-msvc';
    const receipt = process.env.MUNDAM_SIGNED_WORKER_RECEIPT;
    if (process.platform !== 'win32' || target !== 'x86_64-pc-windows-msvc') {
        if (receipt) throw new Error('The signed plugin runtime requires Windows x64/MSVC.');
        return;
    }
    const settings = receipt && readSigningSettings();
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

    publishWorker(join(artifacts, target, 'release', 'mundam-runtime-probe.exe'), workerPath, receipt, path => signArtifact(path, settings));
    console.log('Prepared the Windows x64 plugin worker resource.');
}

if (require.main === module) stage();

module.exports = { publishWorker };
