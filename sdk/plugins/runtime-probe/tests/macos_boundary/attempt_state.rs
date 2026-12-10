//! Compares persistent App Sandbox identity with a distinct identity after cancellation.

use super::{
    proof::test_bundle,
    spawn::{FixtureProcess, fixture_cdhash, restricted, stateless},
};
use std::{
    env,
    ffi::OsStr,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::ExitStatus,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    time::timeout,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Launcher = fn(&Path, &[&OsStr]) -> io::Result<(FixtureProcess, tokio::net::UnixStream)>;

const DEADLINE: Duration = Duration::from_secs(5);
const MARKER: &[u8] = b"mundam disposable attempt state";
const MARKER_NAME: &str = ".mundam-disposable-attempt-marker";
const FRESH_MARKER_NAME: &str = ".mundam-disposable-fresh-marker";
const CONTAINER_PREFIX: &str = "com.mundam.runtime-boundary.";

enum ControlOutcome {
    Response(String),
    Aborted(ExitStatus),
}

/// Performs one bounded operation on an explicitly named disposable marker.
pub(super) fn native_control() -> TestResult {
    let operation = env::args_os().nth(2).ok_or("missing state operation")?;
    let marker = PathBuf::from(env::args_os().nth(3).ok_or("missing marker path")?);
    if ![MARKER_NAME, FRESH_MARKER_NAME]
        .iter()
        .any(|name| marker.file_name() == Some(OsStr::new(name)))
    {
        return Err("invalid disposable marker name".into());
    }
    let mut output = io::stdout().lock();
    match operation.to_str() {
        Some("write") | Some("write-and-wait") => {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&marker);
            match file {
                Ok(mut file) => file.write_all(MARKER)?,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    writeln!(output, "denied")?;
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            }
            writeln!(output, "written")?;
            output.flush()?;
            if operation == "write-and-wait" {
                io::stdin().read_exact(&mut [0; 1])?;
            }
        }
        Some("read") => match fs::read(&marker) {
            Ok(contents) if contents == MARKER => writeln!(output, "present")?,
            Ok(_) => return Err("unexpected marker contents".into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => writeln!(output, "absent")?,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                writeln!(output, "denied")?
            }
            Err(error) => return Err(error.into()),
        },
        Some("remove") => match fs::remove_file(&marker) {
            Ok(()) => writeln!(output, "removed")?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => writeln!(output, "absent")?,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                writeln!(output, "denied")?
            }
            Err(error) => return Err(error.into()),
        },
        Some("remove-container") => {
            let container = match own_cleanup_container(&marker) {
                Ok(container) => container,
                Err(error) => {
                    writeln!(output, "fixture refused: {error}")?;
                    return Ok(());
                }
            };
            match fs::remove_dir_all(container) {
                Ok(()) => writeln!(output, "removed")?,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    writeln!(output, "denied")?
                }
                Err(error) => writeln!(output, "removal failed: {error}")?,
            }
        }
        _ => return Err("unknown marker operation".into()),
    }
    Ok(())
}

fn own_cleanup_container(marker: &Path) -> TestResult<&Path> {
    let executable = env::current_exe()?;
    let label = executable
        .ancestors()
        .nth(3)
        .and_then(Path::file_stem)
        .and_then(OsStr::to_str)
        .filter(|label| label.starts_with("cleanup-tmp"))
        .ok_or("not a signed cleanup fixture")?;
    let container = marker
        .parent()
        .and_then(Path::parent)
        .ok_or("missing cleanup container")?;
    let container_home = container.parent().ok_or("missing container parent")?;
    if !container_home.ends_with("Library/Containers")
        || !container_home.is_absolute()
        || marker != marker_path(container_home, label)
    {
        return Err("not the cleanup fixture's container".into());
    }
    Ok(container)
}

async fn run_control(executable: &Path, operation: &str, marker: &Path) -> TestResult<String> {
    match run_with(restricted, executable, operation, marker).await? {
        ControlOutcome::Response(response) => Ok(response),
        ControlOutcome::Aborted(status) => {
            Err(format!("state control failed during {operation}: {status}").into())
        }
    }
}

async fn run_with(
    launch: Launcher,
    executable: &Path,
    operation: &str,
    marker: &Path,
) -> TestResult<ControlOutcome> {
    let arguments = [
        OsStr::new("--state-control"),
        OsStr::new(operation),
        marker.as_os_str(),
    ];
    let (mut child, stream) = launch(executable, &arguments)?;
    let mut response = String::new();
    let mut channel = BufReader::new(stream);
    timeout(DEADLINE, channel.read_line(&mut response)).await??;

    if operation == "write-and-wait" {
        if response != "written\n" {
            return Err("cancelled fixture did not report its write".into());
        }
        let exit = child.kill_and_reap()?.ok_or("fixture was not reaped")?;
        if exit.status.signal() != Some(libc::SIGKILL) {
            return Err(format!("expected SIGKILL after marker write, got {}", exit.status).into());
        }
    } else {
        let exit = timeout(DEADLINE, child.wait()).await??;
        if !exit.status.success() {
            if response.is_empty()
                && matches!(exit.status.signal(), Some(libc::SIGABRT | libc::SIGTRAP))
            {
                return Ok(ControlOutcome::Aborted(exit.status));
            }
            return Err(format!("state control failed during {operation}: {}", exit.status).into());
        }
    }
    Ok(ControlOutcome::Response(response.trim_end().to_owned()))
}

async fn expect_control(
    executable: &Path,
    operation: &str,
    marker: &Path,
    expected: &str,
) -> TestResult {
    let response = run_control(executable, operation, marker).await?;
    if response != expected {
        return Err(format!(
            "state control {operation} returned {response:?}, expected {expected:?}"
        )
        .into());
    }
    Ok(())
}

fn marker_path(container_home: &Path, label: &str) -> PathBuf {
    container_home
        .join(format!("{CONTAINER_PREFIX}{label}"))
        .join("Data")
        .join(MARKER_NAME)
}

/// Compares reuse and relocation of pre-signed helpers in an intact host bundle.
pub(super) async fn run_presigned_containers() -> TestResult {
    let workspace = tempfile::tempdir()?;
    let root = fs::canonicalize(workspace.path())?;
    let run_id = root
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or("missing fixture ID")?;
    let run_id = run_id.trim_start_matches('.');
    let host_label = format!("sealed-{run_id}");
    let first_label = format!("sealed-{run_id}-a");
    let second_label = format!("sealed-{run_id}-b");
    let binary = env::current_exe()?;
    test_bundle(&root, &host_label, &binary).await?;
    let host = root.join(format!("{host_label}.app"));
    let helpers = host.join("Contents/Helpers");
    let first = test_bundle(&helpers, &first_label, &binary).await?;
    let second = test_bundle(&helpers, &second_label, &binary).await?;
    fs::remove_file(helpers.join("sandbox.plist"))?;
    if !Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-", "--preserve-metadata=entitlements"])
        .arg(&host)
        .status()
        .await?
        .success()
    {
        return Err("could not reseal host with its signed helpers".into());
    }
    assert!(verify_bundle(&host).await?);

    let relocated = root.join("Relocated host.app");
    if !Command::new("/usr/bin/ditto")
        .arg(&host)
        .arg(&relocated)
        .status()
        .await?
        .success()
    {
        return Err("could not relocate the signed fixture".into());
    }
    assert!(verify_bundle(&relocated).await?);
    let relocated_first = relocated.join(first.strip_prefix(&host)?);
    let relocated_second = relocated.join(second.strip_prefix(&host)?);
    let first_cdhash = fixture_cdhash(&first)?;
    let second_cdhash = fixture_cdhash(&second)?;
    assert_ne!(first_cdhash, second_cdhash);
    assert_eq!(first_cdhash, fixture_cdhash(&relocated_first)?);
    assert_eq!(second_cdhash, fixture_cdhash(&relocated_second)?);

    let container_home = env::home_dir()
        .ok_or("missing fixture home")?
        .join("Library/Containers");
    let first_marker = marker_path(&container_home, &first_label);
    let second_marker = marker_path(&container_home, &second_label);
    let proof: TestResult = async {
        expect_control(&first, "read", &first_marker, "absent").await?;
        expect_control(&first, "write-and-wait", &first_marker, "written").await?;
        expect_control(&relocated_first, "read", &first_marker, "present").await?;
        expect_control(&relocated_second, "read", &second_marker, "absent").await?;
        expect_control(&relocated_second, "read", &first_marker, "denied").await?;
        expect_control(&relocated_second, "write-and-wait", &second_marker, "written").await?;
        expect_control(&second, "read", &second_marker, "present").await?;
        expect_control(&first, "read", &second_marker, "denied").await?;
        eprintln!("The two pre-signed identities were isolated; both reused their markers after relocation.");

        let relocated_plist = relocated_first
            .ancestors()
            .nth(2)
            .ok_or("missing relocated helper contents")?
            .join("Info.plist");
        let plist = fs::read_to_string(&relocated_plist)?;
        let modified = plist.replace(&format!("{CONTAINER_PREFIX}{first_label}"), "org.mundam.invalid-relocated-fixture");
        assert_ne!(modified, plist);
        fs::write(relocated_plist, modified)?;
        assert!(!verify_bundle(&relocated).await?);
        assert!(verify_bundle(&host).await?);
        eprintln!("Changing the relocated helper's bundle identifier invalidated the outer signature.");
        Ok(())
    }.await;
    let (first_cleanup, second_cleanup) = tokio::join!(
        run_control(&first, "remove", &first_marker),
        run_control(&second, "remove", &second_marker),
    );
    for cleanup in [first_cleanup, second_cleanup] {
        if !matches!(cleanup?.as_str(), "removed" | "absent") {
            return Err("could not remove a fixture marker".into());
        }
    }
    expect_control(&first, "read", &first_marker, "absent").await?;
    expect_control(&second, "read", &second_marker, "absent").await?;
    proof?;
    workspace.close()?;
    for label in [&first_label, &second_label] {
        let container = container_home.join(format!("{CONTAINER_PREFIX}{label}"));
        assert!(
            container.try_exists()?,
            "expected the OS-managed fixture container to survive bundle removal"
        );
    }
    eprintln!("Both OS-managed containers remained after removing the test bundles.");
    Ok(())
}

async fn verify_bundle(path: &Path) -> io::Result<bool> {
    let result = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--deep"])
        .arg(path)
        .output()
        .await?;
    Ok(result.status.success())
}

/// Exercises the extra laboratory policy on the same signed identity and its own container.
pub(super) async fn run_stateless_container() -> TestResult {
    let workspace = tempfile::tempdir()?;
    let root = fs::canonicalize(workspace.path())?;
    let run_id = root
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or("missing fixture ID")?;
    let label = format!("stateless-{}", run_id.trim_start_matches('.'));
    let container_home = env::home_dir()
        .ok_or("missing fixture home")?
        .join("Library/Containers");
    let executable = test_bundle(&root, &label, &env::current_exe()?).await?;
    let previous = marker_path(&container_home, &label);
    let fresh = previous.with_file_name(FRESH_MARKER_NAME);

    let proof: TestResult = async {
        expect_control(&executable, "read", &previous, "absent").await?;
        expect_control(&executable, "write-and-wait", &previous, "written").await?;
        expect_control(&executable, "read", &previous, "present").await?;
        for (operation, marker) in [
            ("read", &previous),
            ("remove", &previous),
            ("write", &fresh),
        ] {
            match run_with(stateless, &executable, operation, marker).await? {
                ControlOutcome::Response(response) if response == "denied" => {
                    eprintln!("Laboratory policy denied {operation} in the signed helper's own container.");
                }
                ControlOutcome::Response(response) => {
                    return Err(format!("laboratory policy returned {response:?} for {operation}").into());
                }
                ControlOutcome::Aborted(status) => {
                    eprintln!("Signed helper aborted without a response for {operation} under the laboratory policy: {status}");
                }
            }
        }
        expect_control(&executable, "read", &previous, "present").await?;
        expect_control(&executable, "read", &fresh, "absent").await?;
        Ok(())
    }
    .await;
    let previous_cleanup = run_control(&executable, "remove", &previous).await;
    let fresh_cleanup = run_control(&executable, "remove", &fresh).await;
    for result in [previous_cleanup, fresh_cleanup] {
        if !matches!(result?.as_str(), "removed" | "absent") {
            return Err("could not remove the disposable marker".into());
        }
    }
    expect_control(&executable, "read", &previous, "absent").await?;
    expect_control(&executable, "read", &fresh, "absent").await?;
    proof?;
    eprintln!(
        "The original marker was unchanged; the new marker was absent. Both test paths are clean."
    );
    workspace.close()?;
    Ok(())
}

/// Tries to reclaim a fresh container from a trusted relaunch of its signed owner.
pub(super) async fn run_container_cleanup() -> TestResult {
    let workspace = tempfile::tempdir()?;
    let root = fs::canonicalize(workspace.path())?;
    let run_id = root
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or("missing fixture ID")?;
    let label = format!("cleanup-{}", run_id.trim_start_matches('.'));
    let container_home = env::home_dir()
        .ok_or("missing fixture home")?
        .join("Library/Containers");
    let marker = marker_path(&container_home, &label);
    let container = container_home.join(format!("{CONTAINER_PREFIX}{label}"));
    if container.try_exists()? {
        return Err("cleanup test requires a fresh container".into());
    }
    let executable = test_bundle(&root, &label, &env::current_exe()?).await?;

    expect_control(&executable, "write-and-wait", &marker, "written").await?;
    expect_control(&executable, "read", &marker, "present").await?;
    let removal = run_control(&executable, "remove-container", &marker).await;
    if container.try_exists()? {
        let response = run_control(&executable, "remove", &marker).await?;
        if !matches!(response.as_str(), "removed" | "absent") {
            return Err(format!("unexpected marker cleanup result {response:?}").into());
        }
        expect_control(&executable, "read", &marker, "absent").await?;
    }
    match removal?.as_str() {
        "removed" if !container.try_exists()? => {
            eprintln!("Signed owner removed its container after forced cancellation.");
            expect_control(&executable, "read", &marker, "absent").await?;
            expect_control(&executable, "remove-container", &marker, "removed").await?;
            if container.try_exists()? {
                return Err("the recreated container remained after final cleanup".into());
            }
            eprintln!("Relaunch found no previous marker; the recreated container was removed.");
        }
        "denied" if container.try_exists()? => {
            eprintln!("Signed owner received permission denied while removing its container.");
            eprintln!("The test marker is absent; the operating system container remains.");
        }
        response => {
            return Err(format!("inconsistent container cleanup result {response:?}").into());
        }
    }
    workspace.close()?;
    Ok(())
}

/// Verifies marker visibility after cancellation and cleanup by each signed owner.
pub(super) async fn run() -> TestResult {
    let workspace = tempfile::tempdir()?;
    let root = fs::canonicalize(workspace.path())?;
    let run_id = root
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or("missing fixture ID")?;
    let run_id = run_id.trim_start_matches('.');
    let first_label = format!("state-{run_id}-a");
    let second_label = format!("state-{run_id}-b");
    let executable = env::current_exe()?;
    let first = test_bundle(&root, &first_label, &executable).await?;
    let second = test_bundle(&root, &second_label, &executable).await?;
    let container_home = env::home_dir()
        .ok_or("missing fixture home")?
        .join("Library/Containers");
    let first_marker = marker_path(&container_home, &first_label);
    let second_marker = marker_path(&container_home, &second_label);

    let proof = async {
        expect_control(&first, "read", &first_marker, "absent").await?;
        expect_control(&first, "write-and-wait", &first_marker, "written").await?;
        expect_control(&first, "read", &first_marker, "present").await?;
        expect_control(&second, "read", &second_marker, "absent").await?;
        expect_control(&second, "read", &first_marker, "denied").await?;
        expect_control(&second, "write", &second_marker, "written").await
    }
    .await;
    let (first_cleanup, second_cleanup) = tokio::join!(
        expect_control(&first, "remove", &first_marker, "removed"),
        expect_control(&second, "remove", &second_marker, "removed"),
    );
    if let Err(error) = &first_cleanup {
        eprintln!("First fixture cleanup: {error}");
    }
    if let Err(error) = &second_cleanup {
        eprintln!("Second fixture cleanup: {error}");
    }
    proof?;
    first_cleanup?;
    second_cleanup?;
    expect_control(&first, "read", &first_marker, "absent").await?;
    expect_control(&second, "read", &second_marker, "absent").await?;
    eprintln!("Cancelled App Sandbox attempt retained its marker under the same identity.");
    eprintln!("The distinct identity had a fresh container and could not read the first marker.");
    eprintln!("Both signed owners removed their test markers.");
    workspace.close()?;
    Ok(())
}
