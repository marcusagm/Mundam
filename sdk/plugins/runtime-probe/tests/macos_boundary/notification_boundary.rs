//! Compares native IPC visibility across the two qualification sandboxes.

use super::{
    proof::test_bundle,
    spawn::{direct, stateless},
};
use std::{
    env,
    ffi::{CStr, CString, OsStr, c_char},
    io::{self, Read, Write},
    os::unix::process::ExitStatusExt,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    time::timeout,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DEADLINE: Duration = Duration::from_secs(5);
const NOTIFY_OK: u32 = 0;
const NOTIFY_NOT_AUTHORIZED: u32 = 7;
const NOTIFY_SERVER_NOT_FOUND: u32 = 9;
const MARKER: u64 = 62_715;
const NAMESPACE: &str = "org.mundam.runtime-boundary.notification.";

unsafe extern "C" {
    fn notify_register_check(name: *const c_char, token: *mut i32) -> u32;
    fn notify_set_state(token: i32, state: u64) -> u32;
    fn notify_get_state(token: i32, state: *mut u64) -> u32;
    fn notify_cancel(token: i32) -> u32;
}

/// Holds the synthetic name alive between attempts so process exit alone cannot clear it.
struct Registration(i32);

impl Registration {
    fn new(name: &CStr) -> Result<Self, u32> {
        let mut token = 0;
        // SAFETY: The name is null-terminated and the token has writable storage.
        let status = unsafe { notify_register_check(name.as_ptr(), &mut token) };
        if status != NOTIFY_OK {
            return Err(status);
        }
        Ok(Self(token))
    }

    fn state(&self) -> TestResult<u64> {
        let mut state = 0;
        // SAFETY: This token is still registered and the state has writable storage.
        let status = unsafe { notify_get_state(self.0, &mut state) };
        if status != NOTIFY_OK {
            return Err(format!("could not read fixture state: {status}").into());
        }
        Ok(state)
    }

    fn set_state(&self, state: u64) -> TestResult {
        // SAFETY: This token is still registered and belongs to the synthetic test name.
        let status = unsafe { notify_set_state(self.0, state) };
        if status != NOTIFY_OK {
            return Err(format!("could not write fixture state: {status}").into());
        }
        Ok(())
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: Cancels the registration owned by this wrapper exactly once.
        unsafe { notify_cancel(self.0) };
    }
}

/// Reads or writes only the disposable name selected by the test supervisor.
pub(super) fn native_control() -> TestResult {
    mundam_runtime_probe::macos::restrict_process_creation()?;
    let operation = env::args()
        .nth(2)
        .ok_or("missing notification control operation")?;
    let name = env::args().nth(3).ok_or("missing notification name")?;
    if !name.starts_with(NAMESPACE) {
        return Err("expected a disposable notification name".into());
    }
    let name = CString::new(name)?;
    let registration = match Registration::new(&name) {
        Ok(registration) => registration,
        Err(NOTIFY_NOT_AUTHORIZED | NOTIFY_SERVER_NOT_FOUND) => {
            println!("denied");
            return Ok(());
        }
        Err(status) => return Err(format!("fixture registration failed: {status}").into()),
    };
    match operation.as_str() {
        "read" => println!("{}", registration.state()?),
        "write-and-wait" => {
            registration.set_state(MARKER)?;
            println!("written");
            io::stdout().flush()?;
            io::stdin().read_exact(&mut [0; 1])?;
        }
        _ => return Err("unknown notification control operation".into()),
    }
    Ok(())
}

/// Confirms App Sandbox's observed sharing and tests denial under the laboratory policy.
pub(super) async fn run() -> TestResult {
    let workspace = tempfile::tempdir()?;
    let workspace_path = workspace.path().canonicalize()?;
    let run_id = workspace_path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or("missing fixture run ID")?
        .trim_start_matches('.');
    let name = format!("{NAMESPACE}{run_id}");
    let observer = Registration::new(&CString::new(name.clone())?)
        .map_err(|status| format!("observer registration failed: {status}"))?;
    assert_eq!(observer.state()?, 0);

    let unrestricted = env::current_exe()?;
    let sandboxed =
        test_bundle(&workspace_path, &format!("notify-{run_id}"), &unrestricted).await?;
    let arguments = |operation| {
        [
            OsStr::new("--notification-control"),
            operation,
            OsStr::new(&name),
        ]
    };
    let (mut writer, stream) = direct(&sandboxed, &arguments(OsStr::new("write-and-wait")))?;
    let mut channel = BufReader::new(stream);
    let mut response = String::new();
    timeout(DEADLINE, channel.read_line(&mut response)).await??;
    assert_eq!(response, "written\n");
    let exit = writer
        .kill_and_reap()?
        .ok_or("notification fixture was not reaped")?;
    assert_eq!(exit.status.signal(), Some(libc::SIGKILL));
    assert_eq!(observer.state()?, MARKER);

    expect_output(
        direct(&sandboxed, &arguments(OsStr::new("read")))?,
        &format!("{MARKER}\n"),
        "App Sandbox control",
    )
    .await?;
    for operation in ["read", "write-and-wait"] {
        expect_output(
            stateless(&unrestricted, &arguments(OsStr::new(operation)))?,
            "denied\n",
            "custom policy",
        )
        .await?;
        #[cfg(feature = "macos-stateless-qualification")]
        expect_output(
            mundam_runtime_transport::macos::qualification::launch_stateless_verified(
                &unrestricted,
                &[
                    OsStr::new("--verified-notification-control"),
                    OsStr::new(operation),
                    OsStr::new(&name),
                ],
                &super::spawn::fixture_cdhash(&unrestricted)?,
            )?,
            "denied\n",
            "verified custom sandbox",
        )
        .await?;
    }
    assert_eq!(observer.state()?, MARKER);
    observer.set_state(0)?;
    eprintln!(
        "App Sandbox shared notification state outside the broker. The laboratory policy denied both operations."
    );
    Ok(())
}

async fn expect_output(
    (mut child, mut stream): (super::spawn::FixtureProcess, tokio::net::UnixStream),
    expected: &str,
    policy: &str,
) -> TestResult {
    let mut response = String::new();
    timeout(DEADLINE, stream.read_to_string(&mut response)).await??;
    let exit = timeout(DEADLINE, child.wait()).await??;
    assert!(
        exit.status.success(),
        "notification fixture exited with {}",
        exit.status
    );
    assert_eq!(
        response, expected,
        "unexpected result under the {policy} policy"
    );
    Ok(())
}
