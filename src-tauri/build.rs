fn main() {
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed=plugin-migrations");
    println!("cargo:rustc-check-cfg=cfg(macos_worker_pilot)");
    if std::env::var_os("CARGO_FEATURE_MACOS_WORKER_PILOT").is_some()
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos")
        && std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64")
        && std::env::var("PROFILE").as_deref() == Ok("debug")
    {
        println!("cargo:rustc-cfg=macos_worker_pilot");
    }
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
    const RECEIPT: &str = "MUNDAM_SIGNED_WORKER_RECEIPT";
    println!("cargo:rerun-if-env-changed={RECEIPT}");
    let receipt = std::env::var_os(RECEIPT).map(std::path::PathBuf::from);
    println!("cargo:rerun-if-changed=resources/plugin-runtime/windows-x64");
    if std::env::var("TARGET").as_deref() != Ok("x86_64-pc-windows-msvc") {
        assert!(
            receipt.is_none(),
            "Signed runtime requires Windows x64/MSVC"
        );
        println!("cargo:rustc-env=MUNDAM_WORKER_SHA256=");
        return;
    }
    match std::fs::read(worker) {
        Ok(bytes) => {
            let digest = format!("{:x}", Sha256::digest(bytes));
            if let Some(path) = receipt {
                println!("cargo:rerun-if-changed={}", path.display());
                let signed_digest = std::fs::read_to_string(path)
                    .expect("Signed plugin worker receipt must exist before Cargo builds Mundam");
                assert_eq!(
                    digest,
                    signed_digest.trim(),
                    "Plugin worker changed after signing"
                );
            }
            println!("cargo:rustc-env=MUNDAM_WORKER_SHA256={digest}");
        }
        Err(error) if error.kind() == ErrorKind::NotFound && receipt.is_none() => {
            println!("cargo:rustc-env=MUNDAM_WORKER_SHA256=")
        }
        Err(error) => panic!("Could not bind the bundled plugin worker: {error}"),
    }
}
