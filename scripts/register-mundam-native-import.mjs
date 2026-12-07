import { createHash, randomUUID } from 'node:crypto';
import { link, lstat, mkdir, open, rename, unlink } from 'node:fs/promises';
import { homedir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';
import { readBounded } from './lib/import-client-storage.mjs';
import { discoveryPath } from './lib/import-discovery.mjs';

const name = 'com.mundam.import_bridge';
const firefoxId = 'mundam-import-bridge-test@example.invalid';
const browserDirectories = {
    chrome: ['Google', 'Chrome'],
    chromium: ['Chromium'],
    edge: ['Microsoft Edge'],
    firefox: ['Mozilla']
};
const runtimeFiles = [
    'mundam-native-import.mjs',
    'lib/import-client-storage.mjs',
    'lib/import-discovery.mjs',
    'lib/import-http.mjs',
    'lib/import-session.mjs',
    'lib/native-import-bridge.mjs',
    'lib/native-message-frames.mjs'
];
const helperSource = new URL(
    '../src-tauri/target/macos-import-client/mundam-import-keychain',
    import.meta.url
);

const shellArgument = value => "'" + value.replaceAll("'", "'\\''") + "'";

/** Describes the per-user development registration and the launcher it owns. */
export function nativeRegistration({
    browser,
    extensionId,
    discovery,
    profile,
    userDirectory = homedir(),
    runtime
}) {
    if (!Object.hasOwn(browserDirectories, browser))
        throw new Error('Choose chrome, chromium, edge or firefox.');
    const firefox = browser === 'firefox';
    if (
        firefox ? extensionId && extensionId !== firefoxId : !/^[a-p]{32}$/.test(extensionId ?? '')
    ) {
        throw new Error(
            firefox
                ? 'Use the Firefox fixture ID.'
                : 'Provide the exact 32-character browser extension ID.'
        );
    }
    const origin = `chrome-extension://${extensionId}/`;
    const support = join(userDirectory, 'Library', 'Application Support');
    const manifestPath = join(
        support,
        ...browserDirectories[browser],
        'NativeMessagingHosts',
        `${name}.json`
    );
    const installDirectory = join(support, 'com.marcusmaia.mundam', 'native-messaging', browser);
    const launcherPath = join(installDirectory, 'mundam-native-import');
    const helperPath = join(installDirectory, 'mundam-import-keychain');
    const manifest = {
        name,
        description: 'Mundam development import bridge',
        path: launcherPath,
        type: 'stdio',
        ...(firefox ? { allowed_extensions: [firefoxId] } : { allowed_origins: [origin] })
    };
    const workingTreeEntry = fileURLToPath(new URL('./mundam-native-import.mjs', import.meta.url));
    const originCheck = firefox
        ? ''
        : `if [ "\$1" != ${shellArgument(origin)} ]; then exit 1; fi\n`;
    const makePrefix = (entrypoint, helperArgs = []) => {
        const args = [
            process.execPath,
            entrypoint,
            '--discovery-path',
            discovery,
            ...helperArgs,
            '--profile'
        ];
        return `#!/bin/sh\n${originCheck}exec ${args.map(shellArgument).join(' ')} `;
    };
    const runtimeDirectory = generation => join(installDirectory, 'runtime', generation);
    const installedPrefix = generation =>
        makePrefix(join(runtimeDirectory(generation), 'mundam-native-import.mjs'), [
            '--keychain-helper',
            helperPath
        ]);
    const workingTreePrefix = makePrefix(workingTreeEntry);
    const launcherPrefix = runtime ? installedPrefix(runtime.generation) : workingTreePrefix;
    const profileArgument = `${shellArgument(profile)}\n`;
    return {
        manifest: {
            path: manifestPath,
            contents: JSON.stringify(manifest, null, 2) + '\n',
            mode: 0o600
        },
        launcher: {
            path: launcherPath,
            contents: launcherPrefix + profileArgument,
            workingTreePrefix,
            installedPrefix,
            profileArgument,
            mode: 0o700
        },
        runtimeFiles: runtime
            ? [
                  { path: helperPath, contents: runtime.helper, mode: 0o700 },
                  ...runtime.modules.map(({ name, contents }) => ({
                      path: join(runtimeDirectory(runtime.generation), name),
                      contents,
                      mode: 0o600
                  }))
              ]
            : []
    };
}

async function readRegistrationFile({ path, mode }) {
    try {
        const metadata = await lstat(path);
        if (
            !metadata.isFile() ||
            metadata.uid !== process.getuid() ||
            (metadata.mode & 0o777) !== mode
        ) {
            throw new Error(`Another registration or launcher already owns ${path}.`);
        }
        return await readBounded(path, 512 * 1024);
    } catch (error) {
        if (error.code === 'ENOENT') return null;
        throw error;
    }
}

const sameContents = (actual, expected) => actual?.equals(Buffer.from(expected)) ?? false;

async function existsAsExpected(file) {
    const existing = await readRegistrationFile(file);
    if (existing === null) return false;
    if (!sameContents(existing, file.contents)) {
        throw new Error(`Another registration or launcher already owns ${file.path}.`);
    }
    return true;
}

function hasManagedProfile(launcher, existing, matchProfile = false) {
    const contents = existing.toString();
    const generation = /\/runtime\/([a-f0-9]{64})\/mundam-native-import\.mjs'/.exec(contents)?.[1];
    const prefix = generation ? launcher.installedPrefix(generation) : launcher.workingTreePrefix;
    if (!contents.startsWith(prefix)) return false;
    const argument = contents.slice(prefix.length);
    if (matchProfile) return argument === launcher.profileArgument;
    // Match exactly one shell-quoted absolute path, as emitted by shellArgument.
    const quotedPath = /^'\/(?:[^']|'\\'')*'\n$/.exec(argument);
    return quotedPath?.[0] === argument;
}

async function publishFile(file, previous = null) {
    if (previous === null && (await existsAsExpected(file))) return;
    await mkdir(dirname(file.path), { recursive: true, mode: 0o700 });
    const temporary = `${file.path}.${randomUUID()}.tmp`;
    const handle = await open(temporary, 'wx', 0o600);
    try {
        try {
            await handle.writeFile(file.contents);
            await handle.chmod(file.mode);
            await handle.sync();
        } finally {
            await handle.close();
        }
        if (previous !== null) {
            const current = await readRegistrationFile(file);
            if (sameContents(current, file.contents)) return;
            if (!sameContents(current, previous)) {
                throw new Error(`The registration changed while updating ${file.path}.`);
            }
            await rename(temporary, file.path);
        } else {
            await link(temporary, file.path);
        }
    } catch (error) {
        if (error.code !== 'EEXIST' || !(await existsAsExpected(file))) throw error;
    } finally {
        await unlink(temporary).catch(error => {
            if (error.code !== 'ENOENT') throw error;
        });
    }
}

/** Installs the launcher before the manifest or removes only matching development files. */
export async function applyRegistration(registration, action) {
    const { manifest, launcher, runtimeFiles: modules } = registration;
    const manifestExists = await existsAsExpected(manifest);
    if (action === 'remove') {
        const existingLauncher = await readRegistrationFile(launcher);
        if (existingLauncher && !hasManagedProfile(launcher, existingLauncher, true)) {
            throw new Error(`Another registration or launcher already owns ${launcher.path}.`);
        }
        if (manifestExists) await unlink(manifest.path);
        if (existingLauncher) await unlink(launcher.path);
        return;
    }
    if (action !== 'install') throw new Error('Choose install, remove or preview.');
    const existingLauncher = manifestExists ? await readRegistrationFile(launcher) : null;
    if (existingLauncher && !sameContents(existingLauncher, launcher.contents)) {
        if (!hasManagedProfile(launcher, existingLauncher)) {
            throw new Error(`Another registration or launcher already owns ${launcher.path}.`);
        }
    }
    for (const file of modules) await publishFile(file);
    await publishFile(launcher, existingLauncher);
    await publishFile(manifest);
}

async function readRuntime() {
    const modules = await Promise.all(
        runtimeFiles.map(async name => ({
            name,
            contents: await readBounded(fileURLToPath(new URL(name, import.meta.url)), 512 * 1024)
        }))
    );
    const helper = await readBounded(fileURLToPath(helperSource), 512 * 1024).catch(error => {
        if (error.code === 'ENOENT')
            throw new Error(
                'Build the macOS Keychain helper with npm run build:import-keychain:macos.'
            );
        throw error;
    });
    const hash = createHash('sha256');
    for (const { name, contents } of modules)
        hash.update(name).update('\0').update(contents).update('\0');
    return { generation: hash.digest('hex'), modules, helper };
}

async function main() {
    if (process.platform !== 'darwin') throw new Error('This registrar requires macOS.');
    const { values } = parseArgs({
        options: {
            action: { type: 'string', default: 'preview' },
            browser: { type: 'string' },
            'extension-id': { type: 'string' },
            'discovery-path': { type: 'string' },
            profile: { type: 'string' }
        }
    });
    const discovery = values['discovery-path']
        ? resolve(values['discovery-path'])
        : discoveryPath();
    const profile = values.profile
        ? resolve(values.profile)
        : join(dirname(discovery), 'import-browser.v1.keychain');
    const registration = nativeRegistration({
        browser: values.browser,
        extensionId: values['extension-id'],
        discovery,
        profile,
        runtime: values.action === 'install' ? await readRuntime() : undefined
    });
    if (values.action === 'preview') {
        process.stdout.write(registration.manifest.contents);
        return;
    }
    await applyRegistration(registration, values.action);
    console.log(registration.manifest.path);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
    try {
        await main();
    } catch (error) {
        console.error(error.message);
        process.exitCode = 1;
    }
}
