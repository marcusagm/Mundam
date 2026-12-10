import { X509Certificate } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { openSync } from 'node:fs';
import { createInterface } from 'node:readline/promises';
import { setTimeout as pause } from 'node:timers/promises';
import { ReadStream } from 'node:tty';
import { digest, exchange } from './lib/import-transport-probe.mjs';
import { discoveryPath, loopbackPort, readDiscovery } from './lib/import-discovery.mjs';
import { checkImportStaging, checkImportStagingQuota } from './lib/check-import-staging.mjs';
import { checkImportPublication } from './lib/check-import-publication.mjs';

async function readInvitation() {
    const chunks = [];
    let length = 0;
    for await (const chunk of process.stdin) {
        length += chunk.length;
        if (length > 16 * 1024) throw new Error('Invitation exceeds the size limit.');
        chunks.push(chunk);
    }
    let invitation;
    try {
        invitation = JSON.parse(Buffer.concat(chunks).toString('utf8').trim());
    } catch {
        throw new Error('Expected a JSON invitation on standard input.');
    }
    if (
        invitation?.version !== 1 ||
        typeof invitation.url !== 'string' ||
        !/^[a-f0-9]{64}$/.test(invitation.code) ||
        !Number.isSafeInteger(invitation.expiresAt)
    ) {
        throw new Error('Invalid invitation.');
    }
    return invitation;
}

async function checkPairing() {
    const invitation = await readInvitation();
    const port = loopbackPort(invitation.url);
    if (!port) {
        throw new Error('Expected an HTTPS IPv4 loopback endpoint with an explicit port.');
    }
    if (Date.now() >= invitation.expiresAt * 1000) throw new Error('Invitation expired.');
    const certificate = new X509Certificate(Buffer.from(invitation.certificateDer, 'base64'));
    const pin = digest(certificate.publicKey.export({ format: 'der', type: 'spki' }));
    if (pin !== invitation.publicKeySha256)
        throw new Error('The certificate does not match the invitation fingerprint.');
    const identity = { certificate: certificate.toString(), pin };
    let server = { port };
    const post = (path, payload) =>
        exchange(server, identity, 'POST', path, {
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify(payload)
        });
    const verifyPairingDenial = process.argv.find(argument =>
        argument.startsWith('--verify-pairing-denial=')
    );
    if (verifyPairingDenial) {
        await checkPairingDenial(post, invitation, verifyPairingDenial.split('=')[1]);
        return;
    }
    const verifyStaging = process.argv.includes('--verify-staging');
    const verifyStagingQuota = process.argv.includes('--verify-staging-quota');
    const collisionOption = process.argv.find(argument =>
        argument.startsWith('--verify-collision-with=')
    );
    const collisionFileName = collisionOption?.slice('--verify-collision-with='.length);
    if (collisionOption && !collisionFileName) throw new Error('Supply the existing PNG name.');
    const verifyRevocationBeforePublication = process.argv.includes(
        '--verify-revocation-before-publication'
    );
    const verifyMixedPublication = process.argv.includes('--verify-mixed-publication');
    const verifyUnlinkedDestination = process.argv.includes('--verify-unlinked-destination');
    const verifyPublication =
        process.argv.includes('--verify-publication') ||
        collisionFileName ||
        verifyRevocationBeforePublication ||
        verifyMixedPublication ||
        verifyUnlinkedDestination;
    const verifyDefault = process.argv.includes('--verify-default');
    const verifyCatalog = process.argv.includes('--verify-catalog');
    const verifyRotation = process.argv.includes('--verify-rotation');
    const verifyRevocation = process.argv.includes('--verify-revocation');
    const verifyReconnection = process.argv.includes('--verify-reconnect');
    if (verifyRevocation && verifyReconnection) {
        throw new Error('Run the reconnect and revocation checks separately.');
    }
    if (
        verifyRevocationBeforePublication &&
        (collisionFileName || verifyRevocation || verifyReconnection || verifyMixedPublication)
    ) {
        throw new Error('Run the revocation-before-publication check separately.');
    }
    if (verifyMixedPublication && collisionFileName) {
        throw new Error('Run the mixed-publication and collision checks separately.');
    }
    if (
        verifyUnlinkedDestination &&
        (collisionFileName || verifyRevocationBeforePublication || verifyMixedPublication)
    ) {
        throw new Error('Run the unlinked-destination check separately.');
    }
    const scopes =
        verifyStaging || verifyStagingQuota || verifyPublication
            ? ['folders.read', 'assets.import']
            : ['folders.read', 'tags.read'];
    const clientName = verifyRevocationBeforePublication
        ? 'Mundam pre-publication revocation check'
        : verifyRotation
          ? 'Mundam credential rotation check'
          : verifyUnlinkedDestination
            ? 'Mundam unlinked destination check'
            : 'Mundam pairing check';
    const request = await post('/v1/pairing/requests', {
        code: invitation.code,
        clientName,
        scopes
    });
    if (request.status !== 202) throw new Error(`Pairing request returned HTTP ${request.status}.`);
    console.log('Pairing requested. Review the request and choose its permissions in Mundam.');
    while (Date.now() < invitation.expiresAt * 1000) {
        await pause(3000);
        const claim = await post('/v1/pairing/claims', request.data);
        if (claim.status === 401) continue;
        if (claim.status === 429) {
            await pause(15000);
            continue;
        }
        if (claim.status !== 201) throw new Error(`Pairing claim returned HTTP ${claim.status}.`);
        const token = claim.data.bearer;
        const fetchCatalog = path => exchange(server, identity, 'GET', path, { token });
        const read = async path => {
            const response = await fetchCatalog(path);
            if (response.status !== 200)
                throw new Error(`Catalog read returned HTTP ${response.status}.`);
            return response.data;
        };
        const capabilities = await read('/v1/capabilities');
        console.log('Paired. Granted scopes:', capabilities.grants.join(', '));
        const roots = capabilities.grants.includes('folders.read')
            ? (await read('/v1/folders')).items
            : [];
        if (capabilities.grants.includes('folders.read'))
            console.log(`Visible roots: ${roots.length}`);
        if (capabilities.grants.includes('tags.read'))
            console.log(`Tags on the first page: ${(await read('/v1/tags')).items.length}`);
        if (verifyDefault) {
            await checkImportDefault(read, roots);
        }
        if (verifyCatalog) {
            await checkCatalogPages(read, fetchCatalog, roots);
        }
        if (verifyStaging) {
            if (!capabilities.grants.includes('assets.import'))
                throw new Error('Staging check requires the assets.import grant.');
            if (!roots.length) throw new Error('Staging check requires a granted indexed root.');
            if (!capabilities.uploadsAvailable) throw new Error('Staging is unavailable.');
            const reconnect = verifyReconnection
                ? async () => {
                      server = await verifyReconnect(server, identity, token, true);
                      return server;
                  }
                : undefined;
            await checkImportStaging(server, identity, token, roots[0].id, reconnect);
        }
        if (verifyStagingQuota) {
            if (!capabilities.grants.includes('assets.import') || !capabilities.uploadsAvailable)
                throw new Error('Quota check requires the assets.import grant and staging.');
            if (roots.length !== 1 || roots[0].name !== 'Raiz I04 Cota ARM64')
                throw new Error('Grant only the disposable root Raiz I04 Cota ARM64.');
            await checkImportStagingQuota(server, identity, token, roots[0].id);
        }
        if (verifyPublication) {
            if (!capabilities.grants.includes('assets.import'))
                throw new Error('Publication check requires the assets.import grant.');
            if (
                !capabilities.publicationAvailable ||
                !capabilities.mediaTypes.includes('image/png')
            )
                throw new Error('PNG publication is unavailable in this Mundam instance.');
            if (roots.length !== 1)
                throw new Error('Publication check requires exactly one granted test root.');
            if (verifyUnlinkedDestination) {
                if (roots[0].name !== 'Raiz I05 para desvincular') {
                    throw new Error('Grant only the disposable root Raiz I05 para desvincular.');
                }
                if ((await read('/v1/import-default')).folderId !== roots[0].id) {
                    throw new Error(
                        'Set the granted disposable root as the default import folder.'
                    );
                }
            }
            await checkImportPublication(server, identity, token, roots[0].id, {
                collisionFileName,
                verifyMixedPublication,
                waitForRevocation: verifyRevocationBeforePublication
                    ? () => checkRevocation(server, identity, token, clientName)
                    : undefined,
                waitForUnlink: verifyUnlinkedDestination ? () => waitForUnlink(read) : undefined
            });
        }
        if (verifyReconnection && !verifyStaging) {
            await verifyReconnect(server, identity, token);
        }
        const currentToken = verifyRotation
            ? await checkRotation(server, identity, claim.data, capabilities.grants, roots)
            : token;
        if (verifyRevocation) {
            await checkRevocation(server, identity, currentToken, clientName);
        }
        return;
    }
    throw new Error('The request was not approved before the invitation expired.');
}

async function waitForUnlink(read) {
    console.log('Unlink the disposable root in Mundam. Keep local connections on.');
    const deadline = Date.now() + 120_000;
    while (Date.now() < deadline) {
        const [{ items }, preference] = await Promise.all([
            read('/v1/folders'),
            read('/v1/import-default')
        ]);
        if (items.length === 0 && preference.folderId === null) {
            console.log('Unlinked root and unavailable default verified.');
            return;
        }
        await pause(2000);
    }
    throw new Error('The root was still available after two minutes.');
}

async function checkCatalogPages(read, fetchCatalog, roots) {
    const root = roots[0];
    if (roots.length !== 1 || !root?.id || !root.hasChildren || Object.hasOwn(root, 'path')) {
        throw new Error('Catalog check requires exactly one granted root with indexed children.');
    }
    async function readTwoPages(route) {
        const first = await read(route);
        if (first.items.length !== 1 || !first.nextCursor) {
            throw new Error('Expected one item and a continuation in the first catalog page.');
        }
        const continuation = `${route}&cursor=${encodeURIComponent(first.nextCursor)}`;
        const second = await read(continuation);
        if (second.items.length !== 1 || second.nextCursor) {
            throw new Error('Expected one item and no continuation in the second catalog page.');
        }
        return { items: [...first.items, ...second.items], continuation };
    }
    const children = await readTwoPages(
        `/v1/folders?limit=1&parentId=${encodeURIComponent(root.id)}`
    );
    const childNames = children.items.map(({ name }) => name).sort();
    if (
        !isDeepStrictEqual(childNames, ['I03 Azul', 'I03 Verde']) ||
        children.items.some(item => item.parentId !== root.id || Object.hasOwn(item, 'path'))
    ) {
        throw new Error(
            'Folder pages did not contain only the expected children of the granted root.'
        );
    }
    console.log('Folder hierarchy verified across two pages without physical paths.');
    const tags = await readTwoPages('/v1/tags?limit=1&query=I03%20Prova');
    if (
        !isDeepStrictEqual(tags.items.map(({ name }) => name).sort(), [
            'I03 Prova Azul',
            'I03 Prova Verde'
        ])
    ) {
        throw new Error('Tag pages did not contain the two expected filtered tags.');
    }
    console.log('Tag filter and pagination verified.');
    await confirmDesktopAction(
        'Rename I03 Prova Verde to I03 Prova Alterada in Mundam, then press Enter here. '
    );
    const stale = await fetchCatalog(tags.continuation);
    if (stale.status !== 409 || stale.data?.error?.code !== 'CURSOR_EXPIRED') {
        throw new Error('The old tag cursor did not return HTTP 409 CURSOR_EXPIRED.');
    }
    const updated = await read('/v1/tags?query=I03%20Prova%20Alterada');
    if (updated.items.length !== 1 || updated.items[0].name !== 'I03 Prova Alterada') {
        throw new Error('A fresh tag query did not return the renamed tag.');
    }
    console.log('Tag cursor expired after the rename (HTTP 409); a fresh query saw the update.');
}

async function confirmDesktopAction(prompt) {
    const input = new ReadStream(openSync('/dev/tty', 'r'));
    const terminal = createInterface({ input, output: process.stdout });
    try {
        await terminal.question(prompt);
    } finally {
        terminal.close();
        input.destroy();
    }
}

async function checkRotation(server, identity, credential, grants, roots) {
    if (!grants.includes('folders.read') || roots.length !== 1) {
        throw new Error('Rotation check requires folder read access and exactly one granted root.');
    }
    const rotated = await exchange(server, identity, 'POST', '/v1/credentials/rotate', {
        token: credential.bearer
    });
    if (rotated.status !== 200) throw new Error(`Rotation returned HTTP ${rotated.status}.`);
    const replacement = rotated.data;
    if (
        !replacement?.bearer ||
        replacement.bearer === credential.bearer ||
        replacement.clientId !== credential.clientId
    ) {
        throw new Error('Rotation did not return a new credential for the same client.');
    }
    const read = (route, token) => exchange(server, identity, 'GET', route, { token });
    const previous = await read('/v1/capabilities', credential.bearer);
    if (previous.status !== 401)
        throw new Error(`Previous credential returned HTTP ${previous.status}.`);
    console.log('Previous credential refused (HTTP 401).');
    const current = await read('/v1/capabilities', replacement.bearer);
    const folders = await read('/v1/folders', replacement.bearer);
    if (
        current.status !== 200 ||
        folders.status !== 200 ||
        !isDeepStrictEqual(current.data.grants, grants) ||
        !isDeepStrictEqual(
            folders.data.items.map(({ id }) => id),
            roots.map(({ id }) => id)
        )
    ) {
        throw new Error('The replacement credential did not retain the original grants and root.');
    }
    console.log('Replacement credential accepted with the same client, grants and root.');
    return replacement.bearer;
}

async function checkPairingDenial(post, invitation, mode) {
    if (mode !== 'declined' && mode !== 'expired') {
        throw new Error('Expected a pairing denial mode of declined or expired.');
    }
    const expiresAt = invitation.expiresAt * 1000;
    const request = await post('/v1/pairing/requests', {
        code: invitation.code,
        clientName: `Mundam ${mode} pairing check`,
        scopes: ['folders.read']
    });
    if (request.status !== 202) throw new Error(`Pairing request returned HTTP ${request.status}.`);
    if (mode === 'declined') {
        await confirmDesktopAction('Click Decline in Mundam, then press Enter here. ');
    } else {
        const wait = Math.max(0, expiresAt - Date.now());
        console.log(`Leave the request pending in Mundam for ${Math.ceil(wait / 1000)} seconds.`);
        await pause(wait + 1000);
    }
    const claim = await post('/v1/pairing/claims', request.data);
    if (claim.status !== 401) throw new Error(`Pairing claim returned HTTP ${claim.status}.`);
    if (mode === 'declined' && Date.now() >= expiresAt) {
        throw new Error('The invitation expired during the decline check. Try a fresh invitation.');
    }
    console.log(`Claim for the ${mode} request was refused (HTTP 401).`);
}

async function checkImportDefault(read, roots) {
    if (roots.length !== 1 || !roots[0].id || Object.hasOwn(roots[0], 'path')) {
        throw new Error(
            'The default-folder check requires exactly one granted root without a path.'
        );
    }
    const grantedRootId = roots[0].id;
    const steps = [
        [
            'Set the default import folder to the granted root.',
            grantedRootId,
            'Granted default verified.'
        ],
        [
            'Set the default to the other indexed root.',
            null,
            'Default outside the grant is hidden.'
        ],
        ['Set the default back to the granted root.', grantedRootId, 'Granted default restored.'],
        ['Clear the default import folder.', null, 'Cleared default verified.']
    ];
    for (const [instruction, expected, confirmation] of steps) {
        console.log(instruction);
        const deadline = Date.now() + 120_000;
        let folderId;
        do {
            const preference = await read('/v1/import-default');
            folderId = preference.folderId;
            if (
                Object.keys(preference).length !== 1 ||
                (folderId !== null && folderId !== grantedRootId)
            ) {
                throw new Error('The default-folder response exposed unexpected data.');
            }
            if (folderId === expected) break;
            await pause(2000);
        } while (Date.now() < deadline);
        if (folderId !== expected)
            throw new Error('The default folder did not change within two minutes.');
        console.log(confirmation);
    }
}

async function checkRevocation(server, identity, token, clientName) {
    console.log(`Revoke ${clientName} in Connected applications.`);
    const deadline = Date.now() + 90_000;
    while (Date.now() < deadline) {
        await pause(2000);
        const response = await exchange(server, identity, 'GET', '/v1/capabilities', { token });
        if (response.status === 401) {
            console.log('Revocation verified: the original credential was refused.');
            return;
        }
        if (response.status === 429) {
            await pause(5000);
        } else if (response.status !== 200) {
            throw new Error(`Revocation check returned HTTP ${response.status}.`);
        }
    }
    throw new Error('The application was still authorized after 90 seconds.');
}

async function verifyReconnect(server, identity, token, restartForStaging = false) {
    const override = process.argv.find(argument => argument.startsWith('--discovery-path='));
    const path = override?.slice('--discovery-path='.length) || discoveryPath();
    const current = await readDiscovery(path, identity.pin);
    if (!current || current.port !== server.port)
        throw new Error('Discovery did not report the active endpoint.');
    console.log(
        restartForStaging
            ? 'Discovery verified. Quit and reopen Mundam, then turn on connections to resume staging.'
            : 'Discovery verified. Disable and enable the API in Mundam to check reconnection.'
    );
    const deadline = Date.now() + 120_000;
    while (Date.now() < deadline) {
        await pause(1000);
        const discovered = await readDiscovery(path, identity.pin);
        if (!discovered || discovered.instanceId === current.instanceId) continue;
        const response = await exchange(discovered, identity, 'GET', '/v1/capabilities', { token });
        if (response.status !== 200) throw new Error(`Reconnect returned HTTP ${response.status}.`);
        console.log('Reconnected using discovery and the original verified identity.');
        return discovered;
    }
    throw new Error('No new instance was discovered within two minutes.');
}

try {
    await checkPairing();
} catch (error) {
    console.error(error instanceof Error ? error.message : 'Pairing check failed.');
    process.exitCode = 1;
}
