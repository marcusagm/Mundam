//! Delivery layer for the application.

pub mod admission;
pub mod commands;
pub(crate) mod plugin_admin;
/// Global activity snapshots and cooperative admission controls.
pub mod processing;
pub mod shutdown;
pub mod startup;
pub mod thumbnails;

/// Origin Tauri classifies as local when exercising desktop capabilities in IPC tests.
#[cfg(test)]
pub(crate) const TEST_LOCAL_APP_URL: &str = if cfg!(windows) {
    "http://tauri.localhost"
} else {
    "tauri://localhost"
};
