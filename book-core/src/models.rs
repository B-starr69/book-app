use serde::{Deserialize, Serialize};

// =========================================================================
// 1. Core Source Metadata
// =========================================================================
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Source {
    pub id: String,
    pub url: String,
    pub cover_url_pattern: String,
    pub name: String,
    pub icon_url: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SourceWithConfig {
    #[serde(flatten)]
    pub source: Source,
    pub config: SourceConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GenreInfo {
    pub name: String,
    pub value: String,
}

// =========================================================================
// 2. Book Format
// =========================================================================
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BookFormat {
    #[default]
    Epub,
    Mobi,
    Pdf,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SourceType {
    Novel,
    #[default]
    WebNovel,
}
// =========================================================================
// 3. Core Domain Models
// =========================================================================
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BaseBook {
    pub id: String,
    pub source_id: String,
    pub title: String,
    pub author: String,
    pub cover_url: String,
    pub status: String,
    pub summary: String,
    pub rating: f32,
    pub genres: Vec<String>,
    pub in_library: bool,
    pub last_synced: Option<i64>, // Optional: None for local books
    pub last_read_timestamp: i64,
}

/// A logical collection of volumes.  A series is optional because many
/// imported files and web sources only expose a standalone title.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Series {
    pub id: String,
    pub source_id: String,
    pub title: String,
    pub author: String,
    pub description: Option<String>,
    pub cover_url: Option<String>,
}

/// The common ownership boundary for chapter metadata.
///
/// The actual chapter content is deliberately not stored here: EPUB content
/// remains in the EPUB file and web content remains in the disk cache.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Volume {
    pub id: String,
    pub source_id: String,
    pub series_id: Option<String>,
    #[serde(default)]
    pub series_title: Option<String>,
    pub title: String,
    pub number: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Novel {
    #[serde(flatten)]
    pub base: BaseBook,
    pub format: BookFormat,        // Moved from BaseBook to Novel
    pub file_path: Option<String>, // Optional: None if not yet downloaded
    #[serde(default)]
    pub download_url: Option<String>,
    pub progress: f32,
    #[serde(default)]
    pub volume: Volume,
    /// Spine/TOC chapters for local EPUB (and similar) novels.
    #[serde(default)]
    pub chapters: Vec<Chapter>,
}

impl Novel {
    /// Share of chapters opened so far (0.0 to 1.0), matching the "✓ Read" chapter marks.
    pub fn read_fraction(&self) -> f32 {
        if self.chapters.is_empty() {
            return self.progress;
        }
        let read = self.chapters.iter().filter(|c| c.last_read > 0).count();
        read as f32 / self.chapters.len() as f32
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WebNovel {
    #[serde(flatten)]
    pub base: BaseBook,
    pub chapters_count: i32,
    pub chapters_path: String,
    #[serde(default)]
    pub volume: Volume,
    pub chapters: Vec<Chapter>,
    /// A series page: `chapters` lists its volumes, each a book of its own.
    #[serde(default)]
    pub is_series: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Book {
    Novel(Novel),
    WebNovel(WebNovel),
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Chapter {
    pub id: String,
    /// Stable ownership key.  It is populated when a chapter is persisted;
    /// parsers may leave it empty while constructing a new chapter.
    #[serde(default)]
    pub volume_id: String,
    pub title: String,
    pub file_path: Option<String>,
    pub date: Option<i64>,
    /// Reading order within the owning volume.
    #[serde(default)]
    pub order: i32,
    pub progress: f32,
    pub last_read: i64,
}

// =========================================================================
// 4. Data Transfer Objects & Pipeline Configs
// =========================================================================

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HomeSection {
    pub title: String,
    pub layout: SectionLayout,
    pub books: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SectionLayout {
    Horizontal,
    #[default]
    Grid,
    Ranking,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SearchResult {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub cover_url: String,
    #[serde(default)]
    pub chapters_count: i32,
    /// Filled by the Rust API after parsing; sources usually omit this.
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub source_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "engine", rename_all = "snake_case")]
pub enum FetchMethod {
    Rust {
        #[serde(flatten)]
        target: NativeTarget,
    },
    Js,
    HeadlessBrowser,
}

impl Default for FetchMethod {
    fn default() -> Self {
        FetchMethod::Rust {
            target: NativeTarget::Static { url: String::new() },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NativeTarget {
    Static {
        url: String,
    },
    Dynamic {
        url_pattern: String,
        #[serde(flatten)]
        mode: DynamicMode,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "strategy", rename_all = "snake_case")]
pub enum DynamicMode {
    Single,
    Paginated {
        #[serde(flatten)]
        config: PaginationConfig,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PaginationConfig {
    pub page_parameter: String,
    pub start_page: i32,
    pub nb_per_page: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ActionEngine {
    #[default]
    Rust,
    Js,
}
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ParsedBookDetails {
    pub title: String,
    pub author: String,
    pub cover_url: String,
    pub rating: f32,
    pub status: String,
    pub chapters_count: i32,
    pub genres: Vec<String>,
    pub summary: String,
    pub format_hint: Option<BookFormat>,
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub series_id: Option<String>,
    #[serde(default)]
    pub series_title: Option<String>,
    #[serde(default)]
    pub volume_number: Option<i32>,
    /// Set when the page is a series: its volumes, by book id. The app shows
    /// these instead of chapters and opens each one as its own book.
    #[serde(default)]
    pub volumes: Vec<ParsedChapterInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ParsedChapterInfo {
    pub id: String,
    pub title: String,
    pub date: Option<i64>,
    #[serde(default)]
    pub order: i32,
}

impl ParsedChapterInfo {
    pub fn into_chapter(self) -> Chapter {
        Chapter {
            id: self.id,
            volume_id: String::new(),
            title: self.title,
            file_path: None,
            date: self.date,
            order: self.order,
            progress: 0.0,
            last_read: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ParsedChapter {
    pub title: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "engine", rename_all = "snake_case")]
#[derive(Default)]
pub enum ParseMethod {
    #[default]
    Rust,
    Js,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ActionConfig {
    #[serde(default)]
    pub fetch: FetchMethod,
    #[serde(default)]
    pub parse: ParseMethod,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SourceConfig {
    pub script_path: Option<String>,
    #[serde(default)]
    pub default_format: SourceType,
    #[serde(default)]
    pub home: ActionConfig,
    #[serde(default)]
    pub details: ActionConfig,
    #[serde(default)]
    pub chapter: ActionConfig,
    #[serde(default)]
    pub chapters_list: ActionConfig,
    pub search: Option<ActionConfig>,
    #[serde(default)]
    pub genres: Vec<GenreInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Repository {
    pub id: String,
    pub url: String,
    pub display_name: String,
    pub last_synced_commit: Option<String>,
    pub last_checked_timestamp: i64,
}

impl Book {
    /// A series page whose list holds volumes rather than chapters.
    pub fn chapters(&self) -> &[Chapter] {
        match self {
            Book::Novel(n) => &n.chapters,
            Book::WebNovel(wn) => &wn.chapters,
        }
    }

    pub fn chapters_mut(&mut self) -> &mut Vec<Chapter> {
        match self {
            Book::Novel(n) => &mut n.chapters,
            Book::WebNovel(wn) => &mut wn.chapters,
        }
    }

    pub fn is_series(&self) -> bool {
        matches!(self, Book::WebNovel(wn) if wn.is_series)
    }

    /// Shared helper to easily get read-only access to common core metadata fields
    pub fn base(&self) -> &BaseBook {
        match self {
            Book::Novel(n) => &n.base,
            Book::WebNovel(wn) => &wn.base,
        }
    }

    /// Shared helper to get mutable access to common core metadata fields
    pub fn base_mut(&mut self) -> &mut BaseBook {
        match self {
            Book::Novel(n) => &mut n.base,
            Book::WebNovel(wn) => &mut wn.base,
        }
    }

    pub fn id(&self) -> &str {
        &self.base().id
    }
    pub fn source_id(&self) -> &str {
        &self.base().source_id
    }

    pub fn is_local(&self) -> bool {
        self.source_id() == "local"
    }

    pub fn is_web(&self) -> bool {
        !self.is_local()
    }

    pub fn is_webnovel(&self) -> bool {
        matches!(self, Book::WebNovel(_))
    }

    pub fn is_novel(&self) -> bool {
        matches!(self, Book::Novel(_))
    }
}
