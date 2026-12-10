//! Launches the sandbox proof and its alternative laboratory controls.

use mundam_runtime_transport::macos::qualification::spawn;
pub(super) use mundam_runtime_transport::macos::qualification::{
    NativeChild as FixtureProcess, launch_verified as direct_verified,
};
use std::{
    ffi::{OsStr, OsString},
    io,
    os::unix::process::ExitStatusExt,
    path::Path,
    process::Command,
    time::Duration,
};
use tokio::{io::AsyncReadExt, time::timeout};

/// Spawns a signed fixture with an empty environment and one bidirectional stream.
pub(super) fn restricted(
    executable: &Path,
    arguments: &[&OsStr],
) -> io::Result<(FixtureProcess, tokio::net::UnixStream)> {
    shell_fixture(executable, arguments, false)
}

/// Runs an independent experiment with a deny-by-default filesystem policy.
pub(super) fn stateless(
    executable: &Path,
    arguments: &[&OsStr],
) -> io::Result<(FixtureProcess, tokio::net::UnixStream)> {
    shell_fixture(executable, arguments, true)
}

/// Starts the signed executable directly so it can apply its own process limit.
pub(super) fn direct(
    executable: &Path,
    arguments: &[&OsStr],
) -> io::Result<(FixtureProcess, tokio::net::UnixStream)> {
    let approved = fixture_cdhash(executable)?;
    direct_verified(executable, arguments, &approved)
}

pub(super) fn fixture_cdhash(executable: &Path) -> io::Result<String> {
    let signature = Command::new("/usr/bin/codesign")
        .args(["--display", "--verbose=4"])
        .arg(executable)
        .output()?;
    let details = String::from_utf8_lossy(&signature.stderr);
    if !signature.status.success() {
        return Err(io::Error::other(
            "could not read the signed fixture identity",
        ));
    }
    details
        .lines()
        .find_map(|line| line.strip_prefix("CDHash="))
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other("signed fixture has no CDHash"))
}

/// Confirms that an unpublished signature requirement prevents entry to fixture code.
pub(super) async fn check_rejected_identity(executable: &Path) -> io::Result<()> {
    let unapproved = "0000000000000000000000000000000000000000";
    let (mut process, mut stream) = spawn(executable, &[OsStr::new("--identity-control")], true)?;
    let rejection = process
        .verify_and_resume(unapproved)
        .expect_err("unapproved helper identity");
    assert_eq!(rejection.kind(), io::ErrorKind::PermissionDenied);
    let exit = process
        .kill_and_reap()?
        .ok_or_else(|| io::Error::other("rejected fixture was not reaped"))?;
    assert_eq!(exit.status.signal(), Some(libc::SIGKILL));
    let mut output = Vec::new();
    timeout(Duration::from_secs(5), stream.read_to_end(&mut output)).await??;
    assert!(
        output.is_empty(),
        "rejected fixture reached its entry point"
    );
    eprintln!(
        "macOS refused and reaped the suspended helper with an unapproved CDHash: {rejection}"
    );
    Ok(())
}

fn shell_fixture(
    executable: &Path,
    arguments: &[&OsStr],
    stateless: bool,
) -> io::Result<(FixtureProcess, tokio::net::UnixStream)> {
    let mut command = vec![
        OsString::from("-c"),
        OsString::from("ulimit -u 0 || exit 1; exec \"$@\""),
        OsString::from("mundam-proof"),
    ];
    if stateless {
        // dyld needs to open the root directory without reading its descendants.
        let mut worker = OsString::from("WORKER=");
        worker.push(executable);
        command.extend([
            OsString::from("/usr/bin/sandbox-exec"),
            OsString::from("-D"),
            worker,
            OsString::from("-p"),
            OsString::from(
                r#"(version 1) (deny default)
                (allow process-exec (literal (param "WORKER")))
                (allow file-read-data (literal "/"))
                (allow file-read* (literal (param "WORKER"))
                    (subpath "/System/Library") (subpath "/usr/lib"))
                (allow sysctl-read)"#,
            ),
        ]);
    }
    command.push(executable.as_os_str().to_owned());
    command.extend(arguments.iter().map(|argument| argument.to_os_string()));
    let command: Vec<&OsStr> = command.iter().map(OsString::as_os_str).collect();
    spawn(Path::new("/bin/sh"), &command, false)
}
