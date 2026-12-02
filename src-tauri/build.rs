fn main() {
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed=plugin-migrations");
    #[cfg(windows)]
    bind_plugin_worker();
    tauri_build::build();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let resource_name = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => "resource.lib",
            Ok("gnu" | "gnullvm") => "libresource.a",
            _ => panic!("Unsupported Windows target environment"),
        };
        let output_directory = std::path::PathBuf::from(
            std::env::var_os("OUT_DIR").expect("OUT_DIR must be set by Cargo"),
        );
        // Tauri links this resource to app binaries, but not to test targets.
        println!(
            "cargo:rustc-link-search=native={}",
            output_directory.display()
        );
        println!(
            "cargo:rustc-link-arg-tests={}",
            output_directory.join(resource_name).display()
        );
    }
}

#[cfg(windows)]
fn bind_plugin_worker() {
    use sha2::{Digest, Sha256};
    use std::io::ErrorKind;

    let worker = "resources/plugin-runtime/windows-x64/mundam-worker.exe";
    println!("cargo:rerun-if-changed=resources/plugin-runtime/windows-x64");
    if std::env::var("TARGET").as_deref() != Ok("x86_64-pc-windows-msvc") {
        println!("cargo:rustc-env=MUNDAM_WORKER_SHA256=");
        return;
    }
    match std::fs::read(worker) {
        Ok(bytes) => println!(
            "cargo:rustc-env=MUNDAM_WORKER_SHA256={:x}",
            Sha256::digest(bytes)
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            println!("cargo:rustc-env=MUNDAM_WORKER_SHA256=")
        }
        Err(error) => panic!("Could not bind the bundled plugin worker: {error}"),
    }
}
