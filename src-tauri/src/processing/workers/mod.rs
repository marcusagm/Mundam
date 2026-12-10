//! Continuous executors grouped by responsibility; features retain application algorithms.

pub mod colors;
pub mod duplicates;
#[cfg(any(
    all(windows, target_arch = "x86_64"),
    macos_worker_pilot,
    all(test, target_os = "macos", target_arch = "aarch64")
))]
pub mod plugins;
pub mod thumbnails;
pub mod tools;
pub mod trash;

pub use colors::ColorWorker;
pub use duplicates::DuplicateWorker;
pub use thumbnails::ThumbnailWorker;
pub use trash::AutoEmptyTrashWorker;

#[cfg(test)]
pub(crate) mod test_support;
