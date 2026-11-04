//! EPUB listing and chapter extraction for local novels.

use crate::models::Chapter;
use anyhow::{anyhow, Context, Result};
use epub::doc::{EpubDoc, NavPoint};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Flatten the TOC into (spine_index, title) pairs in reading order.
fn collect_toc_entries(
    navs: &[NavPoint],
    doc: &EpubDoc<std::io::BufReader<std::fs::File>>,
    out: &mut Vec<(usize, String)>,
) {
    for nav in navs {
        if let Some(idx) = doc.resource_uri_to_chapter(&nav.content) {
            let title = nav.label.trim();
            if !title.is_empty() {
                out.push((idx, title.to_string()));
            }
        }
        collect_toc_entries(&nav.children, doc, out);
    }
}

/// List readable chapters from an EPUB (TOC when available, otherwise spine).
pub fn list_chapters(path: &Path) -> Result<Vec<Chapter>> {
    let doc = EpubDoc::new(path).map_err(|e| anyhow!("Failed to open EPUB: {e}"))?;

    let mut toc_entries = Vec::new();
    collect_toc_entries(&doc.toc, &doc, &mut toc_entries);

    // Prefer first title per spine index, keep TOC order.
    let mut seen = HashSet::new();
    let mut chapters = Vec::new();
    for (idx, title) in toc_entries {
        if !seen.insert(idx) {
            continue;
        }
        let Some(spine) = doc.spine.get(idx) else {
            continue;
        };
        chapters.push(Chapter {
            id: spine.idref.clone(),
            volume_id: String::new(),
            title,
            file_path: None,
            date: None,
            order: chapters.len() as i32,
            progress: 0.0,
            last_read: 0,
        });
    }

    if !chapters.is_empty() {
        return Ok(chapters);
    }

    // Fallback: every linear spine item.
    for (idx, spine) in doc.spine.iter().enumerate() {
        if !spine.linear {
            continue;
        }
        chapters.push(Chapter {
            id: spine.idref.clone(),
            volume_id: String::new(),
            title: format!("Chapter {}", idx + 1),
            file_path: None,
            date: None,
            order: chapters.len() as i32,
            progress: 0.0,
            last_read: 0,
        });
    }

    if chapters.is_empty() {
        return Err(anyhow!("EPUB has no readable chapters"));
    }

    Ok(chapters)
}

/// Load XHTML/HTML content for a spine item id (`Chapter.id`).
pub fn get_chapter_html(path: &Path, chapter_id: &str) -> Result<String> {
    let mut doc = EpubDoc::new(path).map_err(|e| anyhow!("Failed to open EPUB: {e}"))?;

    let (html, _mime) = doc
        .get_resource_str(chapter_id)
        .ok_or_else(|| anyhow!("Chapter '{chapter_id}' not found in EPUB"))?;

    Ok(extract_readable_html(&html))
}

/// Pull cover image bytes and a file extension hint (`jpg` / `png` / `webp` / `gif`).
pub fn extract_cover(path: &Path) -> Option<(Vec<u8>, String)> {
    let mut doc = EpubDoc::new(path).ok()?;
    let (bytes, mime) = doc.get_cover()?;
    let ext = if mime.contains("png") {
        "png"
    } else if mime.contains("webp") {
        "webp"
    } else if mime.contains("gif") {
        "gif"
    } else {
        "jpg"
    };
    Some((bytes, ext.to_string()))
}

fn extract_readable_html(html: &str) -> String {
    // Prefer <body> contents when present so head/scripts don't clutter the reader.
    let lower = html.to_ascii_lowercase();
    if let Some(start) = lower.find("<body") {
        let after = &html[start..];
        if let Some(gt) = after.find('>') {
            let body_inner = &after[gt + 1..];
            let body_lower = body_inner.to_ascii_lowercase();
            if let Some(end) = body_lower.find("</body>") {
                return body_inner[..end].trim().to_string();
            }
            return body_inner.trim().to_string();
        }
    }
    html.to_string()
}

/// Resolve an EPUB file path string into a PathBuf, ensuring it exists.
pub fn resolve_epub_path(file_path: &str) -> Result<PathBuf> {
    let path = PathBuf::from(file_path);
    if !path.is_file() {
        return Err(anyhow!("EPUB file missing: {}", path.display()));
    }
    Ok(path)
}

/// Convenience: list chapters from a stored novel file_path string.
pub fn list_chapters_from_path(file_path: &str) -> Result<Vec<Chapter>> {
    let path = resolve_epub_path(file_path)?;
    list_chapters(&path).with_context(|| format!("Listing chapters in {}", path.display()))
}

/// Convenience: chapter HTML from a stored novel file_path string.
pub fn get_chapter_html_from_path(file_path: &str, chapter_id: &str) -> Result<String> {
    let path = resolve_epub_path(file_path)?;
    get_chapter_html(&path, chapter_id)
        .with_context(|| format!("Reading chapter '{chapter_id}' from {}", path.display()))
}
