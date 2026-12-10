//! Resolves the signed helper and one exact reference package for the ARM64 debug pilot.

use crate::core::plugins::jobs::PluginWorkerRuntime;
use mundam_runtime_transport::macos::VerifiedHelper;
use std::{path::Path, sync::Arc};

const PILOT_IDENTIFIER: &str = "com.marcusmaia.mundam.aceite-worker-arm64";
const HELPER: &str = "Helpers/Mundam Worker.app/Contents/MacOS/mundam-worker";

/// Runtime resources supplied by the debug bundle's signing step.
#[derive(Clone)]
pub struct BundledPluginWorker {
    pub(crate) helper: Arc<VerifiedHelper>,
    pub(crate) runtime: PluginWorkerRuntime,
}

impl BundledPluginWorker {
    /// Resolves only the fixed helper path in the specially configured pilot bundle.
    pub(crate) fn new(resources: &Path, identifier: &str) -> Option<Self> {
        if identifier != PILOT_IDENTIFIER || resources.file_name()?.to_str()? != "Resources" {
            return None;
        }
        let path = resources.parent()?.join(HELPER);
        if !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let cdhash = option_env!("MUNDAM_MACOS_WORKER_PILOT_CDHASH")?;
        let package = package_digest(option_env!("MUNDAM_MACOS_WORKER_PILOT_PACKAGE_SHA256")?)?;
        let helper = VerifiedHelper::new(path, cdhash.into()).ok()?;
        Some(Self {
            helper: Arc::new(helper),
            runtime: PluginWorkerRuntime::ReferencePackage(package),
        })
    }
}

fn package_digest(hexadecimal: &str) -> Option<[u8; 32]> {
    let mut digest = [0; 32];
    if hexadecimal.len() != digest.len() * 2
        || !hexadecimal.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    for (position, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hexadecimal[position * 2..position * 2 + 2], 16).ok()?;
    }
    Some(digest)
}
