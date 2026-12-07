import assert from 'node:assert/strict';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { applyRegistration, nativeRegistration } from './register-mundam-native-import.mjs';

test('reinstall keeps the same registered extension and switches to the newly paired profile', async context => {
    const userDirectory = await mkdtemp(join(tmpdir(), 'mundam-rebind-'));
    context.after(() => rm(userDirectory, { recursive: true, force: true }));
    const settings = {
        userDirectory,
        browser: 'chrome',
        extensionId: 'a'.repeat(32),
        discovery: join(userDirectory, 'import-endpoint.json')
    };
    const previous = nativeRegistration({
        ...settings,
        profile: join(userDirectory, "old's profile")
    });
    const next = nativeRegistration({ ...settings, profile: join(userDirectory, 'new profile') });
    await applyRegistration(previous, 'install');
    await applyRegistration(next, 'install');
    await applyRegistration(next, 'install');
    assert.equal(await readFile(next.launcher.path, 'utf8'), next.launcher.contents);
    assert.equal(await readFile(next.manifest.path, 'utf8'), previous.manifest.contents);
    await assert.rejects(applyRegistration(previous, 'remove'), /already owns/);
    await applyRegistration(next, 'remove');
    await assert.rejects(readFile(next.launcher.path), { code: 'ENOENT' });
    await assert.rejects(readFile(next.manifest.path), { code: 'ENOENT' });
});

test('reinstall preserves a foreign launcher and refuses unrelated registrations', async context => {
    const userDirectory = await mkdtemp(join(tmpdir(), 'mundam-rebind-'));
    context.after(() => rm(userDirectory, { recursive: true, force: true }));
    const settings = {
        userDirectory,
        browser: 'chrome',
        extensionId: 'a'.repeat(32),
        discovery: join(userDirectory, 'import-endpoint.json'),
        profile: join(userDirectory, 'profile')
    };
    const registration = nativeRegistration(settings);
    await applyRegistration(registration, 'install');
    await assert.rejects(
        applyRegistration(
            nativeRegistration({ ...settings, extensionId: 'b'.repeat(32) }),
            'install'
        ),
        /already owns/
    );
    await assert.rejects(
        applyRegistration(
            nativeRegistration({
                ...settings,
                discovery: join(userDirectory, 'other-endpoint.json')
            }),
            'install'
        ),
        /already owns/
    );
    const original = registration.launcher.contents;
    const foreign = `${original}# Changed outside the installer\n`;
    await writeFile(registration.launcher.path, foreign);
    await assert.rejects(applyRegistration(registration, 'install'), /already owns/);
    assert.equal(await readFile(registration.launcher.path, 'utf8'), foreign);
});

test('reinstall moves a working-tree launcher to a complete installed runtime', async context => {
    const userDirectory = await mkdtemp(join(tmpdir(), 'mundam-runtime-'));
    context.after(() => rm(userDirectory, { recursive: true, force: true }));
    const settings = {
        userDirectory,
        browser: 'chrome',
        extensionId: 'a'.repeat(32),
        discovery: join(userDirectory, 'import-endpoint.json'),
        profile: join(userDirectory, 'browser profile')
    };
    const legacy = nativeRegistration(settings);
    await applyRegistration(legacy, 'install');
    const runtime = {
        generation: 'b'.repeat(64),
        helper: Buffer.from('test helper'),
        modules: [{ name: 'mundam-native-import.mjs', contents: Buffer.from('test module') }]
    };
    const installed = nativeRegistration({ ...settings, runtime });
    await applyRegistration(installed, 'install');
    assert.equal(await readFile(installed.launcher.path, 'utf8'), installed.launcher.contents);
    assert.match(installed.launcher.contents, /\/runtime\/[a-f0-9]{64}\/mundam-native-import\.mjs/);
    assert.match(installed.launcher.contents, /--keychain-helper/);
    for (const file of installed.runtimeFiles) {
        assert.deepEqual(await readFile(file.path), file.contents);
    }
    const updated = nativeRegistration({
        ...settings,
        runtime: { ...runtime, generation: 'c'.repeat(64) }
    });
    await applyRegistration(updated, 'install');
    assert.equal(await readFile(updated.launcher.path, 'utf8'), updated.launcher.contents);
    await applyRegistration(legacy, 'remove');
    await assert.rejects(readFile(updated.launcher.path), { code: 'ENOENT' });
});
