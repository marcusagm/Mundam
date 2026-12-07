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
