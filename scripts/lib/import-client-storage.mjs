import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, open, stat } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const macKeychainHelper = fileURLToPath(
    new URL('../../src-tauri/target/macos-import-client/mundam-import-keychain', import.meta.url)
);

async function useMacKeychain(operation, path, helper, bytes) {
    const account = createHash('sha256').update(resolve(path)).digest('hex');
    const child = spawn(helper ?? macKeychainHelper, [operation, account], {
        stdio: ['pipe', 'pipe', 'ignore']
    });
    const closed = once(child, 'close');
    child.stdin.on('error', () => {});
    child.stdin.end(bytes);
    const chunks = [];
    child.stdout.on('data', value => chunks.push(value));
    const [code] = await closed.catch(error => {
        if (error.code === 'ENOENT')
            throw new Error(
                'Build the macOS Keychain helper with npm run build:import-keychain:macos.'
            );
        throw error;
    });
    if (code === 0) return Buffer.concat(chunks);
    if (code === 3 && operation === 'exists') return null;
    if (code === 3) throw new Error('The Keychain profile is missing. Pair again.');
    if (code === 4) throw new Error('A Keychain profile already exists for this path.');
    throw new Error('The macOS Keychain could not protect or open the credential.');
}

/** Checks for an existing profile before asking the desktop to approve a new pairing. */
export async function profileExists(path, helper) {
    if (process.platform === 'darwin')
        return (await useMacKeychain('exists', path, helper)) !== null;
    try {
        await stat(path);
        return true;
    } catch (error) {
        if (error.code === 'ENOENT') return false;
        throw error;
    }
}

/** Reads a regular local file without allocating beyond the protocol limit. */
export async function readBounded(path, limit) {
    const file = await open(path, 'r');
    try {
        const stat = await file.stat();
        if (!stat.isFile() || stat.size > limit)
            throw new Error('File is not regular or exceeds the size limit.');
        const bytes = Buffer.alloc(stat.size + 1);
        let length = 0;
        while (length < bytes.length) {
            const { bytesRead } = await file.read(bytes, length, bytes.length - length, length);
            if (!bytesRead) break;
            length += bytesRead;
        }
        if (length !== stat.size) throw new Error('File changed while reading.');
        return bytes.subarray(0, length);
    } finally {
        await file.close();
    }
}

/** Uses Windows DPAPI CurrentUser without putting credentials in process arguments. */
export async function protectProfile(bytes, decrypt = false) {
    if (process.platform !== 'win32' || !process.env.SystemRoot) {
        throw new Error('The reference client uses the Windows user profile.');
    }
    const method = decrypt ? 'Unprotect' : 'Protect';
    const command = `
        $ErrorActionPreference = 'Stop'
        Add-Type -AssemblyName System.Security
        $data = [Convert]::FromBase64String([Console]::In.ReadToEnd())
        $entropy = [Text.Encoding]::UTF8.GetBytes('Mundam external CLI profile v1')
        $output = [Security.Cryptography.ProtectedData]::${method}(
            $data, $entropy, [Security.Cryptography.DataProtectionScope]::CurrentUser)
        [Console]::Write([Convert]::ToBase64String($output))
    `;
    const exe = join(
        process.env.SystemRoot,
        'System32',
        'WindowsPowerShell',
        'v1.0',
        'powershell.exe'
    );
    const child = spawn(
        exe,
        [
            '-NoProfile',
            '-NonInteractive',
            '-EncodedCommand',
            Buffer.from(command, 'utf16le').toString('base64')
        ],
        {
            windowsHide: true,
            stdio: ['pipe', 'pipe', 'ignore']
        }
    );
    const closed = once(child, 'close');
    child.stdin.on('error', () => {});
    child.stdin.end(bytes.toString('base64'));
    const chunks = [];
    child.stdout.on('data', value => chunks.push(value));
    const [code] = await closed;
    if (code !== 0 || !chunks.length)
        throw new Error('The Windows user profile could not protect or open the credential.');
    return Buffer.from(Buffer.concat(chunks).toString('ascii'), 'base64');
}

/** Saves the profile using the current user's platform credential store. */
export async function saveProfile(path, profile, helper) {
    const bytes = Buffer.from(JSON.stringify(profile));
    if (process.platform === 'darwin') {
        await useMacKeychain('save', path, helper, bytes);
        return;
    }
    const encrypted = await protectProfile(bytes);
    await mkdir(dirname(path), { recursive: true });
    const file = await open(path, 'wx', 0o600);
    try {
        await file.writeFile(encrypted);
        await file.sync();
    } finally {
        await file.close();
    }
}

/** Opens a credential scoped to the current user. */
export async function loadProfile(path, helper) {
    if (process.platform === 'darwin') {
        return JSON.parse((await useMacKeychain('load', path, helper)).toString('utf8'));
    }
    const protectedBytes = await readBounded(path, 32 * 1024);
    return JSON.parse((await protectProfile(protectedBytes, true)).toString('utf8'));
}
