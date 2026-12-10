//! Checks macOS App Sandbox and process limits with disposable native fixtures.

#[cfg(target_os = "macos")]
mod attempt_reset;
#[cfg(target_os = "macos")]
mod attempt_state;
#[cfg(target_os = "macos")]
mod notification_boundary;
#[cfg(target_os = "macos")]
mod proof;
#[cfg(target_os = "macos")]
mod spawn;

#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let argument = std::env::args_os().nth(1);
    if argument.as_deref() == Some(std::ffi::OsStr::new("--identity-control")) {
        println!("entered fixture");
        return Ok(());
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new("--control")) {
        return proof::native_control();
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new("--direct-control")) {
        mundam_runtime_probe::macos::restrict_process_creation()?;
        return proof::native_control();
    }
    #[cfg(feature = "macos-stateless-qualification")]
    if argument.as_deref() == Some(std::ffi::OsStr::new("--verified-stateless-control")) {
        mundam_runtime_probe::macos::restrict_process_creation()?;
        mundam_runtime_probe::macos::await_signature_verification()?;
        return proof::native_control();
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new("--state-control")) {
        return attempt_state::native_control();
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new("--reset-control")) {
        return attempt_reset::native_control();
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new("--notification-control")) {
        return notification_boundary::native_control();
    }
    #[cfg(feature = "macos-stateless-qualification")]
    if argument.as_deref() == Some(std::ffi::OsStr::new("--verified-notification-control")) {
        mundam_runtime_probe::macos::await_signature_verification()?;
        return notification_boundary::native_control();
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if argument.as_deref() == Some(std::ffi::OsStr::new("--attempt-containers")) {
        return runtime.block_on(attempt_state::run());
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new("--attempt-container-cleanup")) {
        return runtime.block_on(attempt_state::run_container_cleanup());
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new("--attempt-reset")) {
        return runtime.block_on(attempt_reset::run());
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new("--presigned-containers")) {
        return runtime.block_on(attempt_state::run_presigned_containers());
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new("--stateless-container")) {
        return runtime.block_on(attempt_state::run_stateless_container());
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new("--notification-boundary")) {
        return runtime.block_on(notification_boundary::run());
    }
    runtime.block_on(proof::run())
}

#[cfg(not(target_os = "macos"))]
fn main() {}
