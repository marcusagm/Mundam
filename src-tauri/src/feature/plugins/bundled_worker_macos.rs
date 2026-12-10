//! Resolves a signed helper for the ARM64 reference and qualification builds.

use crate::core::plugins::jobs::PluginWorkerRuntime;
use mundam_runtime_transport::macos::VerifiedHelper;
use std::{path::Path, sync::Arc};

const PILOT_IDENTIFIER: &str = "com.marcusmaia.mundam.aceite-worker-arm64";
const QUALIFICATION_IDENTIFIER: &str = "com.marcusmaia.mundam.qualificacao-worker-arm64";
const HELPER: &str = "Helpers/Mundam Worker.app/Contents/MacOS/mundam-worker";

/// Runtime resources supplied by the debug bundle's signing step.
#[derive(Clone)]
pub struct BundledPluginWorker {
    pub(crate) helper: Arc<VerifiedHelper>,
    pub(crate) runtime: PluginWorkerRuntime,
}

impl BundledPluginWorker {
    /// Binds the bundle's fixed helper path to the capability selected at signing.
    pub(crate) fn new(resources: &Path, identifier: &str) -> Option<Self> {
        if resources.file_name()?.to_str()? != "Resources" {
            return None;
        }
        let (cdhash, runtime) = match identifier {
            PILOT_IDENTIFIER => (
                option_env!("MUNDAM_MACOS_WORKER_PILOT_CDHASH")?,
                PluginWorkerRuntime::ReferencePackage(package_digest(option_env!(
                    "MUNDAM_MACOS_WORKER_PILOT_PACKAGE_SHA256"
                )?)?),
            ),
            QUALIFICATION_IDENTIFIER => (
                option_env!("MUNDAM_MACOS_WORKER_QUALIFICATION_CDHASH")?,
                PluginWorkerRuntime::Available,
            ),
            _ => return None,
        };
        let path = resources.parent()?.join(HELPER);
        if !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let helper = if identifier == QUALIFICATION_IDENTIFIER {
            VerifiedHelper::stateless_qualification(path, cdhash.into())
        } else {
            VerifiedHelper::new(path, cdhash.into())
        }
        .ok()?;
        Some(Self {
            helper: Arc::new(helper),
            runtime,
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
