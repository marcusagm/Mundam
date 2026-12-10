//! Creates and owns a macOS child with explicitly inherited descriptors.

use super::identity::verify_suspended_process;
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

/// Starts suspended and resumes only after matching the trusted CDHash.
/// # Errors
/// Reports native launch, verification, signaling or reaping failures.
pub fn launch_verified(
    executable: &Path,
    arguments: &[&OsStr],
    approved: &str,
) -> io::Result<(NativeChild, tokio::net::UnixStream)> {
    let (mut process, stream) = spawn(executable, arguments, true)?;
    if let Err(error) = process.verify_and_resume(approved) {
        process.stop()?;
        return Err(error);
    }
    Ok((process, stream))
}

/// Starts a host-selected command with only the private broker stream and stderr.
/// # Errors
/// Rejects invalid command arguments or a failure to create the socket or child.
pub fn spawn(
    executable: &Path,
    arguments: &[&OsStr],
    suspended: bool,
) -> io::Result<(NativeChild, tokio::net::UnixStream)> {
    if !executable.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid helper path",
        ));
    }
    let mut values = Vec::with_capacity(arguments.len() + 1);
    values.push(CString::new(executable.as_os_str().as_bytes())?);
    for argument in arguments {
        values.push(CString::new(argument.as_bytes())?);
    }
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
        let mut flags = libc::POSIX_SPAWN_CLOEXEC_DEFAULT;
        if suspended {
            flags |= libc::POSIX_SPAWN_START_SUSPENDED;
        }
        check_status(libc::posix_spawnattr_setflags(
            &mut attributes.0,
            flags as libc::c_short,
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
            values[0].as_ptr(),
            &actions.0,
            &attributes.0,
            arguments.as_ptr(),
            environment.as_ptr(),
        ))?;
        Ok((NativeChild(Some(process)), host))
    }
}

/// Owns one spawned helper process and reaps it on exit or cancellation.
pub struct NativeChild(Option<libc::pid_t>);

pub struct NativeExit {
    pub status: ExitStatus,
    pub peak_resident_bytes: u64,
}

impl NativeChild {
    /// Resumes a suspended child only after dynamic signature verification.
    /// # Errors
    /// Rejects identity mismatches, reaped children and failed signals.
    pub fn verify_and_resume(&self, approved: &str) -> io::Result<()> {
        let process = self
            .0
            .ok_or_else(|| io::Error::other("helper process was already reaped"))?;
        verify_suspended_process(process, approved)?;
        // SAFETY: The process belongs to this wrapper and has not been reaped.
        if unsafe { libc::kill(process, libc::SIGCONT) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn poll_exit(&mut self, flags: libc::c_int) -> io::Result<Option<NativeExit>> {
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
                return Ok(Some(NativeExit {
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

    /// Waits for exit and reaps the owned child.
    /// # Errors
    /// Reports an invalid wait or a failure from wait4.
    pub async fn wait(&mut self) -> io::Result<NativeExit> {
        while self.0.is_some() {
            if let Some(status) = self.poll_exit(libc::WNOHANG)? {
                return Ok(status);
            }
            sleep(Duration::from_millis(5)).await;
        }
        Err(io::Error::other("helper process was already reaped"))
    }

    /// Terminates and reaps the child if it is still owned.
    /// # Errors
    /// Reports a signaling or reaping failure.
    pub fn stop(&mut self) -> io::Result<()> {
        self.kill_and_reap()?;
        Ok(())
    }

    /// Returns the reaped status so cancellation can be distinguished from normal exit.
    /// # Errors
    /// Reports a signaling or reaping failure.
    pub fn kill_and_reap(&mut self) -> io::Result<Option<NativeExit>> {
        let Some(process) = self.0 else {
            return Ok(None);
        };
        // SAFETY: The owned child has not yet been reaped, so the PID cannot be reused.
        let result = unsafe { libc::kill(process, libc::SIGKILL) };
        if result != 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        self.poll_exit(0)
    }
}

impl Drop for NativeChild {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
