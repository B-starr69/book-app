//! On-device text generation with llama.cpp.

use std::num::NonZeroU32;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use anyhow::{anyhow, bail, Result};
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::{LlamaChatMessage, LlamaModel};
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::{list_llama_ggml_backend_devices, LlamaBackendDeviceType};

use super::Cancelled;

/// Context window for every request: prompt plus generated tokens.
const CONTEXT_TOKENS: u32 = 8192;
/// Prompt tokens evaluated per decode call.
const BATCH_TOKENS: usize = 512;

/// llama.cpp may only be initialised once per process.
fn backend() -> Result<&'static LlamaBackend> {
    static BACKEND: OnceLock<Result<LlamaBackend, String>> = OnceLock::new();
    BACKEND
        .get_or_init(|| {
            LlamaBackend::init()
                .map(|mut backend| {
                    backend.void_logs();
                    backend
                })
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(|e| anyhow!("Failed to initialise llama.cpp: {e}"))
}

/// Whether this build can run a model on this computer.
pub const AVAILABLE: bool = true;

/// True when this build can offload layers to a GPU (the `vulkan` feature).
pub fn gpu_supported() -> bool {
    backend().is_ok_and(|b| b.supports_gpu_offload())
}

/// Where the model's work runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Acceleration {
    Cpu,
    /// Layers stay in RAM on the CPU, but reading the prompt is offloaded to the GPU.
    /// Fastest on integrated GPUs, which generate text slower than the CPU.
    Hybrid,
    /// Every layer runs on the GPU. Fastest on discrete GPUs.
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

/// Picks the fastest mode for the GPUs llama.cpp can see.
fn best_acceleration(backend: &LlamaBackend) -> Acceleration {
    if !backend.supports_gpu_offload() {
        return Acceleration::Cpu;
    }
    let devices = list_llama_ggml_backend_devices();
    let has = |kind: LlamaBackendDeviceType| devices.iter().any(|d| d.device_type == kind);
    if has(LlamaBackendDeviceType::Gpu) {
        Acceleration::Full
    } else if has(LlamaBackendDeviceType::IntegratedGpu) {
        Acceleration::Hybrid
    } else {
        Acceleration::Cpu
    }
}

/// A loaded GGUF model. Safe to share between threads; each request gets its own context.
pub struct LocalLlm {
    model: LlamaModel,
    acceleration: Acceleration,
}

impl LocalLlm {
    /// Loads the model. With `use_gpu`, picks the fastest GPU mode for this machine and
    /// falls back to the CPU if the GPU can't take the model. Blocking: call from a blocking thread.
    pub fn load(path: &Path, use_gpu: bool) -> Result<Self> {
        let backend = backend()?;
        let wanted = if use_gpu {
            best_acceleration(backend)
        } else {
            Acceleration::Cpu
        };
        if wanted == Acceleration::Full {
            let params = LlamaModelParams::default().with_n_gpu_layers(999);
            match LlamaModel::load_from_file(backend, path, &params) {
                Ok(model) => {
                    return Ok(Self {
                        model,
                        acceleration: Acceleration::Full,
                    })
                }
                Err(e) => log::warn!("GPU model load failed, falling back to CPU: {e}"),
            }
        }
        let params = LlamaModelParams::default().with_n_gpu_layers(0);
        let model = LlamaModel::load_from_file(backend, path, &params)
            .map_err(|e| anyhow!("Failed to load model {}: {e}", path.display()))?;
        Ok(Self {
            model,
            acceleration: match wanted {
                Acceleration::Cpu => Acceleration::Cpu,
                // A discrete GPU that couldn't hold the model can still speed up reading.
                Acceleration::Hybrid | Acceleration::Full => Acceleration::Hybrid,
            },
        })
    }

    pub fn acceleration(&self) -> Acceleration {
        self.acceleration
    }

    /// Runs one chat turn and returns the reply, calling `on_text` as pieces arrive.
    /// Overlong input is trimmed from the end of `user` to fit the context window.
    /// Blocking: call from a blocking thread.
    pub fn generate(
        &self,
        system: &str,
        user: &str,
        max_new_tokens: usize,
        cancel: &AtomicBool,
        mut on_text: impl FnMut(&str),
    ) -> Result<String> {
        let backend = backend()?;
        let vocab = self.model.vocab();
        let template = self
            .model
            .chat_template(None)
            .map_err(|e| anyhow!("Model has no chat template: {e}"))?;

        let budget = CONTEXT_TOKENS as usize - max_new_tokens;
        let mut user = user.to_string();
        let tokens = loop {
            let messages = [
                LlamaChatMessage::new("system".into(), system.into())?,
                LlamaChatMessage::new("user".into(), user.clone())?,
            ];
            // llama.cpp's built-in formats first; a model it doesn't know (Gemma 4) gets its
            // own template, rendered here.
            let prompt = match self.model.apply_chat_template(&template, &messages, true) {
                Ok(prompt) => prompt,
                Err(builtin) => {
                    let piece = |token| {
                        String::from_utf8_lossy(&vocab.token_to_piece(token, true, None))
                            .into_owned()
                    };
                    let own = template
                        .to_string()
                        .map_err(|e| anyhow!("Unreadable chat template: {e}"))?;
                    super::template::render(
                        &own,
                        system,
                        &user,
                        &piece(vocab.bos()),
                        &piece(vocab.eos()),
                    )
                    .map_err(|e| anyhow!("{builtin}; {e:#}"))?
                }
            };
            // The template already includes any BOS token the model needs.
            let tokens = vocab.tokenize(prompt.as_bytes(), false, true);
            if tokens.len() <= budget {
                break tokens;
            }
            if user.is_empty() {
                bail!("Prompt is too long for the model's context window");
            }
            let keep = user.len() * budget / tokens.len() * 95 / 100;
            user.truncate(user.floor_char_boundary(keep));
        };

        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()) as i32;
        let ctx_params = |op_offload: bool| {
            LlamaContextParams::default()
                .with_n_ctx(NonZeroU32::new(CONTEXT_TOKENS))
                .with_n_batch(BATCH_TOKENS as u32)
                // Generation is memory-bound and runs best on physical cores; prompt
                // evaluation is compute-bound and can use every thread.
                .with_n_threads((threads / 2).max(1))
                .with_n_threads_batch(threads)
                // Lets llama.cpp send large prompt batches to the GPU even for CPU-resident layers.
                .with_op_offload(op_offload)
        };
        let offload = self.acceleration != Acceleration::Cpu;
        let mut ctx = match self.model.new_context(backend, ctx_params(offload)) {
            Ok(ctx) => ctx,
            Err(e) if offload => {
                log::warn!("GPU context failed, falling back to CPU: {e}");
                self.model
                    .new_context(backend, ctx_params(false))
                    .map_err(|e| anyhow!("Failed to create context: {e}"))?
            }
            Err(e) => bail!("Failed to create context: {e}"),
        };

        let mut batch = LlamaBatch::new(BATCH_TOKENS, 1);
        let last = tokens.len() - 1;
        for (chunk_index, chunk) in tokens.chunks(BATCH_TOKENS).enumerate() {
            if cancel.load(Ordering::Relaxed) {
                bail!(Cancelled);
            }
            batch.clear();
            for (i, token) in chunk.iter().enumerate() {
                let pos = chunk_index * BATCH_TOKENS + i;
                batch.add(*token, pos as i32, &[0], pos == last)?;
            }
            ctx.decode(&mut batch)?;
        }

        let mut sampler = LlamaSampler::chain_simple([
            LlamaSampler::penalties(vocab.n_tokens(), 64, 1.1, 0.0, 0.0),
            LlamaSampler::top_k(40),
            LlamaSampler::top_p(0.9, 1),
            LlamaSampler::temp(0.3),
            LlamaSampler::dist(rand_seed()),
        ]);

        let mut reply = String::new();
        // Token pieces can split a UTF-8 character; hold bytes until they form whole characters.
        let mut pending = Vec::new();
        for pos in (tokens.len() as i32..).take(max_new_tokens) {
            if cancel.load(Ordering::Relaxed) {
                bail!(Cancelled);
            }
            let token = sampler.sample(&ctx, batch.n_tokens() - 1);
            if vocab.is_eog(token) {
                break;
            }
            pending.extend(vocab.token_to_piece(token, false, None));
            let valid = match std::str::from_utf8(&pending) {
                Ok(s) => s.len(),
                Err(e) => e.valid_up_to(),
            };
            if valid > 0 {
                let piece = String::from_utf8_lossy(&pending[..valid]).into_owned();
                pending.drain(..valid);
                on_text(&piece);
                reply.push_str(&piece);
            }

            batch.clear();
            batch.add(token, pos, &[0], true)?;
            ctx.decode(&mut batch)?;
        }
        Ok(super::without_thinking(&reply))
    }
}

fn rand_seed() -> u32 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos())
}
