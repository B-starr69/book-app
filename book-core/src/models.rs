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

/// A labelled fact a source wants shown, e.g. `{"label": "Views", "value": "75.7M"}`.
/// The app displays these as they are, without interpreting them.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct InfoField {
    pub label: String,
    pub value: String,
}

// =========================================================================
// 1b. Filters a source declares for its search and browse actions
// =========================================================================

/// One choice in a `select` or `multi_select` filter: `name` is shown,
/// `value` is what the script receives.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct FilterOption {
    pub name: String,
    pub value: String,
}

/// A control the app draws for a search or browse action. The app knows
/// nothing about what a filter means; it only renders it and hands the
/// chosen value back to the script under `id`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Filter {
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub kind: FilterKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FilterKind {
    /// Pick one option. Without a `default` the first option is used.
    Select {
        options: Vec<FilterOption>,
        #[serde(default)]
        default: Option<String>,
    },
    /// Pick any number of options (genres, tags...).
    MultiSelect {
        options: Vec<FilterOption>,
        #[serde(default)]
        default: Vec<String>,
    },
    Toggle {
        #[serde(default)]
        default: bool,
    },
    Text {
        #[serde(default)]
        default: String,
        #[serde(default)]
        placeholder: Option<String>,
    },
}

/// The value of one filter, as the script receives it: a string for
/// `select` and `text`, an array of strings for `multi_select`, a boolean
/// for `toggle`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum FilterValue {
    Bool(bool),
    Text(String),
    List(Vec<String>),
}

/// Chosen filter values by filter id; passed to the script as a plain object.
pub type FilterValues = std::collections::BTreeMap<String, FilterValue>;

impl Filter {
    pub fn default_value(&self) -> FilterValue {
        match &self.kind {
            FilterKind::Select { options, default } => FilterValue::Text(
                default
                    .clone()
                    .or_else(|| options.first().map(|o| o.value.clone()))
                    .unwrap_or_default(),
            ),
            FilterKind::MultiSelect { default, .. } => FilterValue::List(default.clone()),
            FilterKind::Toggle { default } => FilterValue::Bool(*default),
            FilterKind::Text { default, .. } => FilterValue::Text(default.clone()),
        }
    }

    /// Whether `value` fits this filter: right shape, and only declared options.
    fn accepts(&self, value: &FilterValue) -> bool {
        let known = |options: &[FilterOption], v: &str| options.iter().any(|o| o.value == v);
        match (&self.kind, value) {
            (FilterKind::Select { options, .. }, FilterValue::Text(v)) => known(options, v),
            (FilterKind::MultiSelect { options, .. }, FilterValue::List(vs)) => {
                vs.iter().all(|v| known(options, v))
            }
            (FilterKind::Toggle { .. }, FilterValue::Bool(_)) => true,
            (FilterKind::Text { .. }, FilterValue::Text(_)) => true,
            _ => false,
        }
    }
}

/// Every declared filter with a value: the chosen one when it is valid,
/// otherwise the filter's default. Unknown ids are dropped, so a script
/// always receives exactly the filters it declared.
pub fn resolve_filters(filters: &[Filter], chosen: &FilterValues) -> FilterValues {
    filters
        .iter()
        .map(|f| {
            let value = chosen
                .get(&f.id)
                .filter(|v| f.accepts(v))
                .cloned()
                .unwrap_or_else(|| f.default_value());
            (f.id.clone(), value)
        })
        .collect()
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
    /// Source-specific facts shown on the book page (views, rank, ...).
    #[serde(default)]
    pub extra: Vec<InfoField>,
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
    /// Chapters found by an update check since the book was last opened.
    #[serde(default)]
    pub new_chapters: i32,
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
    /// Each entry is either a bare book id (`"some-book"`) or an object with
    /// `id` and, ideally, `title` and `cover_url`. With a title the app shows the
    /// card straight away instead of fetching the book's page first.
    #[serde(deserialize_with = "deserialize_home_books")]
    pub books: Vec<SearchResult>,
    /// Browse filters that list this section in full; the app then offers
    /// "See more". Only used when the source supports browsing.
    #[serde(default)]
    pub browse: Option<FilterValues>,
}

fn deserialize_home_books<'de, D>(deserializer: D) -> Result<Vec<SearchResult>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Entry {
        Id(String),
        Book(SearchResult),
    }
    Ok(Vec::<Entry>::deserialize(deserializer)?
        .into_iter()
        .map(|entry| match entry {
            Entry::Id(id) => SearchResult {
                id,
                ..Default::default()
            },
            Entry::Book(book) => book,
        })
        .collect())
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
    /// Score out of 5, when the listing shows one.
    #[serde(default)]
    pub rating: Option<f32>,
    /// e.g. "Ongoing" or "Completed", when the listing shows it.
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    /// Short facts for the result card (rank, views...); the first few are shown.
    #[serde(default)]
    pub extra: Vec<InfoField>,
    /// Filled by the Rust API after parsing; sources usually omit this.
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub source_name: String,
}

/// One page of a search or browse listing.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ResultsPage {
    #[serde(default)]
    pub books: Vec<SearchResult>,
    /// Whether asking for the next page would return more books.
    #[serde(default)]
    pub has_next_page: bool,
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
    #[serde(default)]
    pub extra: Vec<InfoField>,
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
    /// Keyword search. Absent when the source can't search.
    #[serde(default)]
    pub search: Option<ListingConfig>,
    /// Paginated listing driven only by filters (sort by rank, genre, status...).
    /// Absent when the source has no such listing.
    #[serde(default)]
    pub browse: Option<ListingConfig>,
    /// How fast the app may send requests to this source. Unlimited when absent.
    #[serde(default)]
    pub rate_limit: Option<RateLimit>,
    /// Language the source's books are written in (ISO 639-1), when it has one.
    #[serde(default)]
    pub language: Option<String>,
}

/// At most `requests` requests every `per_seconds` seconds, evenly spaced.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RateLimit {
    pub requests: u32,
    pub per_seconds: f32,
}

impl RateLimit {
    /// Gap between two requests; `None` for a limit that limits nothing.
    pub fn interval(&self) -> Option<std::time::Duration> {
        (self.requests > 0 && self.per_seconds > 0.0)
            .then(|| std::time::Duration::from_secs_f32(self.per_seconds / self.requests as f32))
    }
}

/// A listing action (search or browse) and the filters it understands.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ListingConfig {
    #[serde(flatten)]
    pub action: ActionConfig,
    #[serde(default)]
    pub filters: Vec<Filter>,
}

/// Something a source may or may not support; the app hides what's missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    Search,
    Browse,
}

impl SourceConfig {
    pub fn supports(&self, capability: Capability) -> bool {
        match capability {
            Capability::Search => self.search.is_some(),
            Capability::Browse => self.browse.is_some(),
        }
    }

    /// The filters a listing action declares; empty when the action is missing.
    pub fn filters(&self, capability: Capability) -> &[Filter] {
        let listing = match capability {
            Capability::Search => self.search.as_ref(),
            Capability::Browse => self.browse.as_ref(),
        };
        listing.map(|l| l.filters.as_slice()).unwrap_or_default()
    }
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

#[cfg(test)]
mod filter_tests {
    use super::*;

    fn filters() -> Vec<Filter> {
        serde_json::from_str(
            r#"[
              {"id":"sort","name":"Sort","type":"select","default":"rank",
               "options":[{"name":"New","value":"new"},{"name":"Rank","value":"rank"}]},
              {"id":"status","name":"Status","type":"select",
               "options":[{"name":"Any","value":""},{"name":"Done","value":"done"}]},
              {"id":"genres","name":"Genres","type":"multi_select",
               "options":[{"name":"Action","value":"1"},{"name":"Drama","value":"2"}]},
              {"id":"nsfw","name":"Adult","type":"toggle"},
              {"id":"author","name":"Author","type":"text","placeholder":"Name"}
            ]"#,
        )
        .unwrap()
    }

    #[test]
    fn defaults_fill_every_declared_filter() {
        let resolved = resolve_filters(&filters(), &FilterValues::new());
        assert_eq!(
            serde_json::to_string(&resolved).unwrap(),
            r#"{"author":"","genres":[],"nsfw":false,"sort":"rank","status":""}"#
        );
    }

    #[test]
    fn invalid_or_unknown_choices_are_replaced_or_dropped() {
        let mut chosen = FilterValues::new();
        chosen.insert("sort".into(), FilterValue::Text("new".into()));
        chosen.insert("status".into(), FilterValue::Text("bogus".into()));
        chosen.insert("genres".into(), FilterValue::List(vec!["2".into()]));
        chosen.insert("nsfw".into(), FilterValue::Text("yes".into()));
        chosen.insert("unknown".into(), FilterValue::Bool(true));
        let resolved = resolve_filters(&filters(), &chosen);
        assert_eq!(
            serde_json::to_string(&resolved).unwrap(),
            r#"{"author":"","genres":["2"],"nsfw":false,"sort":"new","status":""}"#
        );
    }

    #[test]
    fn listing_config_round_trips_through_the_database_json() {
        let config: SourceConfig = serde_json::from_str(
            r#"{"script_path":"x.js","browse":{"fetch":{"engine":"js"},"parse":{"engine":"js"},
                "filters":[{"id":"t","name":"T","type":"toggle","default":true}]}}"#,
        )
        .unwrap();
        assert!(config.supports(Capability::Browse));
        assert!(!config.supports(Capability::Search));
        let again: SourceConfig =
            serde_json::from_str(&serde_json::to_string(&config).unwrap()).unwrap();
        assert_eq!(again.filters(Capability::Browse), config.filters(Capability::Browse));
        assert!(matches!(
            again.browse.unwrap().action.fetch,
            FetchMethod::Js
        ));
    }
}
