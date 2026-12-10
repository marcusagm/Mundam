//! Tests whether a supervisor can discard each writable tree under a fixed sandbox identity.

use super::{
    proof::test_bundle,
    spawn::{direct_verified, fixture_cdhash},
};
use std::{
    env,
    ffi::{CStr, OsStr},
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    os::unix::{ffi::OsStrExt, fs::symlink, process::ExitStatusExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{io::AsyncReadExt, time::timeout};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DEADLINE: Duration = Duration::from_secs(5);
const MARKER: &str = ".mundam-reset-fixture";

fn darwin_cache() -> io::Result<PathBuf> {
    let mut path = [0u8; 4096];
    // SAFETY: confstr writes at most the supplied number of bytes into the buffer.
    let length = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_CACHE_DIR,
            path.as_mut_ptr().cast(),
            path.len(),
        )
    };
    if length < 2 || length > path.len() {
        return Err(io::Error::other("could not resolve the Darwin cache"));
    }
    let value = CStr::from_bytes_with_nul(&path[..length]).map_err(io::Error::other)?;
    Ok(PathBuf::from(OsStr::from_bytes(value.to_bytes())))
}

fn assert_absent(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::other("previous attempt state is still present")),
    }
}

/// Reads or writes synthetic state inside the fixture's two writable trees.
pub(super) fn native_control() -> TestResult {
    mundam_runtime_probe::macos::restrict_process_creation()?;
    let operation = env::args()
        .nth(2)
        .ok_or("missing reset control operation")?;
    let data = PathBuf::from(env::args_os().nth(3).ok_or("missing fixture Data path")?);
    let external = PathBuf::from(
        env::args_os()
            .nth(4)
            .ok_or("missing external control path")?,
    );
    let container = data.parent().ok_or("missing fixture container")?;
    let cache = darwin_cache()?;
    assert_eq!(cache.file_name(), container.file_name());
    let paths = [
        data.join(MARKER),
        cache.join(MARKER),
        data.join("tmp").join(MARKER),
    ];
    if operation == "inspect" {
        for path in paths {
            assert_absent(&path)?;
        }
        println!("empty");
        return Ok(());
    }
    if operation != "write" {
        return Err("unknown reset control operation".into());
    }

    for path in paths {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?
            .write_all(b"discard this")?;
    }
    symlink(external, data.join("external-control-link"))?;
    let root_marker = container.join(MARKER);
    let root_write = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&root_marker);
    match root_write {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
        Err(error) => return Err(error.into()),
        Ok(_) => {
            fs::remove_file(root_marker)?;
            return Err("fixture could write at the container root".into());
        }
    }
    println!("written");
    io::stdout().flush()?;
    io::stdin().read_exact(&mut [0; 1])?;
    Ok(())
}

/// Compares two launches of the same approved code before and after discarding its state.
pub(super) async fn run() -> TestResult {
    let workspace = tempfile::tempdir()?;
    let workspace_path = fs::canonicalize(workspace.path())?;
    let label = format!(
        "reset-{}",
        workspace_path
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or("missing fixture ID")?
            .trim_start_matches('.')
    );
    let identifier = format!("com.mundam.runtime-boundary.{label}");
    let container = env::home_dir()
        .ok_or("missing fixture home")?
        .join("Library/Containers")
        .join(&identifier);
    let data = container.join("Data");
    let cache = darwin_cache()?.join(&identifier);
    assert_absent(&container)?;
    assert_absent(&cache)?;
    let executable = test_bundle(&workspace_path, &label, &env::current_exe()?).await?;
    let approved_cdhash = fixture_cdhash(&executable)?;
    let external = workspace_path.join("external.txt");
    fs::write(&external, b"control")?;

    let arguments = |operation| {
        [
            OsStr::new("--reset-control"),
            operation,
            data.as_os_str(),
            external.as_os_str(),
        ]
    };
    let (mut child, mut stream) = direct_verified(
        &executable,
        &arguments(OsStr::new("write")),
        &approved_cdhash,
    )?;
    let mut response = [0; b"written\n".len()];
    timeout(DEADLINE, stream.read_exact(&mut response)).await??;
    assert_eq!(&response, b"written\n");
    let exit = child.kill_and_reap()?.ok_or("fixture was not reaped")?;
    assert_eq!(exit.status.signal(), Some(libc::SIGKILL));
    assert_eq!(fs::read(data.join(MARKER))?, b"discard this");
    assert_eq!(fs::read(cache.join(MARKER))?, b"discard this");

    fs::remove_dir_all(&data)?;
    fs::remove_dir_all(&cache)?;
    assert_absent(&data)?;
    assert_absent(&cache)?;
    assert_eq!(fs::read(&external)?, b"control");
    assert!(
        container
            .join(".com.apple.containermanagerd.metadata.plist")
            .is_file()
    );

    let (mut child, mut stream) = direct_verified(
        &executable,
        &arguments(OsStr::new("inspect")),
        &approved_cdhash,
    )?;
    let mut response = Vec::new();
    timeout(DEADLINE, stream.read_to_end(&mut response)).await??;
    let exit = timeout(DEADLINE, child.wait()).await??;
    assert!(exit.status.success());
    assert_eq!(&response, b"empty\n");
    assert!(data.is_dir() && cache.is_dir());
    fs::remove_dir_all(data)?;
    fs::remove_dir_all(cache)?;
    eprintln!(
        "After SIGKILL the supervisor discarded Data and the Darwin cache. The same CDHash relaunched without the previous markers."
    );
    workspace.close()?;
    Ok(())
}
