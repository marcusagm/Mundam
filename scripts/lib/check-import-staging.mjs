import { randomUUID } from 'node:crypto';
import { digest, exchange } from './import-transport-probe.mjs';

/** Exercises bounded staging with disposable bytes and releases the reservation. */
export async function checkImportStaging(server, identity, token, folderId, reconnect) {
    let endpoint = server;
    const send = async (method, route, expected, options = {}) => {
        const response = await exchange(endpoint, identity, method, route, { token, ...options });
        if (response.status !== expected) {
            const code = response.data?.error?.code;
            throw new Error(
                `Staging check expected HTTP ${expected}, received ${response.status}${code ? ' (' + code + ')' : ''}.`
            );
        }
        return response.data;
    };
    const admissionOptions = {
        headers: { 'content-type': 'application/json', 'idempotency-key': randomUUID() },
        body: JSON.stringify({
            folderId,
            items: [{ itemId: 'sample', fileName: 'staging-check.bin', byteLength: 256 * 1024 + 3 }]
        })
    };
    const admit = () => send('POST', '/v1/imports', 201, admissionOptions);
    const reservation = await admit();
    const receipt = reservation.receiptPath;
    const confirmPartial = async () => {
        const partial = await send('GET', receipt, 200);
        if (
            partial.state !== 'receiving' ||
            partial.confirmedParts.length !== 1 ||
            partial.confirmedParts[0].itemId !== 'sample' ||
            partial.confirmedParts[0].partNumber !== 1
        ) {
            throw new Error('Unexpected receipt for the partial upload.');
        }
    };
    let checkFailed = false;
    try {
        const sendPart = (number, body, expected = 204, hash = digest(body)) =>
            send('PUT', `${receipt}/items/sample/parts/${number}`, expected, {
                headers: {
                    'content-type': 'application/octet-stream',
                    'x-part-sha256': hash
                },
                body
            });
        await sendPart(1, Buffer.from('end'));
        await confirmPartial();
        console.log('Partial receipt confirms part 1.');
        const firstPart = Buffer.alloc(reservation.partSizeBytes, 0x61);
        if (reconnect) {
            endpoint = await reconnect();
            const replay = await admit();
            if (replay.batchId !== reservation.batchId || replay.receiptPath !== receipt) {
                throw new Error('Upload retry did not return the original receipt.');
            }
            await confirmPartial();
            console.log('Resumed the original receipt with part 1 still confirmed.');
            await sendPart(0, firstPart, 422, '0'.repeat(64));
            await sendPart(0, firstPart.subarray(1), 422);
            await confirmPartial();
            console.log('Invalid hash and length were rejected without confirming part 0.');
        }
        await sendPart(0, firstPart);
        const complete = await send('GET', receipt, 200);
        if (complete.state !== 'ready') throw new Error('Expected the staged file to be ready.');
        console.log('Staging complete. Receipt is ready.');
    } catch (error) {
        checkFailed = true;
        throw error;
    } finally {
        try {
            const cancelled = await send('DELETE', receipt, 202);
            if (cancelled.state !== 'cancelled' || cancelled.confirmedParts.length !== 0) {
                throw new Error('Cancellation did not clear the staged parts.');
            }
            console.log('Staging cancelled and cleared.');
        } catch (error) {
            if (!checkFailed) throw error;
            console.error('Could not confirm cleanup of the staging check.');
        }
    }
}

/** Checks the pilot's per-client reservation limit without uploading or publishing any file. */
export async function checkImportStagingQuota(server, identity, token, folderId) {
    const receipts = new Set();
    const manifest = JSON.stringify({
        folderId,
        items: [
            { itemId: 'first', fileName: 'quota-first.bin', byteLength: 16 * 1024 * 1024 },
            { itemId: 'second', fileName: 'quota-second.bin', byteLength: 16 * 1024 * 1024 }
        ]
    });
    const send = (method, route, options) =>
        exchange(server, identity, method, route, { token, ...options });
    const admit = async key => {
        const response = await send('POST', '/v1/imports', {
            headers: { 'content-type': 'application/json', 'idempotency-key': key },
            body: manifest
        });
        if (response.status === 201) {
            const { batchId, receiptPath } = response.data ?? {};
            if (!/^[\w-]+$/.test(batchId ?? '') || receiptPath !== `/v1/imports/${batchId}`) {
                throw new Error('Unexpected receipt path for the quota reservation.');
            }
            receipts.add(receiptPath);
        }
        return response;
    };
    const cancel = async receipt => {
        const response = await send('DELETE', receipt);
        if (
            response.status !== 202 ||
            response.data?.state !== 'cancelled' ||
            response.data.confirmedParts?.length !== 0
        ) {
            throw new Error(`Could not cancel the quota reservation (HTTP ${response.status}).`);
        }
        receipts.delete(receipt);
    };
    let checkFailed = false;
    try {
        const first = await admit(randomUUID());
        const second = await admit(randomUUID());
        if (first.status !== 201 || second.status !== 201) {
            throw new Error(`Expected two reservations (HTTP ${first.status}, ${second.status}).`);
        }
        console.log('Two 32 MiB reservations accepted.');
        const retryKey = randomUUID();
        const rejected = await admit(retryKey);
        if (
            rejected.status !== 429 ||
            rejected.data?.error?.code !== 'STAGING_QUOTA_EXCEEDED' ||
            rejected.data.error.retryable !== true
        ) {
            throw new Error(`Expected a retryable quota refusal (HTTP ${rejected.status}).`);
        }
        console.log('Third reservation refused with STAGING_QUOTA_EXCEEDED (HTTP 429).');
        await cancel(first.data.receiptPath);
        const retried = await admit(retryKey);
        if (retried.status !== 201) {
            throw new Error(
                `Reservation retry returned HTTP ${retried.status} after cancellation.`
            );
        }
        console.log('The same reservation request was accepted after cancellation.');
    } catch (error) {
        checkFailed = true;
        throw error;
    } finally {
        const cleanup = await Promise.allSettled([...receipts].map(cancel));
        if (cleanup.some(result => result.status === 'rejected')) {
            const message = 'Could not confirm cleanup of all quota reservations.';
            if (!checkFailed) throw new Error(message);
            console.error(message);
        } else if (!checkFailed) {
            console.log('Quota reservations cancelled. No parts were sent.');
        }
    }
}
