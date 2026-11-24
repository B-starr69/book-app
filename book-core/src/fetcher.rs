use crate::configurable_fetcher::ConfigurableFetcher;
use crate::configurable_parser::ConfigurableParser;
use crate::models::{
    resolve_filters, ActionConfig, DynamicMode, FetchMethod, FilterValue, FilterValues,
    HomeSection, ListingConfig, NativeTarget, ParseMethod, ParsedBookDetails, ParsedChapter,
    ParsedChapterInfo, ResultsPage, SourceWithConfig,
};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, ACCEPT_LANGUAGE, USER_AGENT};

const _NATIVE_FETCH_MSG: &str = "Native fetching is not implemented yet";
const NATIVE_PARSE_MSG: &str = "Native CSS selector parsing is not implemented yet";

/// Fetches web pages and parses them into domain objects using source configurations.
pub struct Fetcher {
    client: reqwest::Client,
}

impl Default for Fetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Fetcher {
    /// For actions both fetched and parsed in JS, runs the script's one-step function
    /// (e.g. `getBookDetails`) in a single pass. Returns `Ok(None)` when the action isn't
    /// all-JS or the script doesn't define it, so the caller uses `fetchX` + `parseX`.
    async fn try_combined<T, F>(
        source: &SourceWithConfig,
        action: &ActionConfig,
        function_name: &'static str,
        call_op: F,
    ) -> Result<Option<T>, String>
    where
        T: serde::de::DeserializeOwned + Send + 'static,
        F: for<'js> FnOnce(rquickjs::Function<'js>) -> rquickjs::Result<rquickjs::Value<'js>>
            + Send
            + 'static,
    {
        if !matches!(
            (&action.fetch, &action.parse),
            (FetchMethod::Js, ParseMethod::Js)
        ) {
            return Ok(None);
        }
        ConfigurableFetcher::new(source.source.id.clone(), source.config.clone())
            .call_combined(function_name, call_op)
            .await
            .map_err(|e| format!("{function_name} failed for '{}': {e:#}", source.source.name))
    }

    pub fn new() -> Self {
        let mut headers = HeaderMap::new();
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static(
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
            ),
        );
        headers.insert(
            ACCEPT,
            HeaderValue::from_static(
                "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8",
            ),
        );
        headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("en-US,en;q=0.9"));

        let client = reqwest::Client::builder()
            .default_headers(headers)
            // Chapter loads hold the loading screen open, so they have to end eventually.
            .connect_timeout(std::time::Duration::from_secs(15))
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self { client }
    }

    pub fn div_ceil(a: i32, b: i32) -> i32 {
        (a + b - 1) / b
    }

    // -------------------------------------------------------------------------
    // URL resolution helpers — kept for future native fetch reimplementation
    // -------------------------------------------------------------------------

    pub fn resolve_home_url(source: &SourceWithConfig) -> String {
        match &source.config.home.fetch {
            FetchMethod::Rust { target } => match target {
                NativeTarget::Static { url } if !url.is_empty() => url.clone(),
                NativeTarget::Dynamic {
                    url_pattern,
                    mode: DynamicMode::Single,
                } => url_pattern
                    .replace("{base_url}", &source.source.url)
                    .trim_end_matches('/')
                    .to_string(),
                _ => String::new(),
            },
            _ => String::new(),
        }
    }

    pub fn resolve_details_url(source: &SourceWithConfig, book_id: &str) -> String {
        match &source.config.details.fetch {
            FetchMethod::Rust { target } => match target {
                NativeTarget::Static { url } if !url.is_empty() => url.clone(),
                NativeTarget::Dynamic {
                    url_pattern,
                    mode: DynamicMode::Single,
                } => url_pattern
                    .replace("{book_id}", book_id)
                    .replace("{base_url}", source.source.url.trim_end_matches('/')),
                _ => String::new(),
            },
            _ => String::new(),
        }
    }

    pub fn resolve_chapters_list_url(source: &SourceWithConfig, book_id: &str) -> Option<String> {
        match &source.config.chapters_list.fetch {
            FetchMethod::Rust { target } => match target {
                NativeTarget::Static { url } if !url.is_empty() => Some(url.clone()),
                NativeTarget::Dynamic {
                    url_pattern,
                    mode: DynamicMode::Single,
                } => Some(
                    url_pattern
                        .replace("{book_id}", book_id)
                        .replace("{base_url}", source.source.url.trim_end_matches('/')),
                ),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn resolve_chapter_url(
        source: &SourceWithConfig,
        book_id: &str,
        chapter_id: &str,
    ) -> String {
        match &source.config.chapter.fetch {
            FetchMethod::Rust { target } => match target {
                NativeTarget::Static { url } if !url.is_empty() => url.clone(),
                NativeTarget::Dynamic {
                    url_pattern,
                    mode: DynamicMode::Single,
                } => url_pattern
                    .replace("{book_id}", book_id)
                    .replace("{chapter_id}", chapter_id)
                    .replace("{base_url}", source.source.url.trim_end_matches('/')),
                _ => String::new(),
            },
            _ => String::new(),
        }
    }

    /// Builds a native listing URL from `url_pattern`, filling `{base_url}`,
    /// `{keyword}`, `{page}` and `{<filter id>}` (lists joined with commas).
    pub fn resolve_listing_url(
        source: &SourceWithConfig,
        listing: &ListingConfig,
        keyword: &str,
        filters: &FilterValues,
        page: i32,
    ) -> Option<String> {
        let FetchMethod::Rust { target } = &listing.action.fetch else {
            return None;
        };
        let pattern = match target {
            NativeTarget::Static { url } if !url.is_empty() => return Some(url.clone()),
            NativeTarget::Dynamic { url_pattern, .. } => url_pattern,
            _ => return None,
        };
        let mut url = pattern
            .replace("{base_url}", source.source.url.trim_end_matches('/'))
            .replace("{keyword}", &urlencoding::encode(keyword))
            .replace("{page}", &page.to_string());
        for (id, value) in filters {
            let value = match value {
                FilterValue::Bool(b) => b.to_string(),
                FilterValue::Text(t) => t.clone(),
                FilterValue::List(items) => items.join(","),
            };
            url = url.replace(&format!("{{{id}}}"), &urlencoding::encode(&value));
        }
        Some(url)
    }

    // -------------------------------------------------------------------------
    // Public fetchers
    // -------------------------------------------------------------------------

    async fn fetch_native_url(&self, url: &str) -> Result<String, String> {
        if url.is_empty() {
            return Err("Empty URL".to_string());
        }
        let resp = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|e| format!("Failed to send request: {e}"))?;
        let text = resp
            .text()
            .await
            .map_err(|e| format!("Failed to read response text: {e}"))?;
        Ok(text)
    }

    pub async fn get_chapter_list(
        &self,
        source: &SourceWithConfig,
        book_id: &str,
        page: i32,
    ) -> Result<Vec<ParsedChapterInfo>, String> {
        let id = book_id.to_string();
        let combined = Self::try_combined(
            source,
            &source.config.chapters_list,
            "getChapters",
            move |f| f.call((id, page)),
        );
        if let Some(chapters) = combined.await? {
            return Ok(chapters);
        }

        let html = match &source.config.chapters_list.fetch {
            FetchMethod::Rust { .. } => {
                let base_url = Self::resolve_chapters_list_url(source, book_id)
                    .unwrap_or_else(|| Self::resolve_details_url(source, book_id));
                let url = if page > 1 {
                    format!("{}?page={}", base_url, page)
                } else {
                    base_url
                };
                self.fetch_native_url(&url).await?
            }
            FetchMethod::Js => {
                let config = source.config.clone();
                let fetcher = ConfigurableFetcher::new(source.source.id.clone(), config);
                fetcher
                    .fetch_chapters_list(book_id, page)
                    .await
                    .map_err(|e| e.to_string())?
            }
            FetchMethod::HeadlessBrowser => {
                return Err("Headless browser fetching is not supported".to_string());
            }
        };

        match &source.config.chapters_list.parse {
            ParseMethod::Rust => Err(NATIVE_PARSE_MSG.to_string()),
            ParseMethod::Js => {
                let config = source.config.clone();
                let parser = ConfigurableParser::new(source.source.id.clone(), config);
                parser.parse_chapters_only(&html).map_err(|e| e.to_string())
            }
        }
    }

    pub async fn get_book_details(
        &self,
        source: &SourceWithConfig,
        book_id: String,
    ) -> Result<ParsedBookDetails, String> {
        let id = book_id.clone();
        let combined =
            Self::try_combined(source, &source.config.details, "getBookDetails", move |f| {
                f.call((id,))
            });
        if let Some(details) = combined.await? {
            return Ok(details);
        }

        let html = match &source.config.details.fetch {
            FetchMethod::Rust { .. } => {
                let url = Self::resolve_details_url(source, &book_id);
                self.fetch_native_url(&url).await?
            }
            FetchMethod::Js => {
                let fetcher =
                    ConfigurableFetcher::new(source.source.id.clone(), source.config.clone());
                fetcher
                    .fetch_details(&book_id)
                    .await
                    .map_err(|e| e.to_string())?
            }
            FetchMethod::HeadlessBrowser => {
                return Err("Headless browser fetching is not supported".to_string());
            }
        };

        match &source.config.details.parse {
            ParseMethod::Rust => Err(NATIVE_PARSE_MSG.to_string()),
            ParseMethod::Js => {
                let parser =
                    ConfigurableParser::new(source.source.id.clone(), source.config.clone());
                parser
                    .parse_book_details(&html, book_id)
                    .map_err(|e| e.to_string())
            }
        }
    }

    pub async fn get_home(&self, source: &SourceWithConfig) -> Result<Vec<HomeSection>, String> {
        if let Some(sections) =
            Self::try_combined(source, &source.config.home, "getHome", |f| f.call(())).await?
        {
            return Ok(sections);
        }

        // 1. Fetching Phase
        //let config_clone = source.config.clone();
        let html = match &source.config.home.fetch {
            FetchMethod::Rust { .. } => {
                let url = Self::resolve_home_url(source);
                self.fetch_native_url(&url).await.map_err(|e| {
                    format!(
                        "Native fetch failed for source '{}': {e}",
                        source.source.name
                    )
                })?
            }
            FetchMethod::Js => {
                // 1. Define the variables you need to move into the background thread
                let config_clone = source.config.clone();
                let source_id = source.source.id.clone();
                let source_name = source.source.name.clone(); // Cloning the name is a good practice to avoid holding references across the .await

                // 2. Run the blocking JS fetch on a background thread
                let fetcher = ConfigurableFetcher::new(source_id, config_clone);
                fetcher
                    .fetch_home()
                    .await
                    // 3. Handle Tokio's JoinError (if the background thread panicked)
                    .map_err(|e| {
                        format!(
                            "JS fetch script execution panicked for '{}': {e}",
                            source_name
                        )
                    })?

                // ^^^ NO SEMICOLON! This allows the String to be returned.
            }
            FetchMethod::HeadlessBrowser => {
                return Err(format!(
                    "Unsupported fetch method 'HeadlessBrowser' encountered for source '{}'",
                    source.source.name
                ));
            }
        };
        // 2. Parsing Phase
        match &source.config.home.parse {
            ParseMethod::Rust => Err(format!(
                "Rust native parsing strategy is not implemented yet (triggered by '{}')",
                source.source.name
            )),
            ParseMethod::Js => {
                let parser =
                    ConfigurableParser::new(source.source.id.clone(), source.config.clone());
                parser.parse_home(&html, &source.source.url).map_err(|e| {
                    format!("JS parsing failed for source '{}': {e}", source.source.name)
                })
            }
        }
    }
    pub async fn get_chapter(
        &self,
        source: &SourceWithConfig,
        book_id: String,
        chapter_id: String,
    ) -> Result<ParsedChapter, String> {
        let (b_id, c_id) = (book_id.clone(), chapter_id.clone());
        let combined = Self::try_combined(
            source,
            &source.config.chapter,
            "getChapterContent",
            move |f| f.call((b_id, c_id)),
        );
        if let Some(chapter) = combined.await? {
            return Ok(chapter);
        }

        let html = match &source.config.chapter.fetch {
            FetchMethod::Rust { .. } => {
                let url = Self::resolve_chapter_url(source, &book_id, &chapter_id);
                self.fetch_native_url(&url).await?
            }
            FetchMethod::Js => {
                let fetcher =
                    ConfigurableFetcher::new(source.source.id.clone(), source.config.clone());
                fetcher
                    .fetch_chapter_content(&book_id, &chapter_id)
                    .await
                    .map_err(|e| e.to_string())?
            }
            FetchMethod::HeadlessBrowser => {
                return Err("Headless browser fetching is not supported".to_string());
            }
        };

        match &source.config.chapter.parse {
            ParseMethod::Rust => Err(NATIVE_PARSE_MSG.to_string()),
            ParseMethod::Js => {
                let parser =
                    ConfigurableParser::new(source.source.id.clone(), source.config.clone());
                parser
                    .parse_chapter_content(&html)
                    .map_err(|e| e.to_string())
            }
        }
    }

    /// One page of keyword search results. `filters` are the user's choices for
    /// the source's search filters; missing or invalid ones fall back to defaults.
    pub async fn search_books(
        &self,
        source: &SourceWithConfig,
        keyword: &str,
        filters: &FilterValues,
        page: i32,
    ) -> Result<ResultsPage, String> {
        let listing = source
            .config
            .search
            .as_ref()
            .ok_or_else(|| format!("{} can't search", source.source.name))?;
        self.get_listing(source, listing, ListingKind::Search(keyword.to_string()), filters, page)
            .await
    }

    /// One page of the source's browse listing (no keyword; filters only).
    pub async fn browse_books(
        &self,
        source: &SourceWithConfig,
        filters: &FilterValues,
        page: i32,
    ) -> Result<ResultsPage, String> {
        let listing = source
            .config
            .browse
            .as_ref()
            .ok_or_else(|| format!("{} has no browse listing", source.source.name))?;
        self.get_listing(source, listing, ListingKind::Browse, filters, page)
            .await
    }

    async fn get_listing(
        &self,
        source: &SourceWithConfig,
        listing: &ListingConfig,
        kind: ListingKind,
        filters: &FilterValues,
        page: i32,
    ) -> Result<ResultsPage, String> {
        let page = page.max(1);
        let filters = resolve_filters(&listing.filters, filters);
        let filters_json = serde_json::to_string(&filters).map_err(|e| e.to_string())?;
        let keyword = kind.keyword().map(str::to_string);

        let (args_keyword, args_filters) = (keyword.clone(), filters_json.clone());
        let combined = Self::try_combined(source, &listing.action, kind.get_fn(), move |f| {
            call_listing(f, args_keyword, &args_filters, page)
        });
        if let Some(results) = combined.await? {
            return Ok(results);
        }

        let payload = match &listing.action.fetch {
            FetchMethod::Rust { .. } => {
                let url = Self::resolve_listing_url(
                    source,
                    listing,
                    keyword.as_deref().unwrap_or(""),
                    &filters,
                    page,
                )
                .ok_or_else(|| "Failed to resolve listing URL".to_string())?;
                self.fetch_native_url(&url).await?
            }
            FetchMethod::Js => {
                ConfigurableFetcher::new(source.source.id.clone(), source.config.clone())
                    .fetch_listing(kind.fetch_fn(), keyword, filters_json, page)
                    .await
                    .map_err(|e| e.to_string())?
            }
            FetchMethod::HeadlessBrowser => {
                return Err("Headless browser fetching is not supported".to_string());
            }
        };

        match &listing.action.parse {
            ParseMethod::Rust => Err(NATIVE_PARSE_MSG.to_string()),
            ParseMethod::Js => ConfigurableParser::new(source.source.id.clone(), source.config.clone())
                .parse_listing(kind.parse_fn(), &payload)
                .map_err(|e| e.to_string()),
        }
    }
}

/// Which listing a request is for; picks the script functions to call.
enum ListingKind {
    Search(String),
    Browse,
}

impl ListingKind {
    fn keyword(&self) -> Option<&str> {
        match self {
            ListingKind::Search(keyword) => Some(keyword),
            ListingKind::Browse => None,
        }
    }
    fn get_fn(&self) -> &'static str {
        match self {
            ListingKind::Search(_) => "getSearch",
            ListingKind::Browse => "getBrowse",
        }
    }
    fn fetch_fn(&self) -> &'static str {
        match self {
            ListingKind::Search(_) => "fetchSearch",
            ListingKind::Browse => "fetchBrowse",
        }
    }
    fn parse_fn(&self) -> &'static str {
        match self {
            ListingKind::Search(_) => "parseSearch",
            ListingKind::Browse => "parseBrowse",
        }
    }
}

/// Calls a listing function as `fn(keyword, filters, page)` for search or
/// `fn(filters, page)` for browse, with `filters` as a plain JS object.
pub(crate) fn call_listing<'js, R: rquickjs::FromJs<'js>>(
    f: rquickjs::Function<'js>,
    keyword: Option<String>,
    filters_json: &str,
    page: i32,
) -> rquickjs::Result<R> {
    let filters = f.ctx().json_parse(filters_json.to_string())?;
    match keyword {
        Some(keyword) => f.call((keyword, filters, page)),
        None => f.call((filters, page)),
    }
}

