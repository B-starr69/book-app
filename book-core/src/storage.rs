//! Local file import for packaged books (Epub, Mobi, Pdf).
//!
//! Books are stored locally and referenced via `Book::file_path`.
//! Local imports and remote EPUB downloads use the same storage directory.

use crate::database::Database;
use crate::models::{BaseBook, Book, BookFormat, Chapter, Novel, Series, Volume};
use crate::platform;
use anyhow::{anyhow, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

const LOCAL_SOURCE_ID: &str = "local";

/// Download a remote EPUB into the normal local-book storage area.
pub async fn download_novel_epub(source_id: &str, book_id: &str, url: &str) -> Result<PathBuf> {
    // A read timeout rather than a total one: big files may take a while, but must keep moving.
    let response = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()?
        .get(url)
        .header(
            reqwest::header::ACCEPT,
            "application/epub+zip,application/octet-stream",
        )
        .send()
        .await
        .with_context(|| format!("Failed to download EPUB from {url}"))?;
    if !response.status().is_success() {
        return Err(anyhow!("EPUB download returned HTTP {}", response.status()));
    }

    let bytes = response
        .bytes()
        .await
        .context("Failed to read EPUB response")?;
    if bytes.len() < 4 || &bytes[..2] != b"PK" {
        return Err(anyhow!("Downloaded file is not a valid EPUB archive"));
    }

    let path = platform::get_books_dir().join(format!(
        "{}-{}.epub",
        safe_segment(source_id),
        safe_segment(book_id)
    ));
    fs::write(&path, bytes).context("Failed to save downloaded EPUB")?;
    Ok(path)
}

pub fn detect_format(path: &Path) -> Option<BookFormat> {
    match path.extension()?.to_str()?.to_lowercase().as_str() {
        "epub" => Some(BookFormat::Epub),
        "mobi" => Some(BookFormat::Mobi),
        "pdf" => Some(BookFormat::Pdf),
        _ => None,
    }
}

fn book_id_from_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("book")
        .to_string()
}

fn destination_path(format: &BookFormat, id: &str) -> PathBuf {
    let ext = match format {
        BookFormat::Epub => "epub",
        BookFormat::Mobi => "mobi",
        BookFormat::Pdf => "pdf",
    };
    platform::get_books_dir().join(format!("{id}.{ext}"))
}

fn safe_segment(value: &str) -> String {
    URL_SAFE_NO_PAD.encode(value.as_bytes())
}

pub fn webnovel_dir(source_id: &str, book_id: &str) -> PathBuf {
    platform::get_webnovels_dir()
        .join(safe_segment(source_id))
        .join(safe_segment(book_id))
}

pub fn webnovel_chapters_index_path(source_id: &str, book_id: &str) -> PathBuf {
    webnovel_dir(source_id, book_id).join("chapters.json")
}

pub fn webnovel_chapter_html_path(source_id: &str, book_id: &str, chapter_id: &str) -> PathBuf {
    webnovel_dir(source_id, book_id)
        .join("chapters")
        .join(format!("{}.html", safe_segment(chapter_id)))
}

pub fn save_webnovel_chapter_index(
    source_id: &str,
    book_id: &str,
    chapters: &[Chapter],
) -> Result<PathBuf> {
    let index_path = webnovel_chapters_index_path(source_id, book_id);
    if let Some(parent) = index_path.parent() {
        fs::create_dir_all(parent).context("Failed to create webnovel chapter index directory")?;
    }

    let chapters: Vec<Chapter> = chapters
        .iter()
        .cloned()
        .map(|mut chapter| {
            chapter.file_path = Some(
                webnovel_chapter_html_path(source_id, book_id, &chapter.id)
                    .to_string_lossy()
                    .into_owned(),
            );
            chapter
        })
        .collect();
    let json =
        serde_json::to_string_pretty(&chapters).context("Failed to serialize chapter index")?;
    fs::write(&index_path, json).context("Failed to write webnovel chapter index")?;
    Ok(index_path)
}

pub fn load_webnovel_chapter_index(source_id: &str, book_id: &str) -> Result<Vec<Chapter>> {
    let index_path = webnovel_chapters_index_path(source_id, book_id);
    if !index_path.exists() {
        return Ok(Vec::new());
    }

    let json = fs::read_to_string(index_path).context("Failed to read webnovel chapter index")?;
    let mut chapters: Vec<Chapter> =
        serde_json::from_str(&json).context("Failed to parse webnovel chapter index")?;
    for chapter in &mut chapters {
        if chapter.file_path.is_none() {
            chapter.file_path = Some(
                webnovel_chapter_html_path(source_id, book_id, &chapter.id)
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    Ok(chapters)
}

pub fn save_webnovel_chapter_html(
    source_id: &str,
    book_id: &str,
    chapter_id: &str,
    html: &str,
) -> Result<PathBuf> {
    let path = webnovel_chapter_html_path(source_id, book_id, chapter_id);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).context("Failed to create webnovel chapter directory")?;
    }
    fs::write(&path, html).context("Failed to write webnovel chapter HTML")?;
    Ok(path)
}

pub fn load_webnovel_chapter_html(
    source_id: &str,
    book_id: &str,
    chapter_id: &str,
) -> Result<Option<String>> {
    let path = webnovel_chapter_html_path(source_id, book_id, chapter_id);
    if !path.exists() {
        return Ok(None);
    }

    fs::read_to_string(path)
        .map(Some)
        .context("Failed to read webnovel chapter HTML")
}

fn extract_epub_metadata(path: &Path) -> Result<(String, String)> {
    let doc = epub::doc::EpubDoc::new(path).map_err(|e| anyhow!("Failed to parse epub: {e}"))?;

    let title = doc
        .mdata("title")
        .map(|item| item.value.clone())
        .unwrap_or_else(|| book_id_from_path(path));

    let author = doc
        .mdata("creator")
        .map(|item| item.value.clone())
        .unwrap_or_default();

    Ok((title, author))
}

fn extract_epub_series_metadata(path: &Path) -> (Option<String>, Option<i32>) {
    let Ok(doc) = epub::doc::EpubDoc::new(path) else {
        return (None, None);
    };
    let series = doc
        .mdata("belongs-to-collection")
        .map(|item| item.value.trim().to_string())
        .filter(|value| !value.is_empty());
    let number = doc
        .mdata("group-position")
        .and_then(|item| item.value.trim().parse::<i32>().ok())
        .filter(|value| *value >= 0);
    (series, number)
}

fn save_epub_cover(source_id: &str, book_id: &str, epub_path: &Path) -> Option<String> {
    let (bytes, ext) = crate::epub_reader::extract_cover(epub_path)?;
    // Non-empty URL-like token so get_cover_path can derive the cache filename.
    let cover_url = format!("epub-cover.{ext}");
    let cover_path = get_cover_path(source_id, book_id, &cover_url)?;
    if let Some(parent) = cover_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(&cover_path, bytes).ok()?;
    Some(cover_url)
}

/// Copy a local file into app storage and register it in the database.
pub async fn import_local_file(db: &Database, source_path: &Path) -> Result<Book> {
    if !source_path.is_file() {
        return Err(anyhow!("Path is not a file: {}", source_path.display()));
    }

    let format = detect_format(source_path)
        .ok_or_else(|| anyhow!("Unsupported file type: {}", source_path.display()))?;

    let id = Uuid::new_v4().to_string();
    let dest = destination_path(&format, &id);
    fs::copy(source_path, &dest).context("Failed to copy book into app storage")?;

    let (title, author) = match format {
        BookFormat::Epub => extract_epub_metadata(&dest)
            .unwrap_or_else(|_| (book_id_from_path(source_path), String::new())),
        _ => (book_id_from_path(source_path), String::new()),
    };

    let cover_url = match format {
        BookFormat::Epub => save_epub_cover(LOCAL_SOURCE_ID, &id, &dest).unwrap_or_default(),
        _ => String::new(),
    };

    let mut chapters = match format {
        BookFormat::Epub => crate::epub_reader::list_chapters(&dest).unwrap_or_default(),
        _ => Vec::new(),
    };

    let (series_title, volume_number) = if matches!(format, BookFormat::Epub) {
        extract_epub_series_metadata(&dest)
    } else {
        (None, None)
    };
    for chapter in &mut chapters {
        chapter.volume_id = id.clone();
    }
    let series_id = series_title
        .as_deref()
        .map(|name| format!("series-{}", safe_segment(name)));
    if let (Some(series_id), Some(series_title)) = (series_id.as_deref(), series_title.as_deref()) {
        db.save_series(&Series {
            id: series_id.to_string(),
            source_id: LOCAL_SOURCE_ID.to_string(),
            title: series_title.to_string(),
            author: author.clone(),
            description: None,
            cover_url: None,
        })
        .await?;
    }

    let base: BaseBook = BaseBook {
        id: id.clone(),
        source_id: LOCAL_SOURCE_ID.to_string(),
        title: title.clone(),
        author,
        cover_url,
        status: match format {
            BookFormat::Epub => "EPUB".to_string(),
            BookFormat::Pdf => "PDF".to_string(),
            BookFormat::Mobi => "MOBI".to_string(),
        },
        summary: String::new(),
        rating: 0.0,
        genres: Vec::new(),
        extra: Vec::new(),
        last_read_timestamp: 0,
        in_library: true,
        last_synced: None,
    };
    let book = Novel {
        base,
        format,
        file_path: Some(dest.to_string_lossy().into_owned()),
        download_url: None,
        progress: 0.0,
        volume: Volume {
            id: id.clone(),
            source_id: LOCAL_SOURCE_ID.to_string(),
            series_id,
            series_title,
            title: title.clone(),
            number: volume_number,
        },
        chapters,
    };

    db.save_book(&Book::Novel(book.clone())).await?;
    Ok(Book::Novel(book))
}

/// Resolve a script path based on several potential locations.
///
/// Canonical install location is the app data directory. Project-relative
/// paths are only used as a development fallback.
pub fn resolve_script_path(source_id: &str, script_path: &str) -> PathBuf {
    let path_buf = PathBuf::from(script_path);
    if path_buf.is_absolute() {
        return path_buf;
    }

    let app_data = platform::get_app_data_dir();

    // 1. App data: script_path is usually "sources/<id>/index.js"
    let app_data_path = app_data.join(&path_buf);
    if app_data_path.exists() {
        return app_data_path;
    }

    // 2. App data: sources/<id>/<filename>
    let file_name = path_buf
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("index.js"));
    let app_data_sources_path = platform::get_sources_dir().join(source_id).join(&file_name);
    if app_data_sources_path.exists() {
        return app_data_sources_path;
    }

    // 3. Dev fallback: CWD-relative
    if path_buf.exists() {
        return path_buf;
    }
    let sources_rel = PathBuf::from("sources").join(source_id).join(&file_name);
    if sources_rel.exists() {
        return sources_rel;
    }

    // 4. Dev fallback: walk parents for a repo checkout
    if let Ok(cwd) = std::env::current_dir() {
        let mut current = cwd.as_path();
        loop {
            let candidate_direct = current.join(&path_buf);
            if candidate_direct.exists() {
                return candidate_direct;
            }
            let candidate_sources = current.join("sources").join(source_id).join(&file_name);
            if candidate_sources.exists() {
                return candidate_sources;
            }
            match current.parent() {
                Some(parent) => current = parent,
                None => break,
            }
        }
    }

    // Fallback: canonical app-data path (even if missing yet)
    app_data_path
}

/// Load the contents of a script file after resolving its path.
pub fn load_script_content(source_id: &str, script_path: &str) -> std::io::Result<String> {
    let resolved = resolve_script_path(source_id, script_path);
    std::fs::read_to_string(resolved)
}

/// Get the local path where a book's cover image is cached.
pub fn get_cover_path(source_id: &str, book_id: &str, cover_url: &str) -> Option<PathBuf> {
    if cover_url.is_empty() {
        return None;
    }
    let ext = if cover_url.contains(".png") {
        "png"
    } else if cover_url.contains(".webp") {
        "webp"
    } else {
        "jpg"
    };
    let filename = format!(
        "{}_{}.{}",
        safe_segment(source_id),
        safe_segment(book_id),
        ext
    );
    Some(platform::get_covers_dir().join(filename))
}

/// What clearing a source's cache removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClearedCache {
    /// Saved book pages (details) the reader never used.
    pub books: u64,
    /// Bytes of chapter pages, chapter images and covers deleted from disk.
    pub bytes: u64,
}

/// Deletes what a source has cached and can download again: saved chapter pages
/// and their images, details and covers of books never used, and recently
/// fetched pages. Library books, reading progress, downloaded EPUBs,
/// translations, glossaries and assistant notes are kept (see
/// [`Database::forget_unused_books`]); kept books fetch fresh details when next
/// opened.
pub async fn clear_source_cache(db: &Database, source_id: &str) -> Result<ClearedCache> {
    // Imported files have nowhere to be downloaded from again.
    if source_id == "local" {
        return Err(anyhow!("Imported books have no cache to clear"));
    }
    let (books, kept) = db
        .forget_unused_books(source_id)
        .await
        .context("Failed to forget cached books")?;
    let mut bytes = 0;

    let chapters_dir = platform::get_webnovels_dir().join(safe_segment(source_id));
    if chapters_dir.exists() {
        bytes += crate::downloads::dir_size(&chapters_dir);
        fs::remove_dir_all(&chapters_dir).context("Failed to delete cached chapters")?;
    }

    // Covers are named "<source>_<book>.<ext>"; keep those of kept books, which
    // only download again when the book is opened.
    let prefix = format!("{}_", safe_segment(source_id));
    let kept: std::collections::HashSet<String> = kept.iter().map(|id| safe_segment(id)).collect();
    if let Ok(entries) = fs::read_dir(platform::get_covers_dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(book) = name.strip_prefix(&prefix) else {
                continue;
            };
            let book = book.split('.').next().unwrap_or(book);
            if kept.contains(book) {
                continue;
            }
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if fs::remove_file(entry.path()).is_ok() {
                bytes += size;
            }
        }
    }

    crate::page_cache::clear();
    Ok(ClearedCache { books, bytes })
}

/// Whether `bytes` start like an image the app can show (JPEG, PNG, GIF, WebP,
/// BMP or AVIF), rather than an error page a server sent instead.
fn looks_like_image(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"\x89PNG")
        || bytes.starts_with(b"GIF8")
        || bytes.starts_with(b"BM")
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
        || (bytes.len() >= 12 && &bytes[4..8] == b"ftyp" && &bytes[8..11] == b"avi")
}

/// Whether the cached file at `path` holds an image (only its first bytes are read).
fn cached_image_is_valid(path: &Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 12];
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let read = file.read(&mut head).unwrap_or(0);
    looks_like_image(&head[..read])
}

/// Download the cover image and save it to the covers cache directory if it's not already there.
/// A cached file that isn't an image (e.g. an error page saved by an older version) is
/// downloaded again, and only a successful image response is ever saved.
pub async fn download_cover_if_needed(
    source_id: &str,
    book_id: &str,
    cover_url: &str,
) -> Option<PathBuf> {
    let cover_path = get_cover_path(source_id, book_id, cover_url)?;
    if cover_path.exists() {
        if cached_image_is_valid(&cover_path) {
            return Some(cover_path);
        }
        let _ = std::fs::remove_file(&cover_path);
    }

    // Download using reqwest
    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
        .build()
        .ok()?;

    let response = client
        .get(cover_url)
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let bytes = response.bytes().await.ok()?;
    if !looks_like_image(&bytes) {
        return None;
    }

    if let Some(parent) = cover_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Written aside and renamed into place, so a screen drawn mid-download (or a
    // second download of the same cover) never sees a half-written image.
    let partial = cover_path.with_extension(format!("{}.part", Uuid::new_v4().simple()));
    std::fs::write(&partial, bytes).ok()?;
    if std::fs::rename(&partial, &cover_path).is_err() {
        let _ = std::fs::remove_file(&partial);
        return None;
    }
    Some(cover_path)
}

pub fn webnovel_image_path(source_id: &str, book_id: &str, image_url: &str) -> PathBuf {
    let ext = if image_url.contains(".png") {
        "png"
    } else if image_url.contains(".webp") {
        "webp"
    } else if image_url.contains(".gif") {
        "gif"
    } else {
        "jpg"
    };
    let hash = safe_segment(image_url);
    webnovel_dir(source_id, book_id)
        .join("images")
        .join(format!("{hash}.{ext}"))
}

pub async fn download_image_if_needed(
    source_id: &str,
    book_id: &str,
    image_url: &str,
) -> Result<PathBuf, String> {
    let local_path = webnovel_image_path(source_id, book_id, image_url);
    if local_path.exists() {
        return Ok(local_path);
    }

    let client = reqwest::Client::builder()
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
        .build()
        .map_err(|e| e.to_string())?;

    let response = client
        .get(image_url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let bytes = response.bytes().await.map_err(|e| e.to_string())?;

    if let Some(parent) = local_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&local_path, bytes).map_err(|e| e.to_string())?;
    Ok(local_path)
}
