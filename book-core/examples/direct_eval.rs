//! Translates a short passage the way the app does with a cloud assistant (chapter notes, the
//! glossary's names and learned terms, then direct translation with story context) and writes it
//! out for a reviewer to judge. Cheap to rerun: notes and glossaries are cached in
//! `<eval>/cache/`, so after a prompt change only the translation requests are made again.
//!
//! cargo run -p book-core --no-default-features --example direct_eval -- \
//!     --eval <dir> --label <run name> --book <slug> [--chapter 2] [--langs ar,fr,ja]
//!     [--start 0] [--count 12] [--model @cf/...] [--size local|cloud] [--draft]
//!     [--instructions "the reader's instructions"]
//!
//! `--model` picks the assistant (Gemma 4 by default); everything it makes is cached per model.
//! `--size local` uses the app's small batches and context for on-device models. `--draft` has
//! the assistant polish machine drafts (m2m100-1.2b on Cloudflare, standing in for NLLB) instead
//! of translating directly.
//!
//! Workers AI models ("@cf/...") need `CF_ACCOUNT_ID` and `CF_API_TOKEN`; other "vendor/model"
//! ids go to OpenRouter with `OPENROUTER_API_KEY`, and bare ids to Google AI Studio with
//! `GEMINI_API_KEY`. Writes
//! `<eval>/runs/<label>/<book>-<chapter>-<lang>.md`.

use book_core::nllb;
use book_core::translate::DraftParagraph;
use serde_json::json;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use book_core::ai::cloud::{self, CloudConfig};
use book_core::ai::prompts::{self, ChapterNotes, ChapterNotesEntry, CharacterNote, Prompt};
use book_core::translate::{self, BatchSize, CleanupContext, GlossaryEntry};
use regex::Regex;
use serde::{Deserialize, Serialize};

const ASSISTANT: &str = "@cf/google/gemma-4-26b-a4b-it";

fn flag(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

fn arg(flag: &str) -> Option<String> {
    let all: Vec<String> = std::env::args().collect();
    all.iter()
        .position(|a| a == flag)
        .and_then(|i| all.get(i + 1).cloned())
}

async fn ask(config: &CloudConfig, prompt: &Prompt) -> Result<String> {
    cloud::generate(config, prompt, &AtomicBool::new(false), |_| {}).await
}

struct Chapter {
    file: String,
    title: String,
    paragraphs: Vec<String>,
}

impl Chapter {
    fn text(&self) -> String {
        self.paragraphs.join("\n")
    }
}

fn load_chapters(dir: &Path) -> Result<Vec<Chapter>> {
    let p = Regex::new(r"(?s)<p[^>]*>(.*?)</p>").unwrap();
    let heading =
        Regex::new(r#"(?s)<h[1-4][^>]*class="chapter-title"[^>]*>(.*?)</h|<h4>(.*?)</h4>"#)
            .unwrap();
    let tag = Regex::new(r"<[^>]+>").unwrap();
    let clean = |s: &str| {
        tag.replace_all(s, "")
            .replace("&amp;", "&")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&nbsp;", " ")
            .trim()
            .to_string()
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "html"))
        .collect();
    files.sort();
    files
        .iter()
        .map(|path| {
            let html = std::fs::read_to_string(path)?;
            let file = path.file_stem().unwrap().to_string_lossy().to_string();
            let title = heading
                .captures(&html)
                .and_then(|c| c.get(1).or(c.get(2)))
                .map(|m| clean(m.as_str()))
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| file.clone());
            let paragraphs = p
                .captures_iter(&html)
                .map(|c| clean(&c[1]))
                .filter(|t| !t.is_empty())
                .collect();
            Ok(Chapter {
                file,
                title,
                paragraphs,
            })
        })
        .collect()
}

async fn cached<T, F>(path: PathBuf, make: F) -> Result<T>
where
    T: Serialize + for<'de> Deserialize<'de>,
    F: std::future::Future<Output = Result<T>>,
{
    if let Ok(json) = std::fs::read_to_string(&path) {
        if let Ok(value) = serde_json::from_str(&json) {
            return Ok(value);
        }
    }
    let value = make.await?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(&path, serde_json::to_string_pretty(&value)?)?;
    Ok(value)
}

/// The chapter's notes the way the app makes them: part by part, combined, characters filtered.
async fn notes(assistant: &CloudConfig, chapter: &Chapter) -> Result<ChapterNotes> {
    let text = chapter.text();
    let mut parts = Vec::new();
    for part in prompts::split_chapter(&text) {
        let reply = ask(assistant, &prompts::chapter_notes(&chapter.title, part)).await?;
        parts.push(prompts::parse_chapter_notes(&reply));
    }
    let mut combined = prompts::combine_chapter_parts(parts);
    combined.characters = prompts::real_characters(combined.characters, &chapter.title, &text);
    Ok(combined)
}

/// The glossary for `to` after reading `chapters` in order: names, then learned terms.
async fn glossary(
    assistant: &CloudConfig,
    chapters: &[Chapter],
    merged: &[Vec<prompts::MergedCharacter>],
    to: &str,
) -> Result<Vec<GlossaryEntry>> {
    let mut glossary: Vec<GlossaryEntry> = Vec::new();
    for (chapter, characters) in chapters.iter().zip(merged) {
        let update = translate::glossary_update(characters, &glossary, &chapter.text(), to);
        glossary.extend(update.ready);
        for names in update.to_translate.chunks(translate::NAMES_PER_PROMPT) {
            let reply = ask(assistant, &translate::name_translation_prompt(names, to)).await?;
            glossary.extend(translate::parse_name_translations(&reply, names, to));
        }
        let text = chapter.text();
        let mut learned = 0;
        for part in prompts::split_chapter(&text) {
            if learned >= translate::TERMS_PER_CHAPTER {
                break;
            }
            let prompt = translate::terms_prompt(part, &glossary, characters, to);
            let reply = ask(assistant, &prompt).await?;
            let found = translate::parse_terms(&reply, part, &glossary, characters, to);
            if std::env::var("DUMP_TERMS").is_ok() {
                let asked = prompt
                    .user
                    .lines()
                    .find(|l| l.starts_with("These capitalized"));
                eprintln!(
                    "--- {to} {}\n{}\nreply:\n{reply}\nkept: {}",
                    chapter.file,
                    asked.unwrap_or("(no candidates)"),
                    found
                        .iter()
                        .map(|e| e.term.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            learned += found.len();
            glossary.extend(found);
        }
    }
    Ok(glossary)
}

#[tokio::main]
async fn main() -> Result<()> {
    let eval: PathBuf = arg("--eval").context("--eval <dir>")?.into();
    let label = arg("--label").context("--label <run name>")?;
    let book = arg("--book").context("--book <slug>")?;
    let number: usize = arg("--chapter").map_or(Ok(2), |n| n.parse())?;
    let langs: Vec<String> = arg("--langs")
        .unwrap_or_else(|| "ar,fr,ja".into())
        .split(',')
        .map(str::to_string)
        .collect();
    let start: usize = arg("--start").map_or(Ok(0), |n| n.parse())?;
    let count: usize = arg("--count").map_or(Ok(12), |n| n.parse())?;

    let model = arg("--model").unwrap_or_else(|| ASSISTANT.into());
    let size = match arg("--size").as_deref() {
        Some("local") => BatchSize::LOCAL,
        Some("whole") => BatchSize::WHOLE,
        _ => BatchSize::CLOUD,
    };
    let draft = flag("--draft");
    let instructions = arg("--instructions").unwrap_or_default();
    // Workers AI models ("@cf/...") on Cloudflare; anything else is a Google AI Studio model,
    // through the same OpenAI-compatible endpoint the app uses for a Gemini key. Drafts always
    // come from Cloudflare.
    let account = std::env::var("CF_ACCOUNT_ID").unwrap_or_default();
    let token = std::env::var("CF_API_TOKEN").unwrap_or_default();
    let assistant = if model.starts_with("@cf/") {
        CloudConfig {
            base_url: format!("https://api.cloudflare.com/client/v4/accounts/{account}/ai/v1"),
            model: model.clone(),
            api_key: Some(
                Some(token.clone())
                    .filter(|t| !t.is_empty())
                    .context("CF_API_TOKEN")?,
            ),
        }
    } else if model.contains('/') {
        CloudConfig {
            base_url: "https://openrouter.ai/api/v1".into(),
            model: model.clone(),
            api_key: Some(std::env::var("OPENROUTER_API_KEY").context("OPENROUTER_API_KEY")?),
        }
    } else {
        CloudConfig {
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai".into(),
            model: model.clone(),
            api_key: Some(std::env::var("GEMINI_API_KEY").context("GEMINI_API_KEY")?),
        }
    };

    let mut chapters = load_chapters(&eval.join("books").join(&book))?;
    chapters.truncate(number);
    // Gemma 4's caches predate this option and stay where they were.
    let cache = if model == ASSISTANT {
        eval.join("cache")
    } else {
        eval.join("cache")
            .join(model.trim_start_matches("@cf/").replace('/', "_"))
    };

    // Notes for every chapter up to this one. The glossary evaluation cached characters only;
    // the summary of the chapter being translated is made here.
    let mut entries: Vec<ChapterNotesEntry> = Vec::new();
    let mut merged = Vec::new();
    for chapter in &chapters {
        let path = cache.join(format!("notes/{book}/{}.json", chapter.file));
        let characters: Vec<CharacterNote> = match std::fs::read_to_string(&path) {
            Ok(json) => serde_json::from_str(&json)?,
            Err(_) => {
                let notes = notes(&assistant, chapter).await?;
                std::fs::create_dir_all(path.parent().unwrap())?;
                std::fs::write(&path, serde_json::to_string_pretty(&notes.characters)?)?;
                notes.characters
            }
        };
        entries.push(ChapterNotesEntry {
            chapter_title: chapter.title.clone(),
            notes: ChapterNotes {
                summary: String::new(),
                characters,
            },
        });
        merged.push(prompts::merge_characters(&entries));
    }
    let chapter = chapters.last().context("no such chapter")?;
    let summary_path = cache.join(format!("summary/{book}/{}.json", chapter.file));
    let summary: String = cached(summary_path, async {
        Ok(notes(&assistant, chapter).await?.summary)
    })
    .await?;
    let characters = merged.last().unwrap();

    let passage: Vec<(usize, String)> = chapter
        .paragraphs
        .iter()
        .cloned()
        .enumerate()
        .skip(start)
        .take(count)
        .collect();
    let out = eval.join("runs").join(&label);
    std::fs::create_dir_all(&out)?;

    for to in &langs {
        let path = cache.join(format!("glossary/{book}/{}/{to}.json", chapter.file));
        let glossary: Vec<GlossaryEntry> =
            cached(path, glossary(&assistant, &chapters, &merged, to)).await?;

        let mut done: BTreeMap<usize, String> = BTreeMap::new();
        if draft {
            let path = cache.join(format!(
                "drafts/{book}/{}/{to}-{start}-{count}.json",
                chapter.file
            ));
            let drafts: Vec<(usize, String, String, Vec<String>)> = cached(
                path,
                m2m100_drafts(&account, &token, &passage, &glossary, to),
            )
            .await?;
            let drafts: Vec<DraftParagraph> = drafts
                .into_iter()
                .map(|(index, source, draft, missing_names)| DraftParagraph {
                    index,
                    source,
                    draft,
                    missing_names,
                })
                .collect();
            for batch in translate::draft_batches(&drafts, size) {
                let polish = |batch: Vec<DraftParagraph>, done: &BTreeMap<usize, String>| {
                    let previous: Vec<String> =
                        done.values().rev().take(3).rev().cloned().collect();
                    let summary = &summary;
                    let assistant = &assistant;
                    let glossary = &glossary;
                    let instructions = &instructions;
                    async move {
                        let context = CleanupContext {
                            summary,
                            previous: &previous,
                            characters,
                            glossary,
                            instructions,
                        };
                        let prompt =
                            translate::cleanup_prompt(&batch, Some("en"), to, &context, size);
                        let reply = ask(assistant, &prompt).await?;
                        anyhow::Ok(translate::parse_cleanup(&reply, &batch, to))
                    }
                };
                let mut finished = polish(batch.clone(), &done).await?;
                if batch.len() > 1 {
                    for slot in finished.iter_mut().filter(|p| !p.cleaned) {
                        let alone: Vec<DraftParagraph> = batch
                            .iter()
                            .filter(|d| d.index == slot.index)
                            .cloned()
                            .collect();
                        if let Some(again) = polish(alone, &done).await?.pop() {
                            if again.cleaned {
                                *slot = again;
                            }
                        }
                    }
                }
                for p in finished {
                    let text = if p.cleaned {
                        p.text
                    } else {
                        format!("(UNPOLISHED DRAFT) {}", p.text)
                    };
                    done.insert(p.index, text);
                }
            }
        }
        for batch in translate::batches(&passage, size)
            .into_iter()
            .filter(|_| !draft)
        {
            let previous: Vec<String> = done.values().rev().take(3).rev().cloned().collect();
            let context = CleanupContext {
                summary: &summary,
                previous: &previous,
                characters,
                glossary: &glossary,
                instructions: &instructions,
            };
            let prompt = |batch: &[(usize, String)]| {
                translate::context_translation_prompt(batch, Some("en"), to, &context, size)
            };
            if std::env::var("DUMP_PROMPT").is_ok() {
                let p = prompt(&batch);
                eprintln!("--- system\n{}\n--- user\n{}", p.system, p.user);
            }
            let reply = ask(&assistant, &prompt(&batch)).await?;
            let mut got = translate::parse_direct(&reply, &batch, to);
            for paragraph in &batch {
                if !got.contains_key(&paragraph.0) {
                    let one = std::slice::from_ref(paragraph);
                    let reply = ask(&assistant, &prompt(one)).await?;
                    let parsed = translate::parse_direct(&reply, one, to);
                    if parsed.is_empty() {
                        eprintln!("{to} [{}] still missing; reply:\n{reply}", paragraph.0);
                    }
                    got.extend(parsed);
                }
            }
            // Checks, and one more try for each paragraph that fails them.
            let problems = translate::translation_problems(&batch, &got, &glossary);
            for (index, notes) in &problems {
                let one: Vec<(usize, String)> =
                    batch.iter().filter(|(i, _)| i == index).cloned().collect();
                let reply = ask(&assistant, &translate::with_problems(prompt(&one), notes)).await?;
                let retry = translate::parse_direct(&reply, &one, to).remove(index);
                let better = retry.as_ref().is_some_and(|r| {
                    translate::retry_is_better(&batch, &got, &glossary, *index, r)
                });
                eprintln!(
                    "{to} [{index}] {notes:?}: retry {}",
                    if better { "kept" } else { "dropped" }
                );
                if better {
                    got.insert(*index, retry.unwrap());
                }
            }
            done.extend(got);
        }

        let used: Vec<GlossaryEntry> = glossary
            .iter()
            .filter(|e| passage.iter().any(|(_, t)| translate::mentions(t, &e.term)))
            .cloned()
            .collect();
        let mut md = format!(
            "# {book} {} → {to} ({model}{}{})\n\nGlossary used:\n{}\n",
            chapter.file,
            if draft { ", draft+polish" } else { ", direct" },
            if matches!(size, BatchSize::LOCAL) {
                ", local size"
            } else {
                ""
            },
            translate::format_glossary(&used)
        );
        for (index, source) in &passage {
            md.push_str(&format!(
                "\n[{index}] {source}\n=> {}\n",
                done.get(index).map_or("(MISSING)", String::as_str)
            ));
        }
        let file = out.join(format!("{book}-{}-{to}.md", chapter.file));
        std::fs::write(&file, md)?;
        eprintln!("wrote {}", file.display());
    }
    Ok(())
}

/// Drafts from m2m100-1.2b on Cloudflare, with the glossary's names written in first as the
/// NLLB path does: `(index, source, draft, names missing from the draft)`.
async fn m2m100_drafts(
    account: &str,
    token: &str,
    passage: &[(usize, String)],
    glossary: &[GlossaryEntry],
    to: &str,
) -> Result<Vec<(usize, String, String, Vec<String>)>> {
    let client = reqwest::Client::new();
    let url = format!(
        "https://api.cloudflare.com/client/v4/accounts/{account}/ai/run/@cf/meta/m2m100-1.2b"
    );
    let mut drafts = Vec::new();
    for (index, source) in passage {
        let named = nllb::write_in_names(source, glossary);
        let reply: serde_json::Value = client
            .post(&url)
            .bearer_auth(token)
            .json(&json!({ "text": named.text, "source_lang": "en", "target_lang": to }))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let text = reply["result"]["translated_text"]
            .as_str()
            .with_context(|| format!("unexpected reply: {reply}"))?
            .trim()
            .to_string();
        let missing = nllb::missing_names(&text, &named.names);
        drafts.push((*index, source.clone(), text, missing));
    }
    Ok(drafts)
}
