//! Compares ways of translating the same passage of a real chapter, with the same glossary and
//! story context, on the on-device model:
//!
//! - nllb:     the NLLB draft alone
//! - pipeline: the NLLB draft polished by the assistant (what the app does)
//! - direct:   the assistant translating directly with the same story context
//! - plain:    the assistant translating directly without context (the old way)
//!
//! Run with:
//! cargo run --release -p book-core --example translation_eval -- \
//!     --chapter <chapter.html> --db <copy of books.db> --out <dir> --to fr [--gpu]
//!     [--start 400 --count 24]
//!
//! With `--draft cloudflare` the drafts come from m2m100-1.2b on Cloudflare Workers AI instead of
//! the local NLLB model (account in `CF_ACCOUNT_ID`, token in `CF_API_TOKEN`): a fast stand-in
//! while experimenting, not the same model the app uses.
//!
//! With `--cloud <model>` the assistant is that cloud model instead: a Workers AI model such as
//! `@cf/google/gemma-4-26b-a4b-it` on the Cloudflare account above, or else a Gemini model
//! (key in `GEMINI_API_KEY`),
//! with the larger batches the app sends to cloud models.
//!
//! Chapter notes are read once per assistant (as the app would) and cached in
//! `<out>/<assistant>/notes.json`. Writes `<out>/<assistant>/<to>/results.json`, a blind
//! `blind.md` beside it with each paragraph's versions shuffled, and the key to it in `key.json`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use anyhow::{Context, Result};
use book_core::ai::cloud::{self, CloudConfig};
use book_core::ai::prompts::{self, ChapterNotes, ChapterNotesEntry, Prompt};
use book_core::ai::{self, local::LocalLlm};
use book_core::nllb::{self, NllbEngine};
use book_core::translate::{self, BatchSize, CleanupContext, DraftParagraph, GlossaryEntry};
use regex::Regex;
use serde_json::json;

const SOURCE: &str = "lnori";
const BOOK: &str = "12040/re-zero-starting-life-in-another-world-vol-1";
/// Chapters before the evaluated one whose stored notes count as the story so far.
const EARLIER: &[(&str, &str)] = &[("page10", "Prologue"), ("page11", "Chapter 1")];
const TITLE: &str = "Chapter 2";
const SYSTEMS: &[&str] = &["nllb", "pipeline", "direct", "plain"];

struct Args {
    chapter: PathBuf,
    db: String,
    out: PathBuf,
    to: String,
    gpu: bool,
    cloud: Option<String>,
    cloud_draft: bool,
    start: usize,
    count: usize,
}

fn args() -> Result<Args> {
    let all: Vec<String> = std::env::args().skip(1).collect();
    let get = |flag: &str| {
        all.iter()
            .position(|a| a == flag)
            .and_then(|i| all.get(i + 1).cloned())
    };
    Ok(Args {
        chapter: get("--chapter").context("--chapter")?.into(),
        db: get("--db").context("--db")?,
        out: get("--out").context("--out")?.into(),
        to: get("--to").unwrap_or_else(|| "fr".into()),
        gpu: all.iter().any(|a| a == "--gpu"),
        cloud: get("--cloud"),
        cloud_draft: get("--draft").as_deref() == Some("cloudflare"),
        start: get("--start").map_or(Ok(400), |s| s.parse())?,
        count: get("--count").map_or(Ok(24), |s| s.parse())?,
    })
}

/// The chapter's paragraphs, as the reader shows them.
fn paragraphs(html: &str) -> Vec<String> {
    let p = Regex::new(r"(?s)<p[^>]*>(.*?)</p>").unwrap();
    let tag = Regex::new(r"<[^>]+>").unwrap();
    p.captures_iter(html)
        .map(|c| {
            let text = tag.replace_all(&c[1], "");
            text.replace("&amp;", "&")
                .replace("&quot;", "\"")
                .replace("&#39;", "'")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&nbsp;", " ")
                .trim()
                .to_string()
        })
        .filter(|t| !t.is_empty())
        .collect()
}

/// The reading assistant: the on-device model or a cloud one.
enum Assistant {
    Local(LocalLlm),
    Cloud(CloudConfig, tokio::runtime::Runtime),
}

impl Assistant {
    fn name(&self) -> String {
        match self {
            Assistant::Local(_) => "local".into(),
            Assistant::Cloud(config, _) => {
                config.model.trim_start_matches("@cf/").replace('/', "_")
            }
        }
    }

    fn size(&self) -> BatchSize {
        match self {
            Assistant::Local(_) => BatchSize::LOCAL,
            Assistant::Cloud(..) => BatchSize::CLOUD,
        }
    }
}

fn generate(llm: &Assistant, prompt: &Prompt) -> Result<String> {
    let cancel = AtomicBool::new(false);
    match llm {
        Assistant::Local(llm) => llm.generate(
            &prompt.system,
            &prompt.user,
            prompt.max_tokens,
            &cancel,
            |_| {},
        ),
        // The free tier allows 15 requests a minute: wait out a rate limit and try again.
        Assistant::Cloud(config, rt) => {
            let mut tries = 0;
            loop {
                match rt.block_on(cloud::generate(config, prompt, &cancel, |_| {})) {
                    Err(e) if e.to_string().contains("429") && tries < 8 => {
                        tries += 1;
                        eprintln!("rate limited, waiting");
                        std::thread::sleep(std::time::Duration::from_secs(15));
                    }
                    result => return result,
                }
            }
        }
    }
}

/// The chapter's notes, read the way the app reads them, cached between runs.
fn chapter_notes(llm: &Assistant, text: &str, cache: &Path) -> Result<ChapterNotes> {
    if let Ok(json) = std::fs::read_to_string(cache) {
        let cached: serde_json::Value = serde_json::from_str(&json)?;
        return Ok(ChapterNotes {
            summary: cached["summary"].as_str().unwrap_or_default().to_string(),
            characters: serde_json::from_value(cached["characters"].clone())?,
        });
    }
    let parts = prompts::split_chapter(text);
    let total = parts.len();
    let mut notes = Vec::new();
    for (i, part) in parts.into_iter().enumerate() {
        eprintln!("reading part {} of {total}", i + 1);
        let reply = generate(llm, &prompts::chapter_notes(TITLE, part))?;
        notes.push(prompts::parse_chapter_notes(&reply));
    }
    let mut combined = prompts::combine_chapter_parts(notes);
    combined.characters = prompts::real_characters(combined.characters, TITLE, text);
    if total > 1 {
        let reply = generate(llm, &prompts::condense_summary(TITLE, &combined.summary))?;
        combined.summary = reply.trim().to_string();
    }
    let cached = json!({ "summary": combined.summary, "characters": combined.characters });
    std::fs::write(cache, serde_json::to_string_pretty(&cached)?)?;
    Ok(combined)
}

/// The glossary the app would fill in for `to`.
fn glossary(
    llm: &Assistant,
    characters: &[prompts::MergedCharacter],
    to: &str,
) -> Result<Vec<GlossaryEntry>> {
    let update = translate::glossary_update(characters, &[], "", to);
    let mut entries = update.ready;
    for names in update.to_translate.chunks(translate::NAMES_PER_PROMPT) {
        let reply = generate(llm, &translate::name_translation_prompt(names, to))?;
        entries.extend(translate::parse_name_translations(&reply, names, to));
    }
    Ok(entries)
}

/// Builds the prompt for a batch of `(block index, text)` paragraphs.
type PromptFor<'a> = dyn Fn(&[(usize, String)]) -> Prompt + 'a;

/// Translations from a numbered reply, keeping those that came back in the target language;
/// what's missing is asked again on its own.
fn direct(
    llm: &Assistant,
    batch: &[(usize, String)],
    to: &str,
    prompt_for: &PromptFor,
) -> Result<HashMap<usize, String>> {
    let ask = |batch: &[(usize, String)]| -> Result<HashMap<usize, String>> {
        let reply = generate(llm, &prompt_for(batch))?;
        let mut parsed = translate::parse_translation(&reply, batch);
        parsed.retain(|i, text| {
            batch
                .iter()
                .find(|(j, _)| j == i)
                .is_some_and(|(_, source)| translate::looks_translated(source, text, to))
        });
        Ok(parsed)
    };
    let mut done = ask(batch)?;
    if batch.len() > 1 {
        for paragraph in batch {
            if let std::collections::hash_map::Entry::Vacant(slot) = done.entry(paragraph.0) {
                if let Some(text) = ask(std::slice::from_ref(paragraph))?.remove(&paragraph.0) {
                    slot.insert(text);
                }
            }
        }
    }
    Ok(done)
}

/// The last few finished paragraphs before `index`, oldest first.
fn before(done: &BTreeMap<usize, String>, index: usize) -> Vec<String> {
    let mut previous: Vec<String> = done
        .range(..index)
        .rev()
        .take(3)
        .map(|(_, t)| t.clone())
        .collect();
    previous.reverse();
    previous
}

/// Drafts from m2m100-1.2b on Cloudflare Workers AI, a few paragraphs at a time, with the
/// glossary's names written in first, as the NLLB path does.
async fn cloudflare_drafts(
    account: &str,
    token: &str,
    passage: &[(usize, String)],
    glossary: &[GlossaryEntry],
    from: &str,
    to: &str,
) -> Result<Vec<DraftParagraph>> {
    let client = reqwest::Client::new();
    let url = format!(
        "https://api.cloudflare.com/client/v4/accounts/{account}/ai/run/@cf/meta/m2m100-1.2b"
    );
    let one = |source: String| {
        let (client, url) = (client.clone(), url.clone());
        let named = nllb::write_in_names(&source, glossary);
        async move {
            let reply: serde_json::Value = client
                .post(&url)
                .bearer_auth(token)
                .json(&json!({ "text": named.text, "source_lang": from, "target_lang": to }))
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
            anyhow::Ok((text, missing))
        }
    };
    let mut drafts = Vec::new();
    for chunk in passage.chunks(8) {
        let out = futures::future::join_all(chunk.iter().map(|(_, t)| one(t.clone()))).await;
        for ((index, source), result) in chunk.iter().zip(out) {
            let (draft, missing_names) = result?;
            drafts.push(DraftParagraph {
                index: *index,
                source: source.clone(),
                draft,
                missing_names,
            });
        }
    }
    Ok(drafts)
}

/// A small deterministic shuffle, so the blind file is the same on every run.
fn shuffled(n: usize, seed: &mut u64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        order.swap(i, (*seed >> 33) as usize % (i + 1));
    }
    order
}

fn main() -> Result<()> {
    let args = args()?;
    let html = std::fs::read_to_string(&args.chapter)?;
    let all = paragraphs(&html);
    let passage: Vec<(usize, String)> = all
        .iter()
        .enumerate()
        .skip(args.start)
        .take(args.count)
        .map(|(i, t)| (i, t.clone()))
        .collect();
    let to = args.to.as_str();
    let from = "en";

    let llm = match &args.cloud {
        Some(model) => Assistant::Cloud(
            // Workers AI models (`@cf/...`) run on the Cloudflare account; the rest on Gemini.
            if model.starts_with("@cf/") {
                let account = std::env::var("CF_ACCOUNT_ID").context("CF_ACCOUNT_ID")?;
                CloudConfig {
                    base_url: format!(
                        "https://api.cloudflare.com/client/v4/accounts/{account}/ai/v1"
                    ),
                    model: model.clone(),
                    api_key: Some(std::env::var("CF_API_TOKEN").context("CF_API_TOKEN")?),
                }
            } else {
                CloudConfig {
                    base_url: "https://generativelanguage.googleapis.com/v1beta/openai".into(),
                    model: model.clone(),
                    api_key: Some(std::env::var("GEMINI_API_KEY").context("GEMINI_API_KEY")?),
                }
            },
            tokio::runtime::Runtime::new()?,
        ),
        None => Assistant::Local(LocalLlm::load(
            &ai::model_path(ai::model_info(ai::DEFAULT_MODEL_ID).unwrap()),
            args.gpu,
        )?),
    };
    let size = llm.size();
    let base = args.out.join(if args.cloud_draft {
        format!("{}+m2m100", llm.name())
    } else {
        llm.name()
    });
    let out = base.join(format!("{}-{}", args.to, args.start));
    std::fs::create_dir_all(&out)?;
    let rt = tokio::runtime::Runtime::new()?;
    let earlier = rt.block_on(async {
        let db = book_core::Database::new(book_core::DatabaseMode::Local {
            path: args.db.clone(),
        })
        .await?;
        anyhow::Ok(db.get_chapter_notes(SOURCE, BOOK).await?)
    })?;

    let notes = chapter_notes(&llm, &all.join("\n\n"), &base.join("notes.json"))?;
    let mut entries: Vec<ChapterNotesEntry> = EARLIER
        .iter()
        .filter_map(|(id, title)| {
            Some(ChapterNotesEntry {
                chapter_title: title.to_string(),
                notes: earlier.get(*id)?.clone(),
            })
        })
        .collect();
    let recap = entries
        .iter()
        .map(|e| e.notes.summary.clone())
        .collect::<Vec<_>>()
        .join(" ");
    entries.push(ChapterNotesEntry {
        chapter_title: TITLE.into(),
        notes: notes.clone(),
    });
    let characters = prompts::merge_characters(&entries);
    let summary = format!("{recap}\n\n{}", notes.summary);

    let started = Instant::now();
    let glossary = glossary(&llm, &characters, to)?;
    let glossary_secs = started.elapsed().as_secs_f32();
    eprintln!(
        "glossary ({glossary_secs:.0}s):\n{}",
        translate::format_glossary(&glossary)
    );

    let batches = translate::batches(&passage, size);
    let mut results: HashMap<&str, BTreeMap<usize, String>> = HashMap::new();
    let mut seconds: HashMap<&str, f32> = HashMap::new();
    let mut unpolished = 0;

    // Drafts, then the pipeline's polish on top of them.
    let mut drafts: Vec<DraftParagraph> = Vec::new();
    let started = Instant::now();
    if args.cloud_draft {
        let account = std::env::var("CF_ACCOUNT_ID").context("CF_ACCOUNT_ID")?;
        let token = std::env::var("CF_API_TOKEN").context("CF_API_TOKEN")?;
        let out = rt.block_on(cloudflare_drafts(
            &account, &token, &passage, &glossary, from, to,
        ))?;
        drafts.extend(out);
    } else {
        let model = nllb::MODELS
            .iter()
            .filter(|m| nllb::is_downloaded(m))
            .max_by_key(|m| m.size_bytes())
            .context("no NLLB model downloaded")?;
        let engine = NllbEngine::new();
        for batch in &batches {
            let texts: Vec<String> = batch.iter().map(|(_, t)| t.clone()).collect();
            let out =
                engine.translate(model, &texts, &glossary, from, to, &AtomicBool::new(false))?;
            for ((index, source), draft) in batch.iter().zip(out) {
                drafts.push(DraftParagraph {
                    index: *index,
                    source: source.clone(),
                    draft: draft.text,
                    missing_names: draft.missing_names,
                });
            }
        }
    }
    seconds.insert("nllb", started.elapsed().as_secs_f32());
    results.insert(
        "nllb",
        drafts.iter().map(|d| (d.index, d.draft.clone())).collect(),
    );

    let started = Instant::now();
    let mut polished: BTreeMap<usize, String> = BTreeMap::new();
    for batch in &batches {
        let batch_drafts: Vec<DraftParagraph> = drafts
            .iter()
            .filter(|d| batch.iter().any(|(i, _)| *i == d.index))
            .cloned()
            .collect();
        let polish = |drafts: &[DraftParagraph], done: &BTreeMap<usize, String>| {
            let previous = before(done, drafts[0].index);
            let context = CleanupContext {
                summary: &summary,
                previous: &previous,
                characters: &characters,
                glossary: &glossary,
                instructions: "",
            };
            let prompt = translate::cleanup_prompt(drafts, Some(from), to, &context, size);
            anyhow::Ok(translate::parse_cleanup(
                &generate(&llm, &prompt)?,
                drafts,
                to,
            ))
        };
        let mut finished = polish(&batch_drafts, &polished)?;
        if batch_drafts.len() > 1 {
            for slot in finished.iter_mut().filter(|p| !p.cleaned) {
                let alone: Vec<DraftParagraph> = batch_drafts
                    .iter()
                    .filter(|d| d.index == slot.index)
                    .cloned()
                    .collect();
                if let Some(again) = polish(&alone, &polished)?.pop() {
                    if again.cleaned {
                        *slot = again;
                    }
                }
            }
        }
        unpolished += finished.iter().filter(|p| !p.cleaned).count();
        polished.extend(finished.into_iter().map(|p| (p.index, p.text)));
        eprintln!("pipeline: {} of {}", polished.len(), passage.len());
    }
    seconds.insert(
        "pipeline",
        seconds["nllb"] + started.elapsed().as_secs_f32(),
    );
    results.insert("pipeline", polished);

    // The assistant alone, with and without the story context.
    for system in ["direct", "plain"] {
        let started = Instant::now();
        let mut done: BTreeMap<usize, String> = BTreeMap::new();
        for batch in &batches {
            let previous = before(&done, batch[0].0);
            let prompt_for = |batch: &[(usize, String)]| {
                if system == "plain" {
                    return translate::translation_prompt(batch, Some(from), to, &glossary);
                }
                let context = CleanupContext {
                    summary: &summary,
                    previous: &previous,
                    characters: &characters,
                    glossary: &glossary,
                    instructions: "",
                };
                translate::context_translation_prompt(batch, Some(from), to, &context, size)
            };
            done.extend(direct(&llm, batch, to, &prompt_for)?);
            eprintln!("{system}: {} of {}", done.len(), passage.len());
        }
        seconds.insert(system, started.elapsed().as_secs_f32());
        results.insert(system, done);
    }

    // Checks that need no judge: paragraphs missing, and glossary names lost.
    let mut checks = serde_json::Map::new();
    for system in SYSTEMS {
        let done = &results[system];
        let mut missing = 0;
        let mut names_expected = 0;
        let mut names_lost = Vec::new();
        for (index, source) in &passage {
            let Some(text) = done.get(index).filter(|t| !t.trim().is_empty()) else {
                missing += 1;
                continue;
            };
            let names: Vec<String> = glossary
                .iter()
                .filter(|e| e.is_used() && source.contains(&e.term))
                .map(|e| e.translation.clone())
                .collect();
            names_expected += names.len();
            names_lost.extend(nllb::missing_names(text, &names));
        }
        checks.insert(
            system.to_string(),
            json!({
                "seconds": seconds[system],
                "missing_paragraphs": missing,
                "names_expected": names_expected,
                "names_lost": names_lost,
            }),
        );
    }
    let checks = serde_json::Value::Object(checks);
    eprintln!("{}", serde_json::to_string_pretty(&checks)?);

    let rows: Vec<serde_json::Value> = passage
        .iter()
        .map(|(index, source)| {
            let mut row = json!({ "index": index, "source": source });
            for system in SYSTEMS {
                row[system] = json!(results[system].get(index).cloned().unwrap_or_default());
            }
            row
        })
        .collect();
    std::fs::write(
        out.join("results.json"),
        serde_json::to_string_pretty(&json!({
            "to": to,
            "glossary": translate::format_glossary(&glossary),
            "characters": characters.iter().map(|c| json!({"name": c.name, "gender": c.gender.as_str()})).collect::<Vec<_>>(),
            "unpolished": unpolished,
            "glossary_seconds": glossary_secs,
            "checks": checks,
            "rows": rows,
        }))?,
    )?;

    // The blind file: each paragraph's versions under shuffled letters.
    let mut seed = 0x5eed_u64 ^ to.bytes().fold(0, |h, b| h * 31 + b as u64);
    let mut blind = format!("# Blind comparison, English → {to}\n\n");
    let mut key = Vec::new();
    for (n, (index, source)) in passage.iter().enumerate() {
        let order = shuffled(SYSTEMS.len(), &mut seed);
        blind.push_str(&format!("## {}\n\n**Source:** {source}\n\n", n + 1));
        let mut letters = serde_json::Map::new();
        for (slot, &system) in order.iter().enumerate() {
            let letter = (b'A' + slot as u8) as char;
            let text = results[SYSTEMS[system]]
                .get(index)
                .cloned()
                .unwrap_or_default();
            blind.push_str(&format!("**{letter}:** {text}\n\n"));
            letters.insert(letter.to_string(), json!(SYSTEMS[system]));
        }
        key.push(serde_json::Value::Object(letters));
    }
    std::fs::write(out.join("blind.md"), blind)?;
    std::fs::write(out.join("key.json"), serde_json::to_string_pretty(&key)?)?;
    eprintln!("wrote {}", out.display());
    Ok(())
}
