//! Applies the macOS probe's process limit before it accepts broker input.

use std::io;

/// Waits for signature verification without leaving a stopped child on supervisor exit.
///
/// # Errors
/// Rejects a closed broker channel or invalid acknowledgement before accepting input.
#[cfg(feature = "macos-stateless-qualification")]
pub fn await_signature_verification() -> io::Result<()> {
    use mundam_runtime_transport::macos::qualification::{STATELESS_APPROVED, STATELESS_READY};
    use std::io::{Read, Write};

    let mut output = io::stdout().lock();
    output.write_all(&[STATELESS_READY])?;
    output.flush()?;
    let mut approval = [0];
    io::stdin().read_exact(&mut approval)?;
    if approval != [STATELESS_APPROVED] {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid qualification acknowledgement",
        ));
    }
    Ok(())
}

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
