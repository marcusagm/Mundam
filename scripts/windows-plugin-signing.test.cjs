const assert = require('node:assert/strict');
const {
    mkdtempSync,
    mkdirSync,
    readFileSync,
    readdirSync,
    rmdirSync,
    rmSync,
    writeFileSync
} = require('node:fs');
const { tmpdir } = require('node:os');
const { join } = require('node:path');
const { test } = require('node:test');
const { publishWorker } = require('./stage-windows-plugin-runtime.cjs');
const {
    readSigningSettings,
    sha256,
    signArtifact,
    signForBundler
} = require('./sign-windows-artifact.cjs');

const env = {
    MUNDAM_WINDOWS_SIGNTOOL: process.execPath,
    MUNDAM_WINDOWS_CERT_THUMBPRINT: 'a'.repeat(40),
    MUNDAM_WINDOWS_TIMESTAMP_URL: 'https://timestamp.example.test/'
};

function workerFixture(t) {
    const root = mkdtempSync(join(tmpdir(), 'Mundam signing '));
    t.after(() => {
        // The fixture has two directories and only creates regular files.
        for (const name of readdirSync(join(root, 'windows-x64')))
            rmSync(join(root, 'windows-x64', name));
        rmdirSync(join(root, 'windows-x64'));
        for (const name of readdirSync(root)) rmSync(join(root, name));
        rmdirSync(root);
    });
    mkdirSync(join(root, 'windows-x64'));
    const source = join(root, 'unsigned.exe');
    const destination = join(root, 'windows-x64', 'mundam-worker.exe');
    const receipt = join(root, 'worker.sha256');
    writeFileSync(source, 'unsigned worker');
    writeFileSync(destination, 'previous worker');
    return { root, source, destination, receipt };
}

test('publishes only the verified candidate and binds its final bytes', t => {
    const { source, destination, receipt } = workerFixture(t);
    publishWorker(source, destination, receipt, path => {
        assert.equal(readFileSync(path, 'utf8'), 'unsigned worker');
        assert.equal(readFileSync(destination, 'utf8'), 'previous worker');
        assert.throws(() => readFileSync(receipt), { code: 'ENOENT' });
        writeFileSync(path, 'timestamped worker');
    });
    assert.equal(readFileSync(source, 'utf8'), 'unsigned worker');
    assert.equal(readFileSync(destination, 'utf8'), 'timestamped worker');
    assert.equal(readFileSync(receipt, 'utf8').trim(), sha256(destination));
    assert.notEqual(sha256(destination), sha256(source));
});

test('failed signing leaves the staged worker and receipt untouched', t => {
    const { root, source, destination, receipt } = workerFixture(t);
    assert.throws(
        () =>
            publishWorker(source, destination, receipt, path => {
                writeFileSync(path, 'unverified signature');
                throw new Error('timestamp unavailable');
            }),
        /timestamp unavailable/
    );
    assert.equal(readFileSync(destination, 'utf8'), 'previous worker');
    assert.deepEqual(readdirSync(root).sort(), ['unsigned.exe', 'windows-x64']);
});

test('regular development staging preserves the unsigned bytes', t => {
    const { source, destination } = workerFixture(t);
    publishWorker(source, destination, undefined, () => assert.fail('unexpected signing'));
    assert.equal(sha256(destination), sha256(source));
});

test('the bundler callback verifies the worker and rejects changed bytes before calling the signer', t => {
    const { source, destination, receipt } = workerFixture(t);
    const settings = readSigningSettings(env);
    const commands = [];
    const run = (executable, args) => commands.push([executable, args]);
    writeFileSync(receipt, sha256(destination));

    signForBundler(destination, receipt, settings, run, destination);
    assert.deepEqual(commands[0], [
        settings.executable,
        ['verify', '/pa', '/all', '/tw', destination]
    ]);
    assert.equal(commands[1][0], 'powershell.exe');
    assert.equal(commands.length, 2);
    commands.length = 0;
    writeFileSync(destination, 'altered worker');
    assert.throws(
        () => signForBundler(destination, receipt, settings, run, destination),
        /differs/
    );
    assert.equal(commands.length, 0);

    signForBundler(source, receipt, settings, run, destination);
    assert.equal(commands[0][1][0], 'sign');
    assert.equal(commands[2][0], 'powershell.exe');
});

test('signing requests SHA-256 for the file and timestamp and verifies the configured signer', () => {
    const settings = readSigningSettings(env);
    const path = join(tmpdir(), 'Mundam worker.exe');
    const commands = [];
    signArtifact(path, settings, (...command) => commands.push(command));
    assert.deepEqual(commands[0], [
        process.execPath,
        [
            'sign',
            '/sha1',
            'A'.repeat(40),
            '/fd',
            'SHA256',
            '/tr',
            settings.timestamp,
            '/td',
            'SHA256',
            path
        ]
    ]);
    assert.equal(commands[2][2].MUNDAM_VERIFY_SIGNATURE_FILE, path);
    assert.equal(commands[2][2].MUNDAM_VERIFY_SIGNATURE_CERT, 'A'.repeat(40));
    assert.throws(
        () => readSigningSettings({ ...env, MUNDAM_WINDOWS_SIGNTOOL: 'signtool.exe' }),
        /absolute SignTool/
    );
    assert.throws(
        () => readSigningSettings({ ...env, MUNDAM_WINDOWS_CERT_THUMBPRINT: 'invalid' }),
        /thumbprint/
    );
    assert.throws(
        () =>
            readSigningSettings({
                ...env,
                MUNDAM_WINDOWS_TIMESTAMP_URL: 'https://user:pwd@example.test'
            }),
        /timestamp service/
    );
});
