//! Stand-in for the on-device model in builds without the `local-ai` feature
//! (no llama.cpp, e.g. where its C++ toolchain isn't available). It has the
//! same API as `local.rs`, but no model can be loaded, so only cloud
//! assistants work.

use anyhow::{anyhow, Result};
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// Whether this build can run a model on this computer.
pub const AVAILABLE: bool = false;

/// Always false: there is no on-device model to offload.
pub fn gpu_supported() -> bool {
    false
}

/// Where the model's work runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Acceleration {
    Cpu,
    Hybrid,
    Full,
}

impl std::fmt::Display for Acceleration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Acceleration::Cpu => "CPU",
            Acceleration::Hybrid => "CPU + GPU for reading",
            Acceleration::Full => "GPU",
        })
    }
}

/// A model that can never exist in this build.
pub struct LocalLlm {
    never: std::convert::Infallible,
}

impl LocalLlm {
    pub fn load(_path: &Path, _use_gpu: bool) -> Result<Self> {
        Err(anyhow!(
            "This build has no on-device assistant. Choose Cloud in Settings, \
             or build with the `local-ai` feature."
        ))
    }

    pub fn acceleration(&self) -> Acceleration {
        match self.never {}
    }

    pub fn generate(
        &self,
        _system: &str,
        _user: &str,
        _max_new_tokens: usize,
        _cancel: &AtomicBool,
        _on_text: impl FnMut(&str),
    ) -> Result<String> {
        match self.never {}
    }
}
