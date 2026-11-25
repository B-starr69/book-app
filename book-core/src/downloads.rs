//! Disk usage of downloaded models (reading assistant, translation, voices)
//! and cleanup of downloads that never finished.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Total size of the files under `path` (0 if it doesn't exist).
pub fn dir_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|entries| entries.flatten().map(|e| dir_size(&e.path())).sum())
        .unwrap_or(0)
}

/// Unfinished downloads and unpack folders left by interrupted installs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leftovers {
    pub paths: Vec<PathBuf>,
    pub bytes: u64,
}

/// Every place models are downloaded to.
fn roots() -> [PathBuf; 3] {
    [
        crate::ai::models_dir(),
        crate::nllb::models_dir(),
        crate::tts::voices_dir(),
    ]
}

pub fn find_leftovers() -> Leftovers {
    let mut leftovers = Leftovers::default();
    for root in roots() {
        collect_leftovers(&root, 0, &mut leftovers);
    }
    leftovers
}

fn is_leftover(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    name.ends_with(".part") || name.starts_with(".unpack-")
}

fn collect_leftovers(dir: &Path, depth: usize, out: &mut Leftovers) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if is_leftover(&path) {
            out.bytes += dir_size(&path);
            out.paths.push(path);
        } else if depth < 1 && path.is_dir() {
            // Translation models keep their files one folder down.
            collect_leftovers(&path, depth + 1, out);
        }
    }
}

/// Deletes leftovers. Only call it while no download is running, since a
/// running download writes to its `.part` file.
pub fn remove_leftovers(leftovers: &Leftovers) -> Result<()> {
    for path in &leftovers.paths {
        if !is_leftover(path) {
            continue;
        }
        let result = if path.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
        match result {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(e).with_context(|| format!("Deleting {}", path.display()));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_removes_only_unfinished_files() {
        let root = std::env::temp_dir().join(format!("book-downloads-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("nllb-600m")).unwrap();
        std::fs::create_dir_all(root.join(".unpack-voice")).unwrap();
        std::fs::write(root.join("model.gguf"), b"keep").unwrap();
        std::fs::write(root.join("model.gguf.part"), b"12345").unwrap();
        std::fs::write(root.join("nllb-600m/model.bin.part"), b"123").unwrap();
        std::fs::write(root.join(".unpack-voice/a.onnx"), b"12").unwrap();

        let mut found = Leftovers::default();
        collect_leftovers(&root, 0, &mut found);
        assert_eq!(found.paths.len(), 3);
        assert_eq!(found.bytes, 10);
        assert_eq!(dir_size(&root), 14);

        remove_leftovers(&found).unwrap();
        assert_eq!(dir_size(&root), 4);
        assert!(root.join("model.gguf").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
