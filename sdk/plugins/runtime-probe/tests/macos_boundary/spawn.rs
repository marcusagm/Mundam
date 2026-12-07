//! Launches the sandbox proof with only its explicit standard descriptors.

use std::{
    ffi::{CString, OsStr},
    io,
    mem::MaybeUninit,
    os::unix::{ffi::OsStrExt, io::AsRawFd, net::UnixStream, process::ExitStatusExt},
    path::Path,
    process::ExitStatus,
    ptr,
    time::Duration,
};
use tokio::time::sleep;

struct SpawnAttributes(libc::posix_spawnattr_t);

impl Drop for SpawnAttributes {
    fn drop(&mut self) {
        // SAFETY: The successfully initialized attribute is owned by this wrapper.
        unsafe { libc::posix_spawnattr_destroy(&mut self.0) };
    }
}

struct FileActions(libc::posix_spawn_file_actions_t);

impl Drop for FileActions {
    fn drop(&mut self) {
        // SAFETY: The successfully initialized action list is owned by this wrapper.
        unsafe { libc::posix_spawn_file_actions_destroy(&mut self.0) };
    }
}

fn check_status(status: libc::c_int) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status))
    }
}

/// Spawns a signed fixture with an empty environment and one bidirectional stream.
pub(super) fn restricted(
    executable: &Path,
    arguments: &[&OsStr],
) -> io::Result<(FixtureProcess, tokio::net::UnixStream)> {
    spawn(executable, arguments, false)
}

/// Runs an independent experiment with a deny-by-default filesystem policy.
pub(super) fn stateless(
    executable: &Path,
    arguments: &[&OsStr],
) -> io::Result<(FixtureProcess, tokio::net::UnixStream)> {
    spawn(executable, arguments, true)
}

fn spawn(
    executable: &Path,
    arguments: &[&OsStr],
    stateless: bool,
) -> io::Result<(FixtureProcess, tokio::net::UnixStream)> {
    let (host, peer) = UnixStream::pair()?;
    host.set_nonblocking(true)?;
    let host = tokio::net::UnixStream::from_std(host)?;
    let mut attributes = ptr::null_mut();
    let mut actions = ptr::null_mut();
    // SAFETY: Each initializer writes to a live output slot. The wrappers free each
    // object, including on intermediate failure. The peer stays open until after spawn.
    unsafe {
        check_status(libc::posix_spawnattr_init(&mut attributes))?;
        let mut attributes = SpawnAttributes(attributes);
        check_status(libc::posix_spawnattr_setflags(
            &mut attributes.0,
            libc::POSIX_SPAWN_CLOEXEC_DEFAULT as libc::c_short,
        ))?;
        check_status(libc::posix_spawn_file_actions_init(&mut actions))?;
        let mut actions = FileActions(actions);
        for descriptor in [libc::STDIN_FILENO, libc::STDOUT_FILENO] {
            check_status(libc::posix_spawn_file_actions_adddup2(
                &mut actions.0,
                peer.as_raw_fd(),
                descriptor,
            ))?;
        }
        check_status(libc::posix_spawn_file_actions_addopen(
            &mut actions.0,
            libc::STDERR_FILENO,
            c"/dev/null".as_ptr(),
            libc::O_WRONLY,
            0,
        ))?;

        let shell = c"/bin/sh";
        let mut values = [
            shell.to_owned(),
            c"-c".to_owned(),
            c"ulimit -u 0 || exit 1; exec \"$@\"".to_owned(),
            c"mundam-proof".to_owned(),
        ]
        .to_vec();
        if stateless {
            // Only the trusted profile and the exact verified test image enter the policy.
            // On newer macOS, dyld needs to open the root directory during startup.
            // The literal rule admits the directory itself without admitting its children.
            let mut worker = b"WORKER=".to_vec();
            worker.extend_from_slice(executable.as_os_str().as_bytes());
            values.extend([
                c"/usr/bin/sandbox-exec".to_owned(),
                c"-D".to_owned(),
                CString::new(worker)?,
                c"-p".to_owned(),
                c"(version 1) (deny default)
                    (allow process-exec (literal (param \"WORKER\")))
                    (allow file-read-data (literal \"/\"))
                    (allow file-read* (literal (param \"WORKER\"))
                        (subpath \"/System/Library\") (subpath \"/usr/lib\"))
                    (allow sysctl-read)"
                    .to_owned(),
            ]);
        }
        values.push(CString::new(executable.as_os_str().as_bytes())?);
        for argument in arguments {
            values.push(CString::new(argument.as_bytes())?);
        }
        let mut arguments: Vec<_> = values
            .iter()
            .map(|value| value.as_ptr().cast_mut())
            .collect();
        arguments.push(ptr::null_mut());
        let environment = [ptr::null_mut::<libc::c_char>()];
        let mut process = 0;
        // The null-terminated arrays and their strings remain live during spawn.
        check_status(libc::posix_spawn(
            &mut process,
            shell.as_ptr(),
            &actions.0,
            &attributes.0,
            arguments.as_ptr(),
            environment.as_ptr(),
        ))?;
        Ok((FixtureProcess(Some(process)), host))
    }
}

/// Owns one spawned test process and reaps it on exit or cancellation.
pub(super) struct FixtureProcess(Option<libc::pid_t>);

pub(super) struct FixtureExit {
    pub status: ExitStatus,
    pub peak_resident_bytes: u64,
}

impl FixtureProcess {
    fn poll_exit(&mut self, flags: libc::c_int) -> io::Result<Option<FixtureExit>> {
        let Some(process) = self.0 else {
            return Ok(None);
        };
        let mut status = 0;
        let mut usage = MaybeUninit::<libc::rusage>::uninit();
        loop {
            // SAFETY: This wrapper alone waits on the PID. Both output slots are writable.
            let result = unsafe { libc::wait4(process, &mut status, flags, usage.as_mut_ptr()) };
            if result == process {
                self.0 = None;
                // SAFETY: wait4 filled the usage record for the exited process.
                let usage = unsafe { usage.assume_init() };
                return Ok(Some(FixtureExit {
                    status: ExitStatus::from_raw(status),
                    peak_resident_bytes: u64::try_from(usage.ru_maxrss)
                        .map_err(io::Error::other)?,
                }));
            }
            if result == 0 {
                return Ok(None);
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if error.raw_os_error() == Some(libc::ECHILD) {
                self.0 = None;
            }
            return Err(error);
        }
    }

    pub(super) async fn wait(&mut self) -> io::Result<FixtureExit> {
        while self.0.is_some() {
            if let Some(status) = self.poll_exit(libc::WNOHANG)? {
                return Ok(status);
            }
            sleep(Duration::from_millis(5)).await;
        }
        Err(io::Error::other("fixture process was already reaped"))
    }

    pub(super) fn stop(&mut self) -> io::Result<()> {
        let Some(process) = self.0 else { return Ok(()) };
        // SAFETY: The owned child has not yet been reaped, so the PID cannot be reused.
        let result = unsafe { libc::kill(process, libc::SIGKILL) };
        if result != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        self.poll_exit(0)?;
        Ok(())
    }
}

impl Drop for FixtureProcess {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
