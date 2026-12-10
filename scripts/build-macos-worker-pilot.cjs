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

function stageHelper(directory, identifier, qualification) {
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
        qualification ? 'macos-stateless-qualification' : 'macos-boundary',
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
    const signing = ['--force', '--sign', '-'];
    if (!qualification) {
        const entitlements = join(directory, 'helper.entitlements.plist');
        writeFileSync(
            entitlements,
            `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>com.apple.security.app-sandbox</key><true/>
</dict></plist>
`
        );
        signing.push('--entitlements', entitlements);
    }
    execute('/usr/bin/codesign', [...signing, helper]);
    execute('/usr/bin/codesign', ['--verify', '--strict', helper]);
    return helper;
}

function stageFixtures(directory, qualification) {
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
    const fixtures = join(directory, 'fixtures');
    mkdirSync(fixtures);
    const packages = [
        stagePackage(directory, fixtures, {
            publisher,
            packageName: referencePackageName,
            name: 'Image histogram ARM64 Pilot',
            sectionTitle: qualification ? 'Image histogram ARM64 Pilot' : 'Image histogram',
            publisherFile: 'publisher.txt',
            background: false
        })
    ];
    if (qualification) {
        packages.push(
            stagePackage(directory, fixtures, {
                publisher: 'org.mundam.acceptance.second-editor',
                packageName: 'Image histogram ARM64 Second Editor.mundam-plugin',
                name: 'Image histogram ARM64 Second Editor',
                sectionTitle: 'Image histogram ARM64 Second Editor',
                publisherFile: 'publisher-secondary.txt',
                background: true
            })
        );
    }
    return { fixtures, packages };
}

function stagePackage(directory, fixtures, specification) {
    const manifest = JSON.parse(readFileSync(join(reference, 'manifest.json'), 'utf8'));
    manifest.id = `${specification.publisher}.histogram`;
    manifest.publisher = specification.publisher;
    manifest.name = specification.name;
    manifest.targets = [{ platform: 'mac', architecture: 'arm64' }];
    manifest.contributes.inspectorSections[0].title = specification.sectionTitle;
    if (!specification.background) manifest.optionalPermissions = [];
    const authoring = join(directory, specification.publisher);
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
    const output = join(fixtures, specification.packageName);
    execute('cargo', [...sdkCli, 'pack', manifestPath, key, output]);
    rmSync(key);
    writeFileSync(
        join(fixtures, specification.publisherFile),
        `${specification.publisher}\n${fingerprint}\n`
    );
    return { name: specification.packageName, digest: digest(output) };
}

function build() {
    const options = process.argv.slice(2);
    const qualification = options.length === 1 && options[0] === '--qualification';
    if (
        process.platform !== 'darwin' ||
        process.arch !== 'arm64' ||
        (options.length !== 0 && !qualification)
    ) {
        throw new Error(
            'The plugin worker pilot requires native Apple Silicon. Use --qualification for the experimental build.'
        );
    }
    const productName = qualification
        ? 'Mundam Worker Qualification ARM64'
        : 'Mundam Worker Pilot ARM64';
    const identifier = qualification
        ? 'com.marcusmaia.mundam.qualificacao-worker-arm64'
        : 'com.marcusmaia.mundam.aceite-worker-arm64';
    const directory = mkdtempSync(join(tmpdir(), 'mundam-worker-pilot-'));
    try {
        const helper = stageHelper(directory, identifier, qualification);
        const expected = digest(join(helper, executable));
        const cdhash = signedCdhash(join(helper, executable));
        const { fixtures, packages } = stageFixtures(directory, qualification);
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
        delete process.env.MUNDAM_MACOS_WORKER_PILOT_CDHASH;
        delete process.env.MUNDAM_MACOS_WORKER_PILOT_PACKAGE_SHA256;
        delete process.env.MUNDAM_MACOS_WORKER_QUALIFICATION_CDHASH;
        if (qualification) {
            process.env.MUNDAM_MACOS_WORKER_QUALIFICATION_CDHASH = cdhash;
        } else {
            process.env.MUNDAM_MACOS_WORKER_PILOT_CDHASH = cdhash;
            process.env.MUNDAM_MACOS_WORKER_PILOT_PACKAGE_SHA256 = packages[0].digest;
        }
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
        for (const fixture of packages) {
            if (
                digest(join(bundle, 'Contents', fixturesDestination, fixture.name)) !==
                fixture.digest
            ) {
                throw new Error(`The package changed while bundling: ${fixture.name}`);
            }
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
