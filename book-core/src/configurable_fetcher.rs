use crate::models::SourceConfig;
use anyhow::{anyhow, Context as _, Result};
use rquickjs::{Context, Ctx, Function, Runtime, Value};
use serde::de::DeserializeOwned;

/// A fetcher that uses JavaScript via QuickJS for dynamic content fetching.
pub struct ConfigurableFetcher {
    source_id: String,
    config: SourceConfig,
    // Share a single reqwest client across calls
    client: reqwest::Client,
}

impl ConfigurableFetcher {
    pub fn new(source_id: String, config: SourceConfig) -> Self {
        let client = reqwest::Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_default();

        Self {
            source_id,
            config,
            client,
        }
    }

    pub async fn fetch_home(&self) -> Result<String> {
        self.call_js_fetch("fetchHome", |func| func.call(())).await
    }

    pub async fn fetch_details(&self, book_id: &str) -> Result<String> {
        let book_id = book_id.to_string();
        self.call_js_fetch("fetchBookDetails", move |func| func.call((book_id,)))
            .await
    }

    pub async fn fetch_chapters_list(&self, book_id: &str, page: i32) -> Result<String> {
        let book_id = book_id.to_string();
        self.call_js_fetch("fetchChaptersList", move |func| func.call((book_id, page)))
            .await
    }

    pub async fn fetch_chapter_content(&self, book_id: &str, chapter_id: &str) -> Result<String> {
        let book_id = book_id.to_string();
        let chapter_id = chapter_id.to_string();
        self.call_js_fetch("fetchChapterContent", move |func| {
            func.call((book_id, chapter_id))
        })
        .await
    }

    /// Runs a listing fetch function (`fetchSearch` / `fetchBrowse`) and returns
    /// the raw payload for the matching parse function.
    pub async fn fetch_listing(
        &self,
        function_name: &'static str,
        keyword: Option<String>,
        filters_json: String,
        page: i32,
    ) -> Result<String> {
        self.call_js_fetch(function_name, move |func| {
            crate::fetcher::call_listing(func, keyword, &filters_json, page)
        })
        .await
    }

    /// Calls a one-step function (e.g. `getBookDetails`) that fetches *and* parses in a
    /// single script run, returning its result deserialized. Returns `Ok(None)` when the
    /// script doesn't define the function, so callers can fall back to `fetchX` + `parseX`.
    pub async fn call_combined<T, F>(
        &self,
        function_name: &'static str,
        call_op: F,
    ) -> Result<Option<T>>
    where
        T: DeserializeOwned + Send + 'static,
        F: for<'js> FnOnce(Function<'js>) -> rquickjs::Result<Value<'js>> + Send + 'static,
    {
        let json = self
            .with_script(move |ctx| {
                let Some(func) = ctx.globals().get::<_, Option<Function>>(function_name)? else {
                    return Ok(None);
                };
                let value = call_op(func)?;
                let json = ctx
                    .json_stringify(value)?
                    .map(|s| s.to_string())
                    .transpose()?
                    .unwrap_or_else(|| "null".to_string());
                Ok(Some(json))
            })
            .await?;

        json.map(|json| {
            serde_json::from_str(&json).with_context(|| {
                format!("'{function_name}' returned data in an unexpected shape:\n{json}")
            })
        })
        .transpose()
    }

    async fn call_js_fetch<F>(&self, function_name: &'static str, call_op: F) -> Result<String>
    where
        F: FnOnce(Function) -> Result<String, rquickjs::Error> + Send + 'static,
    {
        self.with_script(move |ctx| {
            let Some(func) = ctx.globals().get::<_, Option<Function>>(function_name)? else {
                return Err(rquickjs::Exception::throw_message(
                    ctx,
                    &format!("The source script doesn't define {function_name}()"),
                ));
            };
            call_op(func)
        })
        .await
    }

    /// Runs `op` on a blocking worker thread inside a fresh QuickJS context, with the
    /// source script evaluated and the native helpers (`fetchUrl`, `sleep`, `parseHtml`) installed.
    async fn with_script<T, F>(&self, op: F) -> Result<T>
    where
        T: Send + 'static,
        F: for<'js> FnOnce(&Ctx<'js>) -> rquickjs::Result<T> + Send + 'static,
    {
        // Capture required variables for the blocking thread
        let source_id = self.source_id.clone();
        let script_path = self.config.script_path.clone();
        let client = self.client.clone();
        let handle = tokio::runtime::Handle::current();
        let rate_limit = self.config.rate_limit.clone();

        // Move the CPU-heavy QuickJS execution entirely to a blocking worker thread
        tokio::task::spawn_blocking(move || {
            let script = match script_path {
                Some(ref path) => crate::storage::load_script_content(&source_id, path)
                    .with_context(|| format!("Failed to load script for source '{source_id}'"))?,
                None => String::new(),
            };

            let rt = Runtime::new()?;
            let ctx = Context::full(&rt)?;

            ctx.with(|ctx| {
                install_helpers(&ctx, client, handle, source_id, rate_limit)?;
                crate::js_html::install(&ctx).map_err(|e| js_error(&ctx, e))?;
                ctx.eval::<(), _>(script.as_bytes())
                    .and_then(|()| op(&ctx))
                    .map_err(|e| js_error(&ctx, e))
            })
        })
        .await
        .map_err(|e| anyhow!("JS Execution thread panicked: {}", e))?
    }
}

/// Registers the native functions source scripts can call.
fn install_helpers(
    ctx: &Ctx<'_>,
    client: reqwest::Client,
    handle: tokio::runtime::Handle,
    source_id: String,
    rate_limit: Option<crate::models::RateLimit>,
) -> Result<()> {
    let globals = ctx.globals();

    // fetchUrl(url) -> response body; throws on network errors and HTTP error statuses.
    // Paced by the source's rate limit; a 429 is retried after the delay it asks for.
    globals.set(
        "fetchUrl",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'_>, url: String| -> Result<String, rquickjs::Error> {
                log::debug!("fetchUrl {url}");
                let body = fetch_paced(&client, &handle, &source_id, rate_limit.as_ref(), &url);
                // Throw a plain JS Error so scripts (and the UI) see the real reason.
                body.map_err(|e| {
                    rquickjs::Exception::throw_message(&ctx, &format!("Request failed: {e}"))
                })
            },
        )?,
    )?;

    // sleep(ms), so scripts can pace requests and avoid rate limits
    globals.set(
        "sleep",
        Function::new(ctx.clone(), |ms: u64| {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        })?,
    )?;
    Ok(())
}

/// Most 429s retried for one request, and the longest wait honoured per retry.
const MAX_RATE_LIMIT_RETRIES: u32 = 3;
const MAX_RETRY_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// GETs `url` once the source's next request slot comes up, retrying when the
/// site answers 429. Blocks the calling (script) thread while it waits. A page
/// fetched in the last few minutes is reused (see [`crate::page_cache`]).
fn fetch_paced(
    client: &reqwest::Client,
    handle: &tokio::runtime::Handle,
    source_id: &str,
    rate_limit: Option<&crate::models::RateLimit>,
    url: &str,
) -> reqwest::Result<String> {
    if let Some(body) = crate::page_cache::get(url) {
        log::debug!("fetchUrl {url} (cached)");
        return Ok(body);
    }
    let mut attempt = 0;
    loop {
        std::thread::sleep(crate::rate_limit::reserve(source_id, rate_limit));
        let response = handle.block_on(client.get(url).send())?;
        if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS
            && attempt < MAX_RATE_LIMIT_RETRIES
        {
            attempt += 1;
            let asked = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(std::time::Duration::from_secs);
            let wait = asked
                .unwrap_or(std::time::Duration::from_secs(2u64.pow(attempt)))
                .min(MAX_RETRY_WAIT);
            log::warn!("{source_id} rate limited us; retrying {url} in {wait:?}");
            crate::rate_limit::back_off(source_id, wait);
            continue;
        }
        let body = handle.block_on(response.error_for_status()?.text())?;
        crate::page_cache::put(url, &body);
        return Ok(body);
    }
}

/// Turns a QuickJS error into one carrying the script's own message when it threw.
fn js_error(ctx: &Ctx<'_>, err: rquickjs::Error) -> anyhow::Error {
    if !err.is_exception() {
        return anyhow!(err);
    }
    let thrown = ctx.catch();
    match thrown.as_exception() {
        Some(exception) => anyhow!("{exception}"),
        None => match ctx.json_stringify(thrown) {
            Ok(Some(s)) => anyhow!("Script threw {}", s.to_string().unwrap_or_default()),
            _ => anyhow!("Script threw an exception"),
        },
    }
}
