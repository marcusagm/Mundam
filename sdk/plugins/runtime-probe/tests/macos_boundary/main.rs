//! Checks macOS App Sandbox and process limits with disposable native fixtures.

#[cfg(target_os = "macos")]
mod proof;
#[cfg(target_os = "macos")]
mod spawn;

#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--control")) {
        return proof::native_control();
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(proof::run())
}

#[cfg(not(target_os = "macos"))]
fn main() {}
