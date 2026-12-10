//! Standalone feasibility probe for a supervised WebAssembly process.

pub mod child;
#[cfg(windows)]
pub use mundam_runtime_transport::windows;
#[cfg(feature = "component-proof")]
mod component;
mod interpreter;
#[cfg(all(target_os = "macos", feature = "macos-boundary"))]
pub mod macos;

pub use interpreter::evaluate;
pub use mundam_runtime_transport::{
    COMPONENT_HEADER, MAX_MODULE_BYTES, Outcome, PreviewRejection, encode, preview, supervised,
};

#[cfg(windows)]
pub use mundam_runtime_transport::job;
