//! Fetches chapters for the glossary evaluation through the app's own sources, into
//! `<out>/<book>/<NN>-<chapter id>.html`. It reads the sources from a copy of the app database,
//! so the app's own data is left alone. Run with:
//! cargo run -p book-core --no-default-features --example fetch_eval_chapters -- \
//!     <copy of books.db> <out dir> <source id> <book id> <chapter id>...

use anyhow::{bail, Context, Result};
use book_core::database::{Database, DatabaseMode};
use book_core::fetcher::Fetcher;

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [db, out, source_id, book_id, chapters @ ..] = &args[..] else {
        bail!("usage: fetch_eval_chapters <db copy> <out> <source> <book> <chapter>...");
    };
    let db = Database::new(DatabaseMode::Local { path: db.clone() }).await?;
    let source = db
        .get_sources()
        .await?
        .into_iter()
        .find(|s| s.source.id == *source_id)
        .with_context(|| format!("no source {source_id}"))?;
    let slug = book_id.rsplit('/').next().unwrap_or(book_id);
    let dir = std::path::Path::new(out).join(slug);
    std::fs::create_dir_all(&dir)?;
    let fetcher = Fetcher::new();
    for (i, chapter) in chapters.iter().enumerate() {
        let path = dir.join(format!("{:02}-{}.html", i + 1, chapter.replace('/', "_")));
        if path.exists() {
            eprintln!("have {}", path.display());
            continue;
        }
        let parsed = fetcher
            .get_chapter(&source, book_id.clone(), chapter.clone())
            .await
            .map_err(|e| anyhow::anyhow!("{chapter}: {e}"))?;
        if parsed.content.trim().is_empty() {
            bail!("{chapter}: empty");
        }
        std::fs::write(&path, &parsed.content)?;
        eprintln!("saved {} ({} bytes)", path.display(), parsed.content.len());
    }
    Ok(())
}
