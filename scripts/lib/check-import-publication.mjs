import { randomUUID } from 'node:crypto';
import { setTimeout as pause } from 'node:timers/promises';
import { digest, exchange } from './import-transport-probe.mjs';

const sampleImage = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGMwn/jhPwAFcwK4lay5QwAAAABJRU5ErkJggg==',
    'base64'
);

/** Exercises publication of a diagnostic PNG in the explicitly granted test folder. */
export async function checkImportPublication(server, identity, token, folderId, options = {}) {
    const { collisionFileName, waitForRevocation, verifyMixedPublication, waitForUnlink } = options;
    const send = async (method, route, expected, options = {}) => {
        const response = await exchange(server, identity, method, route, { token, ...options });
        if (response.status !== expected) {
            throw new Error(
                `Publication expected HTTP ${expected}, received ${response.status} (${response.data?.error?.code ?? 'unknown'}).`
            );
        }
        return response.data;
    };
    const prefix = waitForRevocation
        ? 'mundam-revoked-check'
        : waitForUnlink
          ? 'mundam-unlinked-check'
          : 'mundam-publication-check';
    const suffix = randomUUID().slice(0, 8);
    const fileName = collisionFileName ?? `${prefix}-${suffix}.png`;
    const samples = [{ itemId: 'sample', fileName, bytes: sampleImage }];
    if (verifyMixedPublication) {
        samples.push({
            itemId: 'invalid',
            fileName: `mundam-invalid-media-check-${suffix}.png`,
            bytes: Buffer.from('not a PNG')
        });
    }
    const sha256 = digest(sampleImage);
    const admission = await send('POST', '/v1/imports', 201, {
        headers: { 'content-type': 'application/json', 'idempotency-key': randomUUID() },
        body: JSON.stringify({
            folderId: waitForUnlink ? undefined : folderId,
            items: samples.map(({ itemId, fileName, bytes }) => ({
                itemId,
                fileName,
                byteLength: bytes.length
            }))
        })
    });
    const receiptPath = admission.receiptPath;
    for (const { itemId, bytes } of samples) {
        await send('PUT', `${receiptPath}/items/${itemId}/parts/0`, 204, {
            headers: { 'content-type': 'application/octet-stream', 'x-part-sha256': digest(bytes) },
            body: bytes
        });
    }
    if (waitForRevocation || waitForUnlink) {
        const ready = await send('GET', receiptPath, 200);
        if (ready.state !== 'ready' || ready.items[0]?.state !== 'ready') {
            throw new Error('Expected the PNG to be ready before changing access.');
        }
        console.log('Staged PNG:', fileName);
    }
    if (waitForRevocation) {
        await waitForRevocation();
        await send('POST', `${receiptPath}/commit`, 401);
        await send('GET', receiptPath, 401);
        console.log('Publication and receipt were refused after revocation (HTTP 401).');
        return;
    }
    if (waitForUnlink) await waitForUnlink();
    await send('POST', `${receiptPath}/commit`, 202);
    console.log('Publication accepted. Waiting for the receipt.');
    const deadline = Date.now() + 30_000;
    const expectedState = verifyMixedPublication ? 'partial' : 'committed';
    while (Date.now() < deadline) {
        const receipt = await send('GET', receiptPath, 200);
        const item = receipt.items.find(({ itemId }) => itemId === 'sample');
        if (!item) throw new Error('The receipt is missing the valid PNG item.');
        if (item.state === 'failed' && waitForUnlink) {
            if (receipt.state !== 'failed') {
                await pause(300);
                continue;
            }
            if (
                item.assetId ||
                item.error?.code !== 'PUBLICATION_AUTHORIZATION_CHANGED' ||
                item.error.retryable !== true
            ) {
                throw new Error('Expected the unlinked destination to be refused.');
            }
            const cancelled = await send('DELETE', receiptPath, 202);
            if (cancelled.state !== 'cancelled' || cancelled.confirmedParts.length !== 0) {
                throw new Error('Could not clear the unlinked destination batch.');
            }
            console.log(
                'Publication refused (PUBLICATION_AUTHORIZATION_CHANGED); staged parts cleared.'
            );
            return;
        }
        if (item.state === 'failed') {
            throw new Error(`Publication failed (${item.error.code}).`);
        }
        if (waitForUnlink && item.state === 'committed') {
            throw new Error('The PNG was unexpectedly published after unlinking the destination.');
        }
        if (receipt.state === expectedState && item.assetId && item.fileName) {
            if (verifyMixedPublication && receipt.confirmedParts.length) {
                await pause(300);
                continue;
            }
            if (verifyMixedPublication) checkInvalidMedia(receipt);
            if (
                collisionFileName &&
                item.fileName.normalize('NFC').toLowerCase() ===
                    fileName.normalize('NFC').toLowerCase()
            ) {
                throw new Error('The publication receipt did not report a distinct filename.');
            }
            const replay = await send('POST', `${receiptPath}/commit`, 202);
            const repeated = replay.items.find(({ itemId }) => itemId === 'sample');
            if (
                replay.state !== expectedState ||
                repeated?.assetId !== item.assetId ||
                repeated?.fileName !== item.fileName
            ) {
                throw new Error('Retry did not return the original publication receipt.');
            }
            console.log('Published PNG:', item.fileName);
            console.log('Asset ID:', item.assetId);
            console.log('Expected SHA-256:', sha256);
            console.log('Retry returned the original asset.');
            if (verifyMixedPublication) {
                checkInvalidMedia(replay);
                console.log('Rejected PNG:', samples[1].fileName);
                console.log('Partial receipt verified: INVALID_MEDIA; staged parts cleared.');
            }
            return;
        }
        await pause(300);
    }
    throw new Error(`No ${expectedState} receipt within 30 seconds.`);
}

function checkInvalidMedia(receipt) {
    const invalid = receipt.items.find(({ itemId }) => itemId === 'invalid');
    if (
        invalid?.state !== 'failed' ||
        invalid.error?.code !== 'INVALID_MEDIA' ||
        invalid.error.retryable !== false ||
        invalid.assetId
    ) {
        throw new Error('The invalid PNG did not receive a permanent INVALID_MEDIA result.');
    }
}
