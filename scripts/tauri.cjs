const { run, logError } = require('@tauri-apps/cli/main');
const { randomUUID } = require('node:crypto');
const { accessSync, constants, readFileSync, rmSync } = require('node:fs');
const { homedir, tmpdir } = require('node:os');
const { delimiter, join } = require('node:path');
const { readSigningSettings, sha256, workerPath } = require('./sign-windows-artifact.cjs');

// Setup cannot export PATH back to the terminal that launched it. Find rustup's
// Cargo when running from that same terminal, while preserving an existing Cargo.
const cargoName = process.platform === 'win32' ? 'cargo.exe' : 'cargo';
const canExecuteCargo = (directory) => {
  try {
    accessSync(join(directory, cargoName), constants.X_OK);
    return true;
  } catch {
    return false;
  }
};
const pathDirectories = (process.env.PATH || '').split(delimiter);
if (!pathDirectories.some(canExecuteCargo)) {
  const cargoBin = join(process.env.CARGO_HOME || join(homedir(), '.cargo'), 'bin');
  if (canExecuteCargo(cargoBin)) {
    process.env.PATH = [cargoBin, ...pathDirectories].join(delimiter);
  }
}

if (process.platform === 'win32') {
  process.env.RUSTUP_TOOLCHAIN ||= 'stable-x86_64-pc-windows-msvc';
}

const args = process.argv.slice(2);
const binName = `npm run ${process.env.npm_lifecycle_event || 'tauri'}`;

async function launch() {
  if (args[0] !== '--windows-signed-release') {
    return run(args, binName);
  }
  if (args.length !== 1 || process.platform !== 'win32' || process.arch !== 'x64') {
    throw new Error('The signed release command requires Windows x64 and takes no arguments.');
  }

  const settings = readSigningSettings();
  const receipt = join(tmpdir(), `mundam-signed-worker-${randomUUID()}.sha256`);
  process.env.MUNDAM_SIGNED_WORKER_RECEIPT = receipt;
  process.env.TAURI_WINDOWS_SIGNTOOL_PATH = settings.executable;
  const config = {
    bundle: {
      windows: {
        signCommand: {
          cmd: process.execPath,
          args: [join(__dirname, 'sign-windows-artifact.cjs'), '%1'],
        },
      },
    },
  };
  try {
    await run(
      ['build', '--target', 'x86_64-pc-windows-msvc', '--bundles', 'nsis', '--config', JSON.stringify(config)],
      binName
    );
    const expectedWorkerHash = readFileSync(receipt, 'utf8').trim();
    if (sha256(workerPath) !== expectedWorkerHash) {
      throw new Error('Staged worker changed during Windows bundling.');
    }
    console.log(`Signed plugin worker SHA-256: ${expectedWorkerHash}`);
  } finally {
    rmSync(receipt, { force: true });
  }
}

launch().catch((error) => {
  if (args[0] === '--windows-signed-release') {
    console.error(error.message);
  } else {
    logError(error.message);
  }
  process.exit(1);
});
