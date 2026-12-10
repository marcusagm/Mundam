const { execFileSync, spawnSync } = require('node:child_process');
const { createHash, generateKeyPairSync } = require('node:crypto');
const {
    copyFileSync,
    mkdirSync,
    mkdtempSync,
    readFileSync,
    rmSync,
    writeFileSync
} = require('node:fs');
const { tmpdir } = require('node:os');
const { join } = require('node:path');

const root = join(__dirname, '..');
const desktop = join(root, 'src-tauri');
const sdk = join(root, 'sdk', 'plugins');
const runtime = join(root, 'sdk', 'plugins', 'runtime-probe');
const reference = join(sdk, 'v1', 'examples', 'wit-preview-check');
const productName = 'Mundam Worker Pilot ARM64';
const identifier = 'com.marcusmaia.mundam.aceite-worker-arm64';
const helperDestination = 'Helpers/Mundam Worker.app';
const fixturesDestination = 'Resources/Worker Pilot Fixtures';
const referencePackageName = 'Image histogram ARM64 Pilot.mundam-plugin';
const publisher = 'org.mundam.acceptance.worker';
const executable = 'Contents/MacOS/mundam-worker';

function execute(command, args, cwd = root) {
    execFileSync(command, args, { cwd, stdio: 'inherit' });
}

function requireArm64(path) {
    const architectures = execFileSync('/usr/bin/lipo', ['-archs', path], {
        encoding: 'utf8'
    }).trim();
    if (architectures !== 'arm64') throw new Error(`Expected an ARM64 Mach-O at ${path}.`);
}

function digest(path) {
    return createHash('sha256').update(readFileSync(path)).digest('hex');
}

function signedCdhash(path) {
    const signature = spawnSync('/usr/bin/codesign', ['--display', '--verbose=4', path], {
        encoding: 'utf8'
    });
    if (signature.error) throw signature.error;
    const match = /^CDHash=([0-9a-f]{40})$/m.exec(signature.stderr);
    if (signature.status !== 0 || !match) {
        throw new Error(`Could not read the signed worker CDHash at ${path}.`);
    }
    return match[1];
}

function stageHelper(directory) {
    const manifest = join(runtime, 'Cargo.toml');
    const artifacts = join(runtime, 'target');
    execute('cargo', [
        'build',
        '--locked',
        '--release',
        '--manifest-path',
        manifest,
        '--target-dir',
        artifacts,
        '--features',
        'macos-boundary',
        '--bin',
        'mundam-runtime-probe'
    ]);
    const buildOutput = join(artifacts, 'release', 'mundam-runtime-probe');
    requireArm64(buildOutput);

    const helper = join(directory, 'Mundam Worker.app');
    mkdirSync(join(helper, 'Contents', 'MacOS'), { recursive: true });
    copyFileSync(buildOutput, join(helper, executable));
    writeFileSync(
        join(helper, 'Contents', 'Info.plist'),
        `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>${identifier}.helper</string>
  <key>CFBundleExecutable</key><string>mundam-worker</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>1</string>
</dict></plist>
`
    );
    const entitlements = join(directory, 'helper.entitlements.plist');
    writeFileSync(
        entitlements,
        `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>com.apple.security.app-sandbox</key><true/>
</dict></plist>
`
    );
    execute('/usr/bin/codesign', [
        '--force',
        '--sign',
        '-',
        '--entitlements',
        entitlements,
        helper
    ]);
    execute('/usr/bin/codesign', ['--verify', '--strict', helper]);
    return helper;
}

function stageReferencePackage(directory) {
    execute(
        'cargo',
        [
            'build',
            '--locked',
            '--release',
            '--target',
            'wasm32-unknown-unknown',
            '--features',
            'histogram-reference',
            '--target-dir',
            'target/histogram-reference'
        ],
        reference
    );
    execute(process.execPath, ['--test', 'histogram-reference.test.mjs'], reference);
    const manifest = JSON.parse(readFileSync(join(reference, 'manifest.json'), 'utf8'));
    manifest.id = `${publisher}.histogram`;
    manifest.publisher = publisher;
    manifest.name = 'Image histogram ARM64 Pilot';
    manifest.targets = [{ platform: 'mac', architecture: 'arm64' }];
    manifest.optionalPermissions = [];
    const authoring = join(directory, 'reference');
    mkdirSync(join(authoring, 'assets'), { recursive: true });
    const manifestPath = join(authoring, 'manifest.json');
    writeFileSync(manifestPath, JSON.stringify(manifest));
    copyFileSync(join(reference, manifest.icon), join(authoring, manifest.icon));
    copyFileSync(
        join(
            reference,
            'target/histogram-reference/wasm32-unknown-unknown/release/image-histogram-reference.component.wasm'
        ),
        join(authoring, 'worker.wasm')
    );

    const key = join(authoring, 'editor.der');
    const { privateKey } = generateKeyPairSync('ed25519');
    writeFileSync(key, privateKey.export({ type: 'pkcs8', format: 'der' }), {
        mode: 0o600,
        flag: 'wx'
    });
    const sdkCli = ['run', '--locked', '--quiet', '--manifest-path', join(sdk, 'Cargo.toml'), '--'];
    const fingerprint = execFileSync('cargo', [...sdkCli, 'key-fingerprint', key], {
        cwd: root,
        encoding: 'utf8'
    }).trim();
    const fixtures = join(directory, 'fixtures');
    mkdirSync(fixtures);
    const referencePackage = join(fixtures, referencePackageName);
    execute('cargo', [...sdkCli, 'pack', manifestPath, key, referencePackage]);
    rmSync(key);
    writeFileSync(join(fixtures, 'publisher.txt'), `${publisher}\n${fingerprint}\n`);
    return { fixtures, packageDigest: digest(referencePackage) };
}

function build() {
    if (process.platform !== 'darwin' || process.arch !== 'arm64' || process.argv.length !== 2) {
        throw new Error(
            'The plugin worker pilot requires native Apple Silicon and takes no arguments.'
        );
    }
    const directory = mkdtempSync(join(tmpdir(), 'mundam-worker-pilot-'));
    try {
        const helper = stageHelper(directory);
        const expected = digest(join(helper, executable));
        const cdhash = signedCdhash(join(helper, executable));
        const { fixtures, packageDigest } = stageReferencePackage(directory);
        const metadata = execFileSync(
            'cargo',
            ['metadata', '--locked', '--no-deps', '--format-version', '1'],
            {
                cwd: desktop,
                encoding: 'utf8'
            }
        );
        const { target_directory: artifacts } = JSON.parse(metadata);
        const config = {
            productName,
            identifier,
            bundle: {
                macOS: { files: { [helperDestination]: helper, [fixturesDestination]: fixtures } }
            }
        };
        process.env.MUNDAM_MACOS_WORKER_PILOT_CDHASH = cdhash;
        process.env.MUNDAM_MACOS_WORKER_PILOT_PACKAGE_SHA256 = packageDigest;
        execute(process.execPath, [
            join(__dirname, 'tauri.cjs'),
            'build',
            '--debug',
            '--bundles',
            'app',
            '--ci',
            '--no-sign',
            '--features',
            'macos-import-pilot,macos-worker-pilot',
            '--config',
            JSON.stringify(config),
            '--',
            '--locked'
        ]);
        const bundle = join(artifacts, 'debug', 'bundle', 'macos', `${productName}.app`);
        const installedHelper = join(bundle, 'Contents', helperDestination);
        const installedExecutable = join(installedHelper, executable);
        requireArm64(installedExecutable);
        execute('/usr/bin/codesign', ['--verify', '--strict', installedHelper]);
        if (digest(installedExecutable) !== expected) {
            throw new Error('The bundled worker changed after signing.');
        }
        if (
            digest(join(bundle, 'Contents', fixturesDestination, referencePackageName)) !==
            packageDigest
        ) {
            throw new Error('The reference package changed while bundling.');
        }
        execute('/usr/bin/codesign', ['--force', '--sign', '-', bundle]);
        execute('/usr/bin/codesign', ['--verify', '--strict', '--deep', bundle]);
        console.log(
            `macOS worker pilot: ${bundle}\nSigned plugin worker SHA-256: ${expected}\nSigned plugin worker CDHash: ${cdhash}`
        );
    } finally {
        rmSync(directory, { recursive: true, force: true });
    }
}

try {
    build();
} catch (error) {
    console.error(error.message);
    process.exitCode = 1;
}
