//! Creates and owns a macOS child with explicitly inherited descriptors.

use super::identity::verify_process;
use std::{
    ffi::{CString, OsStr, OsString},
    io,
    mem::MaybeUninit,
    os::unix::{ffi::OsStrExt, io::AsRawFd, net::UnixStream, process::ExitStatusExt},
    path::Path,
    process::ExitStatus,
    ptr,
    time::Duration,
};
use tokio::time::sleep;

/// Bytes that precede the broker protocol in the experimental helper.
pub const STATELESS_READY: u8 = b'R';
pub const STATELESS_APPROVED: u8 = b'A';

/// Denies external services and writes in the local stateless qualification.
pub const STATELESS_PROFILE: &str = r#"(version 1) (deny default)
    (allow process-exec (literal (param "WORKER")))
    (allow file-read-data (literal "/"))
    (allow file-read* (literal (param "WORKER"))
        (subpath "/System/Library") (subpath "/usr/lib"))
    (allow sysctl-read)"#;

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

/// Applies the laboratory profile before exec and checks the final waiting helper.
///
/// # Errors
/// Refuses a failed sandbox startup, missing handshake or unexpected code identity.
pub fn launch_stateless_verified(
    executable: &Path,
    arguments: &[&OsStr],
    approved: &str,
) -> io::Result<(NativeChild, tokio::net::UnixStream)> {
    let (mut process, stream) = spawn_stateless(executable, arguments)?;
    if let Err(error) = authorize_stateless_helper(&process, &stream, approved) {
        process.stop()?;
        return Err(error);
    }
    Ok((process, stream))
}

/// Starts the pre-exec sandbox without authorizing the broker handshake.
pub fn spawn_stateless(
    executable: &Path,
    arguments: &[&OsStr],
) -> io::Result<(NativeChild, tokio::net::UnixStream)> {
    if !executable.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid helper path",
        ));
    }
    let mut worker = OsString::from("WORKER=");
    worker.push(executable);
    let mut command = vec![
        OsStr::new("-D"),
        worker.as_os_str(),
        OsStr::new("-p"),
        OsStr::new(STATELESS_PROFILE),
        executable.as_os_str(),
    ];
    command.extend_from_slice(arguments);
    spawn(Path::new("/usr/bin/sandbox-exec"), &command, false)
}

fn authorize_stateless_helper(
    process: &NativeChild,
    stream: &tokio::net::UnixStream,
    approved: &str,
) -> io::Result<()> {
    let mut descriptor = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: The descriptor belongs to the live socket and the poll slot is writable.
    let ready = unsafe { libc::poll(&mut descriptor, 1, 2_000) };
    if ready < 0 {
        return Err(io::Error::last_os_error());
    }
    if ready == 0 {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "sandboxed helper did not respond",
        ));
    }
    let mut marker = 0u8;
    // SAFETY: The live stream has no other reader yet; marker has room for one byte.
    let received = unsafe { libc::recv(descriptor.fd, (&mut marker as *mut u8).cast(), 1, 0) };
    if received != 1 || marker != STATELESS_READY {
        return Err(io::Error::other("invalid sandboxed helper handshake"));
    }
    process.verify(approved)?;
    let approved_marker = STATELESS_APPROVED;
    // SAFETY: The live stream has no other writer yet; the marker is one byte.
    let sent = unsafe {
        libc::send(
            descriptor.fd,
            (&raw const approved_marker).cast(),
            1,
            libc::MSG_NOSIGNAL,
        )
    };
    if sent != 1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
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
    fn verify(&self, approved: &str) -> io::Result<()> {
        let process = self
            .0
            .ok_or_else(|| io::Error::other("helper process was already reaped"))?;
        verify_process(process, approved)
    }

    /// Resumes a suspended child only after dynamic signature verification.
    /// # Errors
    /// Rejects identity mismatches, reaped children and failed signals.
    pub fn verify_and_resume(&self, approved: &str) -> io::Result<()> {
        let process = self
            .0
            .ok_or_else(|| io::Error::other("helper process was already reaped"))?;
        self.verify(approved)?;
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
