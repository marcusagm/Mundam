//! Applies the macOS probe's process limit before it accepts broker input.

use std::io;

/// Sets a permanent process limit for this unprivileged helper.
///
/// # Errors
/// Rejects a privileged process or a kernel failure to apply the limit.
pub fn restrict_process_creation() -> io::Result<()> {
    // SAFETY: These credential queries have no pointer arguments or side effects.
    if unsafe { libc::getuid() == 0 || libc::geteuid() == 0 } {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the macOS runtime probe requires an unprivileged account",
        ));
    }
    let limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: setrlimit reads the initialized limit for the current process.
    if unsafe { libc::setrlimit(libc::RLIMIT_NPROC, &limit) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
