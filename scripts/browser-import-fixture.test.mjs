import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { runInNewContext } from 'node:vm';

const fixture = new URL('./browser-import-fixture/', import.meta.url);
const readFixture = name => readFile(new URL(name, fixture), 'utf8');

test('browser popup opens the import form in a tab with the existing permissions', async () => {
    const manifest = JSON.parse(await readFixture('manifest.json'));
    assert.equal(manifest.action.default_popup, 'popup.html');
    assert.deepEqual(manifest.permissions, ['nativeMessaging', 'storage']);
    assert.doesNotMatch(await readFixture(manifest.action.default_popup), /type="file"/);
    assert.match(await readFixture('index.html'), /type="file"/);
    const launcher = await readFixture('popup.js');

    for (const [runtime, origin] of [
        ['browser', 'moz-extension://fixture'],
        ['chrome', 'chrome-extension://fixture']
    ]) {
        const events = [];
        let click;
        let fail = true;
        const button = {
            disabled: false,
            addEventListener(event, handler) {
                assert.equal(event, 'click');
                click = handler;
            }
        };
        const status = { textContent: '' };

        runInNewContext(launcher, {
            [runtime]: {
                runtime: { getURL: path => `${origin}/${path}` },
                tabs: {
                    async create({ url }) {
                        assert.equal(button.disabled, true);
                        events.push(url);
                        if (fail) throw new Error('Could not open tab');
                    }
                }
            },
            document: { getElementById: id => (id === 'open-import' ? button : status) },
            close: () => events.push('closed')
        });

        await click();
        assert.deepEqual(events, [`${origin}/index.html`]);
        assert.equal(button.disabled, false);
        assert.match(status.textContent, /Tente novamente/);

        fail = false;
        await click();
        assert.deepEqual(events, [`${origin}/index.html`, `${origin}/index.html`, 'closed']);
        assert.equal(status.textContent, '');
    }
});

test('the import form shows the browser reason when the native host disconnects', async () => {
    const app = await readFixture('fixture.js');
    for (const [runtime, reason] of [
        ['chrome', 'Specified native messaging host not found.'],
        ['browser', 'Native host has exited.']
    ]) {
        const elements = new Map();
        let disconnect;
        const native = {
            onMessage: { addListener() {} },
            onDisconnect: {
                addListener(handler) {
                    disconnect = handler;
                }
            },
            postMessage() {
                queueMicrotask(disconnect);
            }
        };
        if (runtime === 'browser') native.error = { message: reason };
        runInNewContext(app, {
            [runtime]: {
                runtime: {
                    connectNative: () => native,
                    lastError: runtime === 'chrome' ? { message: reason } : undefined
                }
            },
            crypto: { randomUUID: () => 'test-id' },
            clearTimeout,
            setTimeout,
            document: {
                getElementById(id) {
                    const element = {
                        value: '',
                        options: [],
                        textContent: '',
                        replaceChildren() {},
                        addEventListener() {}
                    };
                    elements.set(id, element);
                    return element;
                }
            }
        });
        await new Promise(resolve => setImmediate(resolve));
        assert.equal(elements.get('status').textContent, `Ponte desconectada (${reason}).`);
    }
});

const currentBinding = 'a'.repeat(64);

async function loadImportFormWithSavedJob(job, admission = { status: 401, error: 'UNAUTHORIZED' }) {
    const app = await readFixture('fixture.js');
    const elements = new Map();
    const operations = [];
    let receive;
    const responses = {
        capabilities: {
            data: {
                publicationAvailable: true,
                mediaTypes: ['image/png'],
                profileBinding: currentBinding
            }
        },
        folders: { data: { items: [{ name: 'Granted root', id: 'root' }] } },
        admit: admission
    };
    const port = {
        onMessage: { addListener: handler => (receive = handler) },
        onDisconnect: { addListener() {} },
        postMessage({ id, op }) {
            operations.push(op);
            queueMicrotask(() => receive({ version: 1, id, ...responses[op] }));
        }
    };
    runInNewContext(app, {
        browser: {
            runtime: { connectNative: () => port },
            storage: {
                local: {
                    get: async key => ({ [key]: job })
                }
            }
        },
        crypto: { randomUUID: () => 'test-id' },
        document: {
            getElementById(id) {
                const element = {
                    options: [],
                    get value() {
                        return this.options[0]?.value ?? '';
                    },
                    replaceChildren(...children) {
                        this.options = children;
                    },
                    addEventListener(event, handler) {
                        this[event] = handler;
                    }
                };
                elements.set(id, element);
                return element;
            }
        },
        Option: class {
            constructor(_name, value) {
                this.value = value;
            }
        },
        clearTimeout,
        setTimeout
    });
    await new Promise(resolve => setImmediate(resolve));
    return { elements, operations };
}

test('the import form removes granted folders when a saved job is refused after revocation', async () => {
    const { elements } = await loadImportFormWithSavedJob({
        createdAt: Date.now(),
        profileBinding: currentBinding,
        manifest: {}
    });
    assert.equal(elements.get('folder').value, 'root');
    assert.equal(elements.get('import').disabled, false);

    elements.get('resume').click();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(elements.get('folder').options.length, 0);
    assert.equal(elements.get('import').disabled, true);
    assert.equal(elements.get('status').textContent, 'Ponte: UNAUTHORIZED');
});

test('the import form refuses to resume an expired job before sending a bridge request', async () => {
    const expired = Date.now() - 24 * 60 * 60 * 1000;
    const { elements, operations } = await loadImportFormWithSavedJob({
        createdAt: expired,
        profileBinding: currentBinding,
        manifest: {}
    });
    assert.deepEqual(operations, ['capabilities', 'folders']);

    elements.get('resume').click();
    await new Promise(resolve => setImmediate(resolve));

    assert.deepEqual(operations, ['capabilities', 'folders']);
    assert.equal(elements.get('status').textContent, 'O lote salvo passou do prazo de 24 horas.');
    assert.equal(elements.get('folder').value, 'root');
    assert.equal(elements.get('import').disabled, false);
});

test('the import form refuses saved jobs without the current pairing before admission', async () => {
    const first = 'b'.repeat(64);
    for (const [profileBinding, expected] of [
        [first, 'O lote salvo pertence a outro pareamento do Mundam.'],
        [
            undefined,
            'O lote salvo não tem vínculo com um pareamento. Confira a publicação no Mundam antes de iniciar outro lote.'
        ]
    ]) {
        const { elements, operations } = await loadImportFormWithSavedJob({
            createdAt: Date.now(),
            profileBinding,
            manifest: {}
        });
        elements.get('resume').click();
        await new Promise(resolve => setImmediate(resolve));
        assert.deepEqual(operations, ['capabilities', 'folders']);
        assert.equal(elements.get('status').textContent, expected);
        assert.equal(elements.get('folder').value, 'root');
    }
});

test('the import form clears the folder when an open bridge session expires', async () => {
    const { elements } = await loadImportFormWithSavedJob(
        { createdAt: Date.now(), profileBinding: currentBinding, manifest: {} },
        { status: 401, error: 'CREDENTIAL_EXPIRED' }
    );
    elements.get('resume').click();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(elements.get('import').disabled, true);
    assert.equal(elements.get('folder').options.length, 0);
    assert.equal(elements.get('status').textContent, 'Ponte: CREDENTIAL_EXPIRED');
});
