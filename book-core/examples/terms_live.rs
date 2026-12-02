//! Live check of glossary term learning on a real chapter with a Workers AI model: notes for
//! the characters, then the terms prompt on each part of the chapter, printing each raw reply
//! and the terms kept. Run with:
//! cargo run -p book-core --example terms_live -- <chapter.html> <to> [model]
//! (account in `CF_ACCOUNT_ID`, token in `CF_API_TOKEN`).

use std::sync::atomic::AtomicBool;
use std::time::Instant;

use anyhow::{Context, Result};
use book_core::ai::cloud::{self, CloudConfig};
use book_core::ai::prompts::{self, ChapterNotesEntry};
use book_core::translate;
use regex::Regex;

/// The chapter text the app would give the assistant: its paragraphs, one per line.
fn chapter_text(html: &str) -> String {
    let p = Regex::new(r"(?s)<p[^>]*>(.*?)</p>").unwrap();
    let tag = Regex::new(r"<[^>]+>").unwrap();
    p.captures_iter(html)
        .map(|c| {
            tag.replace_all(&c[1], "")
                .replace("&amp;", "&")
                .replace("&quot;", "\"")
                .replace("&#39;", "'")
                .replace("&nbsp;", " ")
                .trim()
                .to_string()
        })
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [chapter, to, ..] = &args[..] else {
        anyhow::bail!("usage: terms_live <chapter.html> <to> [model]");
    };
    let model = args
        .get(2)
        .cloned()
        .unwrap_or_else(|| "@cf/google/gemma-4-26b-a4b-it".into());
    let account = std::env::var("CF_ACCOUNT_ID").context("CF_ACCOUNT_ID")?;
    let config = CloudConfig {
        base_url: format!("https://api.cloudflare.com/client/v4/accounts/{account}/ai/v1"),
        model,
        api_key: Some(std::env::var("CF_API_TOKEN").context("CF_API_TOKEN")?),
    };
    let cancel = AtomicBool::new(false);
    let text = chapter_text(&std::fs::read_to_string(chapter)?);
    // Notes on the opening only, to keep this quick: enough to know the main names.
    let part: String = text.chars().take(20_000).collect();
    eprintln!("chapter: {} characters", text.chars().count());

    let started = Instant::now();
    let notes_prompt = prompts::chapter_notes("Chapter", &part);
    let notes = prompts::parse_chapter_notes(
        &cloud::generate(&config, &notes_prompt, &cancel, |_| {}).await?,
    );
    let characters = prompts::merge_characters(&[ChapterNotesEntry {
        chapter_title: "Chapter".into(),
        notes,
    }]);
    eprintln!(
        "characters ({:?}): {}",
        started.elapsed(),
        characters
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );

    // Part by part, as the app does, each part knowing what the ones before it found.
    let mut terms: Vec<translate::GlossaryEntry> = Vec::new();
    for (i, part) in prompts::split_chapter(&text).into_iter().enumerate() {
        if terms.len() >= translate::TERMS_PER_CHAPTER {
            break;
        }
        let started = Instant::now();
        let prompt = translate::terms_prompt(part, &terms, &characters, to);
        let reply = cloud::generate(&config, &prompt, &cancel, |_| {}).await?;
        let found = translate::parse_terms(&reply, part, &terms, &characters, to);
        eprintln!(
            "--- part {} ({:?}), kept {} of:\n{reply}",
            i + 1,
            started.elapsed(),
            found.len()
        );
        terms.extend(found);
    }
    terms.truncate(translate::TERMS_PER_CHAPTER);
    eprintln!(
        "=== kept {}:\n{}",
        terms.len(),
        translate::format_glossary(&terms)
    );
    Ok(())
}
