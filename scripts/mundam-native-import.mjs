import { dirname, join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { loadProfile } from './lib/import-client-storage.mjs';
import { discoveryPath } from './lib/import-discovery.mjs';
import { createSession } from './lib/import-session.mjs';
import { runNativeBridge } from './lib/native-import-bridge.mjs';

let session;
async function send(...request) {
    if (!session) {
        const { values } = parseArgs({
            options: {
                profile: { type: 'string' },
                'discovery-path': { type: 'string' },
                'keychain-helper': { type: 'string' }
            }
        });
        const discovery = values['discovery-path']
            ? resolve(values['discovery-path'])
            : discoveryPath();
        const profileName =
            process.platform === 'darwin'
                ? 'import-browser.v1.keychain'
                : 'import-browser.v1.dpapi';
        const profile = await loadProfile(
            values.profile ? resolve(values.profile) : join(dirname(discovery), profileName),
            values['keychain-helper'] ? resolve(values['keychain-helper']) : undefined
        );
        session = createSession(profile, discovery);
    }
    return session(...request);
}

try {
    await runNativeBridge(process.stdin, process.stdout, send);
} catch {
    console.error('Mundam native bridge closed because its stream could not be read or written.');
    process.exitCode = 1;
}
