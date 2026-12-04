const { spawnSync } = require('node:child_process');
const { createHash } = require('node:crypto');
const { readFileSync, realpathSync, statSync } = require('node:fs');
const { isAbsolute, join, resolve } = require('node:path');

const workerPath = join(
    __dirname,
    '../src-tauri/resources/plugin-runtime/windows-x64/mundam-worker.exe'
);

function readSigningSettings(env = process.env) {
    const executable = env.MUNDAM_WINDOWS_SIGNTOOL;
    const thumbprint = env.MUNDAM_WINDOWS_CERT_THUMBPRINT?.trim().toUpperCase();
    if (
        !executable ||
        !isAbsolute(executable) ||
        !statSync(executable, { throwIfNoEntry: false })?.isFile()
    ) {
        throw new Error('Set MUNDAM_WINDOWS_SIGNTOOL to the absolute SignTool executable path.');
    }
    if (!/^[A-F0-9]{40}$/.test(thumbprint ?? ''))
        throw new Error('Set MUNDAM_WINDOWS_CERT_THUMBPRINT to the certificate thumbprint.');
    let timestamp;
    try {
        timestamp = new URL(env.MUNDAM_WINDOWS_TIMESTAMP_URL ?? '');
    } catch {
        /* Validated below. */
    }
    if (
        !timestamp ||
        !['http:', 'https:'].includes(timestamp.protocol) ||
        timestamp.username ||
        timestamp.password
    ) {
        throw new Error('Set MUNDAM_WINDOWS_TIMESTAMP_URL to an RFC 3161 timestamp service URL.');
    }
    return { executable, thumbprint, timestamp: timestamp.href };
}

function execute(executable, args, env = process.env) {
    const result = spawnSync(executable, args, { env, stdio: 'inherit', windowsHide: true });
    if (result.error) throw result.error;
    if (result.status !== 0)
        throw new Error(`Windows signing command failed (${result.status ?? result.signal}).`);
}

function sha256(path) {
    return createHash('sha256').update(readFileSync(path)).digest('hex');
}

function verifySignature(path, settings, run = execute) {
    run(settings.executable, ['verify', '/pa', '/all', '/tw', path]);
    run(
        'powershell.exe',
        [
            '-NoProfile',
            '-NonInteractive',
            '-Command',
            '$ErrorActionPreference = "Stop"; $signature = Get-AuthenticodeSignature -LiteralPath $env:MUNDAM_VERIFY_SIGNATURE_FILE; if ($signature.Status -ne "Valid" -or $signature.SignerCertificate.Thumbprint -ne $env:MUNDAM_VERIFY_SIGNATURE_CERT -or -not $signature.TimeStamperCertificate) { throw "Expected a valid timestamped signature from the configured certificate." }'
        ],
        {
            ...process.env,
            MUNDAM_VERIFY_SIGNATURE_FILE: path,
            MUNDAM_VERIFY_SIGNATURE_CERT: settings.thumbprint
        }
    );
}

function signArtifact(path, settings, run = execute) {
    run(settings.executable, [
        'sign',
        '/sha1',
        settings.thumbprint,
        '/fd',
        'SHA256',
        '/tr',
        settings.timestamp,
        '/td',
        'SHA256',
        path
    ]);
    verifySignature(path, settings, run);
}

function signForBundler(path, receipt, settings, run = execute, stagedWorker = workerPath) {
    if (realpathSync(path).toLowerCase() === realpathSync(stagedWorker).toLowerCase()) {
        // The NSIS resource must retain the exact signed bytes already bound by Cargo.
        if (sha256(path) !== readFileSync(receipt, 'utf8').trim())
            throw new Error('Bundler worker differs from the image bound by Cargo.');
        verifySignature(path, settings, run);
        return;
    }
    signArtifact(path, settings, run);
}

if (require.main === module) {
    const [artifact] = process.argv.slice(2);
    const receipt = process.env.MUNDAM_SIGNED_WORKER_RECEIPT;
    if (!artifact || !receipt)
        throw new Error('Start signing through the Mundam Windows release command.');
    signForBundler(resolve(artifact), receipt, readSigningSettings());
}

module.exports = { readSigningSettings, signArtifact, signForBundler, sha256, workerPath };
