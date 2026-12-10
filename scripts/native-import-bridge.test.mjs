import assert from 'node:assert/strict';
import { createPrivateKey, randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:https';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Readable, Writable } from 'node:stream';
import { test } from 'node:test';
import { digest } from './lib/import-http.mjs';
import { createIdentity } from './lib/import-transport-probe.mjs';
import {
    acceptNativeMessage,
    createNativeSession,
    runNativeBridge
} from './lib/native-import-bridge.mjs';
import { maxFrameBytes, readNativeFrames, writeNativeFrame } from './lib/native-message-frames.mjs';

function capture() {
    const chunks = [];
    return {
        output: new Writable({
            write(chunk, _, done) {
                chunks.push(chunk);
                done();
            }
        }),
        bytes: () => Buffer.concat(chunks)
    };
}

test('bridge binds admissions to the paired profile and rejects a credential that expires on an open port', async context => {
    const directory = await mkdtemp(join(tmpdir(), 'mundam-bridge-profile-'));
    const identity = await createIdentity(directory);
    const profile = {
        version: 1,
        clientId: randomUUID(),
        bearer: identity.config.ownerToken,
        expiresAt: Math.floor(Date.now() / 1000) + 600,
        certificateDer: identity.config.certificateDer,
        publicKeySha256: identity.pin
    };
    const key = createPrivateKey({
        key: Buffer.from(identity.config.privateKeyDer, 'base64'),
        format: 'der',
        type: 'pkcs8'
    }).export({ type: 'pkcs8', format: 'pem' });
    const operations = [];
    const server = createServer({ cert: identity.certificate, key }, async (request, response) => {
        const chunks = [];
        for await (const chunk of request) chunks.push(chunk);
        const body = Buffer.concat(chunks).toString();
        operations.push([request.method, request.url, body ? JSON.parse(body) : null]);
        response.writeHead(request.method === 'GET' ? 200 : 201, {
            'content-type': 'application/json'
        });
        response.end('{}');
    });
    try {
        server.listen(0, '127.0.0.1');
        await once(server, 'listening');
        const discovery = join(directory, 'import-endpoint.json');
        await writeFile(
            discovery,
            JSON.stringify({
                version: 1,
                url: `https://127.0.0.1:${server.address().port}`,
                publicKeySha256: identity.pin,
                instanceId: randomUUID()
            })
        );
        const send = createNativeSession(profile, discovery);
        const request = (op, fields = {}, sender = send) =>
            acceptNativeMessage({ version: 1, id: 'test', op, ...fields }, sender);
        const capabilities = await request('capabilities');
        assert.equal(capabilities.status, 200);
        const profileBinding = capabilities.data.profileBinding;
        assert.match(profileBinding, /^[a-f0-9]{64}$/);
        assert.notEqual(profileBinding, profile.bearer);
        const rotated = createNativeSession(
            { ...profile, bearer: identity.config.otherToken },
            discovery
        );
        assert.equal(
            (await request('capabilities', {}, rotated)).data.profileBinding,
            profileBinding
        );
        const options = {
            key: randomUUID(),
            manifest: {
                folderId: 'shared-name',
                items: [{ itemId: 'image', fileName: 'photo.png', byteLength: 8 }]
            },
            profileBinding
        };
        const otherClient = createNativeSession({ ...profile, clientId: randomUUID() }, discovery);
        const rejected = await request('admit', options, otherClient);
        assert.equal(rejected.status, 409);
        assert.equal(rejected.error, 'IMPORT_PROFILE_CHANGED');
        const receipt = await request(
            'receipt',
            { batchId: randomUUID(), profileBinding },
            otherClient
        );
        assert.equal(receipt.error, 'IMPORT_PROFILE_CHANGED');
        const otherIdentity = await createIdentity(directory);
        const otherCatalog = createNativeSession(
            {
                ...profile,
                certificateDer: otherIdentity.config.certificateDer,
                publicKeySha256: otherIdentity.pin
            },
            discovery
        );
        assert.equal(
            (await request('admit', options, otherCatalog)).error,
            'IMPORT_PROFILE_CHANGED'
        );
        assert.equal(operations.length, 2);
        assert.equal((await request('admit', options)).status, 201);
        assert.deepEqual(operations.at(-1), ['POST', '/v1/imports', options.manifest]);
        context.mock.method(Date, 'now', () => profile.expiresAt * 1000);
        const expired = await request('folders');
        assert.equal(expired.status, 401);
        assert.equal(expired.error, 'CREDENTIAL_EXPIRED');
        const newPort = await request('capabilities', {}, () =>
            createNativeSession(profile, discovery)
        );
        assert.equal(newPort.error, 'CREDENTIAL_EXPIRED');
        assert.equal(operations.length, 3);
    } finally {
        await new Promise(resolve => server.close(resolve));
        await rm(directory, { recursive: true, force: true });
    }
});

test('bridge serializes split frames, sends binary parts and resumes by receipt', async () => {
    const batchId = randomUUID();
    const key = randomUUID();
    const raw = Buffer.alloc(256 * 1024, 0x42);
    const inputFrames = capture();
    const frame = (id, op, options = {}) =>
        writeNativeFrame(inputFrames.output, { version: 1, id, op, ...options });
    await frame('start', 'admit', {
        key,
        manifest: {
            folderId: 'root',
            items: [{ itemId: 'image', fileName: 'image.png', byteLength: raw.length }]
        }
    });
    await frame('block', 'part', {
        batchId,
        itemId: 'image',
        part: 0,
        base64: raw.toString('base64')
    });
    await frame('resume', 'receipt', { batchId, cursor: '0' });
    await frame('commit', 'commit', { batchId });
    const bytes = inputFrames.bytes();
    const response = capture();
    const calls = [];
    const send = async (method, path, options) => {
        calls.push([method, path, options]);
        if (method === 'PUT') return { status: 204, data: null };
        if (method === 'GET')
            return { status: 200, data: { confirmedParts: [{ itemId: 'image', partNumber: 0 }] } };
        return { status: path.endsWith('/commit') ? 202 : 201, data: { batchId } };
    };
    await runNativeBridge(
        Readable.from([bytes.subarray(0, 2), bytes.subarray(2, 9), bytes.subarray(9)]),
        response.output,
        send
    );
    const replies = [];
    for await (const reply of readNativeFrames(Readable.from([response.bytes()])))
        replies.push(reply);
    assert.deepEqual(
        replies.map(({ id, status }) => [id, status]),
        [
            ['start', 201],
            ['block', 204],
            ['resume', 200],
            ['commit', 202]
        ]
    );
    assert.equal(calls[0][2].headers['idempotency-key'], key);
    assert.deepEqual(calls[1], [
        'PUT',
        `/v1/imports/${batchId}/items/image/parts/0`,
        {
            headers: { 'content-type': 'application/octet-stream', 'x-part-sha256': digest(raw) },
            body: raw
        }
    ]);
    assert.deepEqual(calls[2], ['GET', `/v1/imports/${batchId}?cursor=0`, undefined]);
});

test('bridge rejects invalid framing and transport overrides without contacting the API', async () => {
    const oversized = Buffer.alloc(4);
    oversized.writeUInt32LE(maxFrameBytes + 1);
    const send = async () => {
        throw new Error('The transport must not be called');
    };
    await assert.rejects(
        runNativeBridge(Readable.from([oversized]), capture().output, send),
        /length/
    );
    await assert.rejects(
        runNativeBridge(Readable.from([Buffer.from([1, 0, 0])]), capture().output, send),
        /Truncated/
    );
    for (const body of [
        { op: 'pair', token: 'secret' },
        { op: 'folders', url: 'https://outside.example/' },
        { op: 'receipt', batchId: '../credentials/rotate' },
        { op: 'part', batchId: randomUUID(), itemId: 'image', part: 0, base64: 'eA' }
    ]) {
        const result = await acceptNativeMessage({ version: 1, id: 'test', ...body }, send);
        assert.deepEqual(result, { version: 1, id: 'test', error: 'INVALID_MESSAGE' });
    }
});
