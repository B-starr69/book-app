use crate::database::Database;
use crate::fetcher::Fetcher;
use crate::models::*;

/// Get a book with all details and chapter metadata.
/// Checks the DB cache first; if not found, fetches from web, caches, and returns.
pub async fn get_book(
    db: &Database,
    source: &SourceWithConfig,
    book_id: &str,
    fetch_chapters: bool,
    force_refresh: bool,
) -> Result<Book, String> {
    let mut cached_book = None;
    if let Ok(Some(cached)) = db.get_book(book_id, &source.source.id).await {
        let now = chrono::Utc::now().timestamp();
        // Check if the cached book is stale (older than 4 days = 345,600 seconds)
        let is_stale = match cached.base().last_synced {
            Some(last_synced) => (now - last_synced) > 4 * 24 * 60 * 60,
            None => true,
        };

        // If we requested chapters, but the cache has 0 chapters, it's incomplete
        let is_incomplete = is_cached_book_incomplete(&cached, fetch_chapters);

        if !force_refresh && !is_stale && !is_incomplete {
            let cover_url = cached.base().cover_url.clone();
            let source_id = cached.source_id().to_string();
            let book_id = cached.id().to_string();
            tokio::spawn(async move {
                let _ = crate::storage::download_cover_if_needed(&source_id, &book_id, &cover_url)
                    .await;
            });
            return Ok(cached);
        }
        cached_book = Some(cached);
    }

    // Fetch from web
    let fetcher = Fetcher::new();
    let details_res = fetcher.get_book_details(source, book_id.to_string()).await;

    let mut details = match details_res {
        Ok(d) => d,
        Err(e) => {
            if let Some(cached) = cached_book {
                eprintln!(
                    "Warning: Failed to fetch book details: {e}. Falling back to cached version."
                );
                return Ok(cached);
            }
            return Err(format!("Failed to fetch book details: {e}"));
        }
    };

    let volumes = std::mem::take(&mut details.volumes);
    let is_series = !volumes.is_empty();
    let chapters = if is_series {
        volumes
            .into_iter()
            .enumerate()
            .map(|(i, v)| Chapter {
                order: i as i32,
                ..v.into_chapter()
            })
            .collect()
    } else if fetch_chapters {
        let parsed_chapters_res = fetcher.get_chapter_list(source, book_id, 1).await;

        let parsed_chapters = match parsed_chapters_res {
            Ok(c) => c,
            Err(e) => {
                if let Some(cached) = cached_book {
                    eprintln!("Warning: Failed to fetch chapter list: {e}. Falling back to cached version.");
                    return Ok(cached);
                }
                return Err(format!("Failed to fetch chapter list: {e}"));
            }
        };

        parsed_chapters
            .into_iter()
            .map(|p| p.into_chapter())
            .collect()
    } else {
        if let Some(Book::WebNovel(ref cached_webnovel)) = cached_book {
            cached_webnovel.chapters.clone()
        } else {
            Vec::new()
        }
    };

    let mut book = build_book(
        book_id,
        source.source.id.clone(),
        details,
        chapters,
        source.config.default_format,
        is_series,
    );

    // Only download the EPUB when the book is opened, not for Discover cards.
    if let (true, Book::Novel(novel)) = (fetch_chapters, &mut book) {
        let already_downloaded = matches!(
            &cached_book,
            Some(Book::Novel(cached)) if cached
                .file_path
                .as_deref()
                .is_some_and(|path| std::path::Path::new(path).exists())
        );
        if novel.file_path.is_none() && !already_downloaded {
            if let Some(url) = novel.download_url.clone() {
                let path = crate::storage::download_novel_epub(
                    &novel.base.source_id,
                    &novel.base.id,
                    &url,
                )
                .await
                .map_err(|e| format!("Failed to download EPUB: {e}"))?;
                novel.file_path = Some(path.to_string_lossy().into_owned());
                novel.chapters = crate::epub_reader::list_chapters(&path)
                    .map_err(|e| format!("Failed to read downloaded EPUB: {e}"))?;
                for chapter in &mut novel.chapters {
                    chapter.volume_id = novel.volume.id.clone();
                }
            }
        }
    }

    if let Some(ref cached) = cached_book {
        preserve_user_state(&mut book, cached);
    }

    let cover_url = book.base().cover_url.clone();
    let source_id = book.source_id().to_string();
    let book_id = book.id().to_string();
    let series_to_save = match &book {
        Book::Novel(novel) => novel
            .volume
            .series_id
            .as_ref()
            .zip(novel.volume.series_title.as_ref())
            .map(|(id, title)| Series {
                id: id.clone(),
                source_id: novel.base.source_id.clone(),
                title: title.clone(),
                author: novel.base.author.clone(),
                description: None,
                cover_url: None,
            }),
        Book::WebNovel(webnovel) => webnovel
            .volume
            .series_id
            .as_ref()
            .zip(webnovel.volume.series_title.as_ref())
            .map(|(id, title)| Series {
                id: id.clone(),
                source_id: webnovel.base.source_id.clone(),
                title: title.clone(),
                author: webnovel.base.author.clone(),
                description: None,
                cover_url: None,
            }),
    };
    if let Some(series) = series_to_save {
        if let Err(e) = db.save_series(&series).await {
            eprintln!("Warning: Failed to save series metadata: {e}");
        }
    }
    tokio::spawn(async move {
        let _ = crate::storage::download_cover_if_needed(&source_id, &book_id, &cover_url).await;
    });

    if let Err(e) = db.save_book(&book).await {
        eprintln!("Warning: Failed to save book to cache: {e}");
    }
    Ok(book)
}

/// Get chapter content.
/// Checks the disk HTML cache first; if not found, fetches from web, caches, and returns.
pub async fn get_chapter_content(
    _db: &Database,
    source: &SourceWithConfig,
    book_id: &str,
    chapter_id: &str,
    force_refresh: bool,
) -> Result<String, String> {
    // Check cache first
    if !force_refresh {
        if let Ok(Some(content)) =
            crate::storage::load_webnovel_chapter_html(&source.source.id, book_id, chapter_id)
        {
            if !content.trim().is_empty() {
                return Ok(content);
            }
        }
    }

    // Fetch from web
    let fetcher = Fetcher::new();
    let parsed = fetcher
        .get_chapter(source, book_id.to_string(), chapter_id.to_string())
        .await
        .map_err(|e| format!("Failed to fetch chapter: {e}"))?;

    if parsed.content.trim().is_empty() {
        return Err("Fetched chapter content is empty".to_string());
    }

    if let Err(e) = crate::storage::save_webnovel_chapter_html(
        &source.source.id,
        book_id,
        chapter_id,
        &parsed.content,
    ) {
        eprintln!("Warning: Failed to save chapter html: {e}");
    }

    Ok(parsed.content)
}

/// Read a chapter from a local EPUB (or other packaged novel) file.
pub fn get_local_novel_chapter(file_path: &str, chapter_id: &str) -> Result<String, String> {
    crate::epub_reader::get_chapter_html_from_path(file_path, chapter_id).map_err(|e| e.to_string())
}

/// Rebuild the chapter list for a local EPUB if the DB copy is empty/stale.
pub fn refresh_local_novel_chapters(file_path: &str) -> Result<Vec<Chapter>, String> {
    crate::epub_reader::list_chapters_from_path(file_path).map_err(|e| e.to_string())
}

/// Read a local packaged novel chapter, regardless of the caller's UI context.
pub fn get_local_novel_chapter_for_book(book: &Book, chapter_id: &str) -> Result<String, String> {
    let novel = match book {
        Book::Novel(novel) => novel,
        Book::WebNovel(_) => return Err("Book is not a local packaged novel".to_string()),
    };
    let file_path = novel
        .file_path
        .as_deref()
        .ok_or_else(|| "Local book has no file path".to_string())?;
    get_local_novel_chapter(file_path, chapter_id)
}

/// Check the database for cached books by ID, returning only those that exist and are NOT stale.
pub async fn get_fresh_cached_books(
    db: &Database,
    source_id: &str,
    ids: Vec<String>,
) -> Result<Vec<Book>, String> {
    let mut fresh_books = Vec::new();
    let now = chrono::Utc::now().timestamp();

    for id in ids {
        if let Ok(Some(cached)) = db.get_book(&id, source_id).await {
            let is_stale = match cached.base().last_synced {
                Some(last_synced) => (now - last_synced) > 4 * 24 * 60 * 60,
                None => true,
            };
            if !is_stale && !is_cached_book_incomplete(&cached, false) {
                fresh_books.push(cached);
            }
        }
    }

    Ok(fresh_books)
}

/// Carries what the reader did, and what only we know, from the cached copy to a fresh fetch.
fn preserve_user_state(book: &mut Book, cached: &Book) {
    let base_mut = book.base_mut();
    base_mut.in_library = cached.base().in_library;
    base_mut.last_read_timestamp = cached.base().last_read_timestamp;

    match (book, cached) {
        (Book::Novel(novel), Book::Novel(cached_novel)) => {
            novel.progress = cached_novel.progress;
            if novel.file_path.is_none() {
                novel.file_path = cached_novel.file_path.clone();
            }
            if novel.download_url.is_none() {
                novel.download_url = cached_novel.download_url.clone();
            }
            novel.volume = cached_novel.volume.clone();
            // The fetch only lists chapters when it had to download the file again.
            if novel.chapters.is_empty() {
                novel.chapters = cached_novel.chapters.clone();
            } else {
                for chapter in &mut novel.chapters {
                    if let Some(cached_chap) =
                        cached_novel.chapters.iter().find(|c| c.id == chapter.id)
                    {
                        chapter.progress = cached_chap.progress;
                        chapter.last_read = cached_chap.last_read;
                    }
                }
            }
        }
        (Book::WebNovel(webnovel), Book::WebNovel(cached_webnovel)) => {
            webnovel.chapters_path = cached_webnovel.chapters_path.clone();
            webnovel.volume = cached_webnovel.volume.clone();
            for chapter in &mut webnovel.chapters {
                if let Some(cached_chap) =
                    cached_webnovel.chapters.iter().find(|c| c.id == chapter.id)
                {
                    chapter.progress = cached_chap.progress;
                    chapter.last_read = cached_chap.last_read;
                    chapter.file_path = cached_chap.file_path.clone();
                }
            }

            // Add any other cached chapters that were not in the fetched page 1
            for cached_chap in &cached_webnovel.chapters {
                if !webnovel.chapters.iter().any(|c| c.id == cached_chap.id) {
                    webnovel.chapters.push(cached_chap.clone());
                }
            }
        }
        _ => {}
    }
}

fn is_cached_book_incomplete(book: &Book, fetch_chapters: bool) -> bool {
    let base = book.base();
    if base.title.trim().is_empty() || base.author.trim().is_empty() {
        return true;
    }

    match book {
        Book::Novel(novel) => {
            (fetch_chapters && novel.download_url.is_some() && novel.file_path.is_none())
                || (novel.base.cover_url.trim().is_empty() && novel.base.summary.trim().is_empty())
        }
        Book::WebNovel(webnovel) => {
            (fetch_chapters && webnovel.chapters.is_empty() && webnovel.chapters_count > 0)
                || (webnovel.base.cover_url.trim().is_empty()
                    && webnovel.base.summary.trim().is_empty())
        }
    }
}

/// Get discover/home page sections for a source.
pub async fn get_discover_page(source: &SourceWithConfig) -> Result<Vec<HomeSection>, String> {
    let fetcher = Fetcher::new();
    fetcher.get_home(source).await
}

/// Search books by keyword on a single source, optionally filtered by genre.
/// `genre` should be a `GenreInfo::value` from the source's `genres` list.
pub async fn search_books(
    source: &SourceWithConfig,
    keyword: &str,
    genre: Option<&str>,
) -> Result<Vec<SearchResult>, String> {
    let fetcher = Fetcher::new();
    let mut results = fetcher.search_books(source, keyword, genre).await?;
    for result in &mut results {
        result.source_id = source.source.id.clone();
        result.source_name = source.source.name.clone();
    }
    Ok(results)
}

/// Search all installed sources that support search, in parallel.
/// Sources without search configured, or the local library source, are skipped.
/// Partial failures are ignored as long as at least one source succeeds.
pub async fn search_all_sources(
    sources: &[SourceWithConfig],
    keyword: &str,
    genre: Option<&str>,
) -> Result<Vec<SearchResult>, String> {
    let keyword = keyword.to_string();
    let genre = genre.map(|g| g.to_string());

    let searchable: Vec<SourceWithConfig> = sources
        .iter()
        .filter(|s| s.source.id != "local" && s.config.search.is_some())
        .cloned()
        .collect();

    if searchable.is_empty() {
        return Err("No installed sources support search".to_string());
    }

    let mut handles = Vec::with_capacity(searchable.len());
    for source in searchable {
        let keyword = keyword.clone();
        let genre = genre.clone();
        handles.push(tokio::spawn(async move {
            search_books(&source, &keyword, genre.as_deref()).await
        }));
    }

    let mut combined = Vec::new();
    let mut errors = Vec::new();

    for handle in handles {
        match handle.await {
            Ok(Ok(mut results)) => combined.append(&mut results),
            Ok(Err(err)) => errors.push(err),
            Err(err) => errors.push(format!("Search task panicked: {err}")),
        }
    }

    if combined.is_empty() {
        if errors.is_empty() {
            Ok(combined)
        } else {
            Err(errors.join("; "))
        }
    } else {
        Ok(combined)
    }
}

/// Fetch a specific page of chapters from the web, save them to the DB, and return them.
pub async fn sync_chapters_page(
    db: &Database,
    source: &SourceWithConfig,
    book_id: &str,
    page: i32,
) -> Result<Vec<Chapter>, String> {
    let fetcher = Fetcher::new();
    let parsed_chapters = fetcher
        .get_chapter_list(source, book_id, page)
        .await
        .map_err(|e| format!("Failed to fetch chapter list: {e}"))?;

    let volume_id = book_id.to_string();
    let chapters: Vec<Chapter> = parsed_chapters
        .into_iter()
        .enumerate()
        .map(|(index, p)| {
            let mut chapter = p.into_chapter();
            chapter.volume_id = volume_id.clone();
            chapter.order = index as i32;
            chapter
        })
        .collect();

    db.save_chapters(book_id, &source.source.id, &chapters)
        .await
        .map_err(|e| format!("Failed to save chapters to cache: {e}"))?;

    Ok(chapters)
}

/// Get all books that are saved/added in the user's library.
pub async fn get_library_books(db: &Database) -> Result<Vec<Book>, String> {
    db.get_library_books().await.map_err(|e| e.to_string())
}

// -------------------------------------------------------------------------
// Internal helpers
// -------------------------------------------------------------------------

fn build_book(
    book_id: &str,
    source_id: String,
    details: ParsedBookDetails,
    chapters: Vec<Chapter>,
    default_format: SourceType,
    is_series: bool,
) -> Book {
    let mut chapters = chapters;
    for chapter in &mut chapters {
        chapter.volume_id = book_id.to_string();
    }
    let base = BaseBook {
        id: book_id.to_string(),
        source_id: source_id.clone(),
        title: details.title.clone(),
        author: details.author,
        cover_url: details.cover_url,
        rating: details.rating,
        status: details.status,
        genres: details.genres,
        summary: details.summary,
        in_library: false,
        last_synced: Some(chrono::Utc::now().timestamp()),
        last_read_timestamp: 0,
    };

    let download_url = details.download_url.filter(|url| !url.trim().is_empty());
    // A packaged book needs a file to read; without a download link, read the
    // chapters through the source like a web novel.
    let format = details
        .format_hint
        .or((default_format == SourceType::Novel).then_some(BookFormat::Epub))
        .filter(|_| download_url.is_some() && !is_series);
    if let Some(format) = format {
        Book::Novel(Novel {
            base,
            format,
            file_path: None,
            download_url,
            progress: 0.0,
            volume: Volume {
                id: book_id.to_string(),
                source_id: source_id.clone(),
                series_id: details.series_id.clone(),
                series_title: details.series_title.clone(),
                title: details.title.clone(),
                number: details.volume_number,
            },
            chapters: Vec::new(),
        })
    } else {
        Book::WebNovel(WebNovel {
            base,
            chapters_count: if is_series {
                chapters.len() as i32
            } else {
                details.chapters_count
            },
            chapters_path: String::new(),
            volume: Volume {
                id: book_id.to_string(),
                source_id,
                series_id: details.series_id.clone(),
                series_title: details.series_title.clone(),
                title: details.title.clone(),
                number: details.volume_number,
            },
            chapters,
            is_series,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn refresh_keeps_downloaded_novel_and_its_progress() {
        let read_chapter = Chapter {
            id: "c1".to_string(),
            progress: 0.5,
            last_read: 100,
            ..Chapter::default()
        };
        let cached = Book::Novel(Novel {
            file_path: Some("book.epub".to_string()),
            chapters: vec![read_chapter],
            ..Novel::default()
        });

        // A refresh that didn't re-download: no file, no chapter list.
        let mut refreshed = Book::Novel(Novel::default());
        preserve_user_state(&mut refreshed, &cached);
        let Book::Novel(novel) = &refreshed else {
            unreachable!()
        };
        assert_eq!(novel.file_path.as_deref(), Some("book.epub"));
        assert_eq!(novel.chapters[0].progress, 0.5);

        // A refresh that did: its file wins, and progress follows the chapter ids.
        let mut redownloaded = Book::Novel(Novel {
            file_path: Some("new.epub".to_string()),
            chapters: vec![Chapter {
                id: "c1".to_string(),
                ..Chapter::default()
            }],
            ..Novel::default()
        });
        preserve_user_state(&mut redownloaded, &cached);
        let Book::Novel(novel) = &redownloaded else {
            unreachable!()
        };
        assert_eq!(novel.file_path.as_deref(), Some("new.epub"));
        assert_eq!(novel.chapters[0].last_read, 100);
    }

    use super::*;
    use crate::database::DatabaseMode;
    use crate::defaults::novelfire_source;

    #[tokio::test]
    async fn test_add() {
        let database = Database::new(DatabaseMode::Local {
            path: "test.db".to_string(),
        })
        .await
        .unwrap();
        let _sources = database.get_sources().await.unwrap();
        let novelfire = novelfire_source();
        let _result = get_discover_page(&novelfire).await.unwrap();
    }
}
