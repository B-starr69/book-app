//! Reading assistant: chapter summaries, story recaps, character notes and Q&A.
//!
//! Generation runs on-device through llama.cpp (`local-ai` feature). Prompts and
//! storage are backend-agnostic so a cloud backend can slot in later.

pub mod cloud;
#[cfg(feature = "local-ai")]
pub mod local;
#[cfg(not(feature = "local-ai"))]
#[path = "local_stub.rs"]
pub mod local;
pub mod prompts;
pub mod template;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{bail, Result};

use crate::platform;

/// Returned when a generation or download is cancelled by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// How models mark the reasoning they write into a reply before answering, as its opening and
/// closing marks.
const REASONING_MARKS: [(&str, &str); 5] = [
    ("<think>", "</think>"),
    ("<thought>", "</thought>"),
    ("<thinking>", "</thinking>"),
    ("<reasoning>", "</reasoning>"),
    // Gemma 4.
    ("<|channel>", "<channel|>"),
];

/// `reply` without the reasoning some models write into it before answering, as
/// `<think>…</think>` or a similar tag. A reply cut off while still reasoning has no answer.
pub fn without_thinking(reply: &str) -> String {
    let mut reply = reply.trim().to_string();
    for (open, close) in REASONING_MARKS {
        loop {
            match (reply.find(open), reply.find(close)) {
                (Some(start), Some(end)) if start < end => {
                    reply = format!("{}{}", &reply[..start], &reply[end + close.len()..])
                        .trim()
                        .to_string();
                }
                // Opened and never closed: cut off while reasoning.
                (Some(start), _) => reply = reply[..start].trim().to_string(),
                // Some templates open the block in the prompt, so the reply only closes it.
                (None, Some(end)) => reply = reply[end + close.len()..].trim().to_string(),
                (None, None) => break,
            }
        }
    }
    reply
}

pub fn is_cancelled(err: &anyhow::Error) -> bool {
    err.downcast_ref::<Cancelled>().is_some()
}

/// A downloadable GGUF model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub url: &'static str,
    pub file_name: &'static str,
    pub size_bytes: u64,
}

impl std::fmt::Display for ModelInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({:.1} GB)", self.name, self.size_bytes as f64 / 1e9)
    }
}

pub const DEFAULT_MODEL_ID: &str = "gemma3-4b";

pub const MODELS: &[ModelInfo] = &[
    ModelInfo {
        id: "gemma3-4b",
        name: "Gemma 3 4B",
        description: "Best balance of quality and speed, and the best at translation.",
        url: "https://huggingface.co/unsloth/gemma-3-4b-it-GGUF/resolve/main/gemma-3-4b-it-Q4_K_M.gguf",
        file_name: "gemma-3-4b-it-Q4_K_M.gguf",
        size_bytes: 2_489_894_016,
    },
    ModelInfo {
        id: "gemma4-e2b",
        name: "Gemma 4 E2B",
        description: "Newest Gemma, small and fast; not tried here yet.",
        url: "https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF/resolve/main/gemma-4-E2B-it-Q4_K_M.gguf",
        file_name: "gemma-4-E2B-it-Q4_K_M.gguf",
        size_bytes: 3_106_738_272,
    },
    ModelInfo {
        id: "gemma4-e4b",
        name: "Gemma 4 E4B",
        description: "Newest Gemma, likely the best quality here; needs 8 GB of memory or more.",
        url: "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/main/gemma-4-E4B-it-Q4_K_M.gguf",
        file_name: "gemma-4-E4B-it-Q4_K_M.gguf",
        size_bytes: 4_977_171_584,
    },
    ModelInfo {
        id: "qwen3-4b-2507",
        name: "Qwen3 4B",
        description: "Newer and stronger, in other languages too; a little slower.",
        url: "https://huggingface.co/unsloth/Qwen3-4B-Instruct-2507-GGUF/resolve/main/Qwen3-4B-Instruct-2507-Q4_K_M.gguf",
        file_name: "Qwen3-4B-Instruct-2507-Q4_K_M.gguf",
        size_bytes: 2_497_281_120,
    },
    ModelInfo {
        id: "qwen2.5-3b",
        name: "Qwen2.5 3B",
        description: "Faster, weaker outside English.",
        url: "https://huggingface.co/Qwen/Qwen2.5-3B-Instruct-GGUF/resolve/main/qwen2.5-3b-instruct-q4_k_m.gguf",
        file_name: "qwen2.5-3b-instruct-q4_k_m.gguf",
        size_bytes: 2_104_932_768,
    },
    ModelInfo {
        id: "qwen2.5-1.5b",
        name: "Qwen2.5 1.5B",
        description: "About twice as fast, rougher summaries.",
        url: "https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_k_m.gguf",
        file_name: "qwen2.5-1.5b-instruct-q4_k_m.gguf",
        size_bytes: 1_117_320_736,
    },
    ModelInfo {
        id: "llama3.2-3b",
        name: "Llama 3.2 3B",
        description: "More natural prose, looser with formatting.",
        url: "https://huggingface.co/bartowski/Llama-3.2-3B-Instruct-GGUF/resolve/main/Llama-3.2-3B-Instruct-Q4_K_M.gguf",
        file_name: "Llama-3.2-3B-Instruct-Q4_K_M.gguf",
        size_bytes: 2_019_377_696,
    },
];

pub fn model_info(id: &str) -> Option<&'static ModelInfo> {
    MODELS.iter().find(|m| m.id == id)
}

pub fn models_dir() -> PathBuf {
    platform::get_app_data_dir().join("models")
}

pub fn model_path(model: &ModelInfo) -> PathBuf {
    models_dir().join(model.file_name)
}

/// A model counts as installed only once its download completed (partial files use `.part`).
pub fn is_model_downloaded(model: &ModelInfo) -> bool {
    std::fs::metadata(model_path(model)).is_ok_and(|m| m.len() == model.size_bytes)
}

/// Downloads `model`, resuming a previous partial download if there is one.
/// `on_progress(downloaded, total)` is called as bytes arrive.
pub async fn download_model(
    model: &ModelInfo,
    cancel: &AtomicBool,
    on_progress: impl FnMut(u64, u64),
) -> Result<PathBuf> {
    let final_path = model_path(model);
    if is_model_downloaded(model) {
        return Ok(final_path);
    }
    download_file(
        model.url,
        model.size_bytes,
        &final_path,
        cancel,
        on_progress,
    )
    .await
    // Callers recognise a cancel by its message, so leave it unwrapped.
    .map_err(|e| match is_cancelled(&e) {
        true => e,
        false => e.context(format!("Failed to download {}", model.name)),
    })?;
    Ok(final_path)
}

/// Removes a downloaded model, and any unfinished download of it.
pub fn delete_model(model: &ModelInfo) -> Result<()> {
    let path = model_path(model);
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    for file in [path, PathBuf::from(part)] {
        match std::fs::remove_file(&file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(anyhow::Error::new(e).context(format!("Deleting {}", model.name)));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Downloads `url` to `dest` through a `.part` file, resuming one left by an
/// earlier attempt. The file only appears at `dest` once all `size` bytes arrived.
pub async fn download_file(
    url: &str,
    size: u64,
    dest: &std::path::Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<()> {
    use tokio::io::AsyncWriteExt;

    if let Some(dir) = dest.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let mut part_name = dest.as_os_str().to_owned();
    part_name.push(".part");
    let part_path = PathBuf::from(part_name);
    let mut downloaded = tokio::fs::metadata(&part_path).await.map_or(0, |m| m.len());

    let client = reqwest::Client::new();
    let mut request = client.get(url);
    if downloaded > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={downloaded}-"));
    }
    let mut response = request.send().await?.error_for_status()?;

    let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    if !resumed {
        downloaded = 0;
    }
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(resumed)
        .truncate(!resumed)
        .open(&part_path)
        .await?;

    on_progress(downloaded, size);
    while let Some(chunk) = response.chunk().await? {
        if cancel.load(Ordering::Relaxed) {
            file.flush().await?;
            bail!(Cancelled);
        }
        file.write_all(&chunk).await?;
        downloaded += chunk.len() as u64;
        on_progress(downloaded, size);
    }
    file.flush().await?;
    drop(file);

    if downloaded != size {
        bail!("Download incomplete: got {downloaded} of {size} bytes");
    }
    tokio::fs::rename(&part_path, dest).await?;
    Ok(())
}

#[cfg(test)]
mod thinking_tests {
    use super::without_thinking;

    #[test]
    fn reasoning_written_into_the_reply_is_dropped() {
        assert_eq!(without_thinking("[1] Bonjour."), "[1] Bonjour.");
        assert_eq!(
            without_thinking("<think>\n[1] draft?\n</think>\n\n[1] Bonjour."),
            "[1] Bonjour."
        );
        assert_eq!(
            without_thinking("Let me see.\n</think>\n[1] Bonjour."),
            "[1] Bonjour."
        );
        assert_eq!(without_thinking("<think>still going and cut off"), "");
        assert_eq!(
            without_thinking("<thought>*   Source: \"[1] Hello\"</thought>[1] Bonjour."),
            "[1] Bonjour."
        );
        assert_eq!(without_thinking("<thought>*   Input: A single"), "");
        assert_eq!(
            without_thinking("<|channel>thought\n<channel|>[1] Bonjour."),
            "[1] Bonjour."
        );
    }
}
