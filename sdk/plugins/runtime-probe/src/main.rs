//! Runs one request over the helper's inherited pipes.

use std::io;

fn main() -> io::Result<()> {
    #[cfg(all(target_os = "macos", feature = "macos-boundary"))]
    mundam_runtime_probe::macos::restrict_process_creation()?;
    #[cfg(all(target_os = "macos", feature = "macos-stateless-qualification"))]
    mundam_runtime_probe::macos::await_signature_verification()?;
    mundam_runtime_probe::child::serve(io::stdin(), io::stdout())
}
