//! Measures glossary term learning across several books and target languages, so changes can be
//! judged on more than one chapter. For each book, chapter by chapter in reading order:
//!
//! 1. chapter notes from the assistant, as the app makes them (cached);
//! 2. a reference list of the chapter's world terms from a larger judge model, independent of
//!    the target language (cached);
//! 3. the app's own term learning (`translate::terms_prompt` / `parse_terms`) into each target
//!    language, the glossary growing chapter by chapter (never cached: this is what is measured);
//! 4. each learned term's kind, once per book whatever the language: a world term if it is on
//!    the reference list, otherwise the judge's label (world term, everyday word or name); then
//!    each translation, right or wrong, per language. Both are cached, so an unchanged term gets
//!    the same verdict in every run.
//!
//! Books are folders of `<NN>-<id>.html` chapters in `<eval>/books` (see `fetch_eval_chapters`).
//! Writes `<eval>/runs/<label>/report.md` and `results.json`. Run with:
//! cargo run -p book-core --no-default-features --example glossary_eval -- \
//!     --eval <dir> --label <run name> [--langs ar,fr,ja] [--books a,b] [--repeat 2]
//! (Cloudflare account in `CF_ACCOUNT_ID`, token in `CF_API_TOKEN`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use book_core::ai::cloud::{self, CloudConfig};
use book_core::ai::prompts::{self, ChapterNotes, ChapterNotesEntry, CharacterNote, Prompt};
use book_core::translate::{self, GlossaryEntry};
use book_core::tts::language_name;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// The assistant whose term learning is measured: the small model used for testing.
const ASSISTANT: &str = "@cf/google/gemma-4-26b-a4b-it";
/// A larger model from another family, so it doesn't grade its own kind of output.
const JUDGE: &str = "@cf/openai/gpt-oss-120b";
/// Room for the judge's reasoning, which counts toward the limit.
const JUDGE_TOKENS: usize = 6000;
/// Learned terms judged in one request.
const JUDGE_BATCH: usize = 30;

static REQUESTS: AtomicUsize = AtomicUsize::new(0);

struct Args {
    eval: PathBuf,
    label: String,
    langs: Vec<String>,
    books: Option<Vec<String>>,
    /// Term learning varies from run to run; it is run this many times and the scores pooled.
    repeat: usize,
}

fn args() -> Result<Args> {
    let all: Vec<String> = std::env::args().skip(1).collect();
    let get = |flag: &str| {
        all.iter()
            .position(|a| a == flag)
            .and_then(|i| all.get(i + 1))
            .cloned()
    };
    let list = |s: String| s.split(',').map(str::to_string).collect::<Vec<_>>();
    Ok(Args {
        eval: get("--eval").context("--eval <dir>")?.into(),
        label: get("--label").context("--label <run name>")?,
        langs: get("--langs").map_or_else(|| list("ar,fr,ja".into()), list),
        books: get("--books").map(list),
        repeat: get("--repeat").map_or(Ok(1), |n| n.parse())?,
    })
}

fn cloudflare(model: &str) -> Result<CloudConfig> {
    let account = std::env::var("CF_ACCOUNT_ID").context("CF_ACCOUNT_ID")?;
    Ok(CloudConfig {
        base_url: format!("https://api.cloudflare.com/client/v4/accounts/{account}/ai/v1"),
        model: model.into(),
        api_key: Some(std::env::var("CF_API_TOKEN").context("CF_API_TOKEN")?),
    })
}

async fn ask(config: &CloudConfig, prompt: &Prompt) -> Result<String> {
    REQUESTS.fetch_add(1, Ordering::Relaxed);
    cloud::generate(config, prompt, &AtomicBool::new(false), |_| {}).await
}

struct Chapter {
    file: String,
    title: String,
    text: String,
}

struct Book {
    slug: String,
    chapters: Vec<Chapter>,
}

/// A chapter's text as the app gives it to the assistant: its paragraphs, one per line.
fn chapter_text(html: &str) -> (String, String) {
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
            .replace("&nbsp;", " ")
            .trim()
            .to_string()
    };
    let title = heading
        .captures(html)
        .and_then(|c| c.get(1).or(c.get(2)))
        .map(|m| clean(m.as_str()))
        .unwrap_or_default();
    let text = p
        .captures_iter(html)
        .map(|c| clean(&c[1]))
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    (title, text)
}

fn load_books(eval: &Path, only: &Option<Vec<String>>) -> Result<Vec<Book>> {
    let mut books = Vec::new();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(eval.join("books"))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        let slug = dir.file_name().unwrap().to_string_lossy().to_string();
        if only.as_ref().is_some_and(|only| !only.contains(&slug)) {
            continue;
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "html"))
            .collect();
        files.sort();
        let chapters = files
            .iter()
            .map(|path| {
                let (title, text) = chapter_text(&std::fs::read_to_string(path)?);
                let file = path.file_stem().unwrap().to_string_lossy().to_string();
                Ok(Chapter {
                    title: if title.is_empty() {
                        file.clone()
                    } else {
                        title
                    },
                    file,
                    text,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        books.push(Book { slug, chapters });
    }
    if books.is_empty() {
        bail!("no books in {}", eval.join("books").display());
    }
    Ok(books)
}

/// Reads `path` as JSON, or makes it with `make` and saves it.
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

/// The chapter's characters, the way the app notes them: part by part, combined and filtered.
async fn characters(assistant: &CloudConfig, chapter: &Chapter) -> Result<Vec<CharacterNote>> {
    let mut parts = Vec::new();
    for part in prompts::split_chapter(&chapter.text) {
        let reply = ask(assistant, &prompts::chapter_notes(&chapter.title, part)).await?;
        parts.push(prompts::parse_chapter_notes(&reply));
    }
    let combined = prompts::combine_chapter_parts(parts);
    Ok(prompts::real_characters(
        combined.characters,
        &chapter.title,
        &chapter.text,
    ))
}

/// The judge's list of the chapter's world terms, as the text writes them.
async fn reference_terms(judge: &CloudConfig, chapter: &Chapter) -> Result<Vec<String>> {
    let mut terms: Vec<String> = Vec::new();
    for part in prompts::split_chapter(&chapter.text) {
        let prompt = Prompt {
            system: "You are an expert editor preparing the translation glossary of a novel."
                .into(),
            user: format!(
                "List every term in the text below that belongs to this story's world and that \
                 a translator must write the same way in every chapter: names of places, \
                 countries, organizations, races and species, ranks and titles, kinds of magic \
                 or technology, skills and abilities, special items, creatures, invented words, \
                 and set forms of address. Do not list people's names, or everyday words and \
                 phrases a dictionary translates well. Write each term exactly as the text \
                 writes it, one per line, starting with \"- \". If there are none, write \
                 NONE.\n\n<text>\n{part}\n</text>"
            ),
            max_tokens: JUDGE_TOKENS,
        };
        let reply = ask(judge, &prompt).await?;
        for line in reply.lines() {
            let term = line
                .trim()
                .trim_start_matches(['-', '*', '•'])
                .trim()
                .trim_matches(['"', '“', '”', '*'])
                .trim();
            let new = !terms
                .iter()
                .any(|t| t.to_lowercase() == term.to_lowercase());
            if !term.is_empty() && term != "NONE" && new && translate::mentions(part, term) {
                terms.push(term.to_string());
            }
        }
    }
    Ok(terms)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Learned {
    term: String,
    translation: String,
    chapter: String,
    /// Which of the `--repeat` runs learned it.
    run: usize,
    /// "world", "common" or "name".
    kind: String,
    /// The judge's verdict on the translation.
    right: bool,
}

/// The app's term learning for one chapter into `to`, as `learn_terms` does it.
async fn learn_terms(
    assistant: &CloudConfig,
    chapter: &Chapter,
    glossary: &[GlossaryEntry],
    characters: &[prompts::MergedCharacter],
    to: &str,
) -> Result<Vec<GlossaryEntry>> {
    let mut known = glossary.to_vec();
    let mut terms: Vec<GlossaryEntry> = Vec::new();
    for part in prompts::split_chapter(&chapter.text) {
        if terms.len() >= translate::TERMS_PER_CHAPTER {
            break;
        }
        let prompt = translate::terms_prompt(part, &known, characters, to);
        let reply = ask(assistant, &prompt).await?;
        let found = translate::parse_terms(&reply, part, &known, characters, to);
        known.extend(found.iter().cloned());
        terms.extend(found);
    }
    terms.truncate(translate::TERMS_PER_CHAPTER);
    Ok(terms)
}

/// Up to three lines of the book that use `term`, to show the judge how the story uses it.
fn examples(book: &Book, term: &str) -> Vec<String> {
    book.chapters
        .iter()
        .flat_map(|c| c.text.lines())
        .filter(|line| translate::mentions(line, term))
        .take(3)
        .map(|line| line.chars().take(250).collect())
        .collect()
}

/// Whether `term` is on the reference list, in one form or another.
fn in_reference(reference: &[String], term: &str) -> bool {
    reference.iter().any(|r| {
        r.to_lowercase() == term.to_lowercase()
            || translate::mentions(r, term)
            || translate::mentions(term, r)
    })
}

/// Asks the judge, `JUDGE_BATCH` at a time, one numbered question per item and reads back
/// `<number> | <answer>` lines whose answer matches `answers`.
async fn judge_batches<T: Clone>(
    judge: &CloudConfig,
    items: &[T],
    system: &str,
    question: &str,
    item_text: impl Fn(&T) -> String,
    answers: &str,
) -> Result<Vec<(T, String)>> {
    let line = Regex::new(&format!(r"(?i)^\W*(\d+)\W+({answers})\b")).unwrap();
    let mut verdicts = Vec::new();
    for batch in items.chunks(JUDGE_BATCH) {
        let mut list = String::new();
        for (i, item) in batch.iter().enumerate() {
            list.push_str(&format!("{}. {}", i + 1, item_text(item)));
        }
        let prompt = Prompt {
            system: system.into(),
            user: format!("{question}\n\n{list}"),
            max_tokens: JUDGE_TOKENS,
        };
        let reply = ask(judge, &prompt).await?;
        for caps in reply.lines().filter_map(|l| line.captures(l.trim())) {
            if let Some(item) = caps[1]
                .parse::<usize>()
                .ok()
                .and_then(|n| batch.get(n.wrapping_sub(1)))
            {
                verdicts.push((item.clone(), caps[2].to_lowercase()));
            }
        }
    }
    Ok(verdicts)
}

/// Each term's kind, whatever the target language: "world" when it is on the reference list,
/// otherwise the judge's label for it.
async fn judge_kinds(
    judge: &CloudConfig,
    book: &Book,
    reference: &[String],
    terms: &[String],
    kinds: &mut BTreeMap<String, String>,
) -> Result<()> {
    let mut todo = Vec::new();
    for term in terms {
        if kinds.contains_key(term) {
            continue;
        }
        if in_reference(reference, term) {
            kinds.insert(term.clone(), "world".into());
        } else if !todo.contains(term) {
            todo.push(term.clone());
        }
    }
    let verdicts = judge_batches(
        judge,
        &todo,
        "You are an expert editor preparing the translation glossary of a novel.",
        "These terms were collected for the translation glossary of a novel. Label each:\n\
         world: it belongs to this story's world and must be translated the same way every time \
         (a place, country, organization, race or species, rank or title, kind of magic or \
         technology, skill or ability, special item, creature, invented word or set form of \
         address). An everyday word is still a world term when the story uses it as one of its \
         own ranks, categories or system terms, as the lines it is used in show.\n\
         common: an everyday word or phrase a dictionary translates well.\n\
         name: a person's or animal's name.\n\
         Reply with one line per number, exactly in this form, and nothing else:\n\
         <number> | <world, common or name>",
        |term: &String| {
            let mut text = format!("\"{term}\"\n");
            for line in examples(book, term) {
                text.push_str(&format!("   Used in: \"{line}\"\n"));
            }
            text
        },
        "world|common|name",
    )
    .await?;
    kinds.extend(verdicts);
    Ok(())
}

/// Whether each translation is right, keyed by "term\ttranslation".
async fn judge_translations(
    judge: &CloudConfig,
    book: &Book,
    to: &str,
    pairs: &[(String, String)],
    right: &mut BTreeMap<String, bool>,
) -> Result<()> {
    let language = language_name(to);
    let mut todo: Vec<(String, String)> = Vec::new();
    for pair in pairs {
        if !right.contains_key(&format!("{}\t{}", pair.0, pair.1)) && !todo.contains(pair) {
            todo.push(pair.clone());
        }
    }
    let verdicts = judge_batches(
        judge,
        &todo,
        &format!("You are an expert literary translator into {language}."),
        &format!(
            "These terms and their {language} renderings were collected for the {language} \
             translation glossary of a novel. For each, is the rendering a correct, natural way \
             to write this term in a {language} translation of the novel, given how the story \
             uses it?\n\
             Reply with one line per number, exactly in this form, and nothing else:\n\
             <number> | <right or wrong>"
        ),
        |(term, translation): &(String, String)| {
            let mut text = format!("\"{term}\" → \"{translation}\"\n");
            for line in examples(book, term) {
                text.push_str(&format!("   Used in: \"{line}\"\n"));
            }
            text
        },
        "right|wrong",
    )
    .await?;
    for ((term, translation), verdict) in verdicts {
        right.insert(format!("{term}\t{translation}"), verdict == "right");
    }
    Ok(())
}

fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(path, serde_json::to_string_pretty(value)?)?;
    Ok(())
}

/// Totals over one or more runs; `row` shows the kept count per run.
#[derive(Default, Clone, Serialize)]
struct Score {
    runs: usize,
    kept: usize,
    world: usize,
    common: usize,
    names: usize,
    right: usize,
    reference: usize,
    found: usize,
}

impl Score {
    fn add(&mut self, other: &Score) {
        self.runs += other.runs;
        self.kept += other.kept;
        self.world += other.world;
        self.common += other.common;
        self.names += other.names;
        self.right += other.right;
        self.reference += other.reference;
        self.found += other.found;
    }

    fn row(&self, label: &str, runs: usize) -> String {
        let pct = |a: usize, b: usize| {
            if b == 0 {
                "–".to_string()
            } else {
                format!("{:.0}%", 100.0 * a as f64 / b as f64)
            }
        };
        format!(
            "| {label} | {:.1} | {} | {} | {} | {} | {} |\n",
            self.kept as f64 / runs.max(1) as f64,
            pct(self.world, self.kept),
            pct(self.common, self.kept),
            pct(self.names, self.kept),
            pct(self.right, self.kept),
            pct(self.found, self.reference),
        )
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = args()?;
    let assistant = cloudflare(ASSISTANT)?;
    let judge = cloudflare(JUDGE)?;
    let books = load_books(&args.eval, &args.books)?;
    let cache = args.eval.join("cache");
    let started = Instant::now();

    let mut results = serde_json::Map::new();
    let mut report = format!(
        "# Glossary terms: {}\n\nAssistant `{ASSISTANT}`, judge `{JUDGE}`, {} run(s) pooled. \
         Kept: terms added to the glossary per run. World / everyday / names: what kind of term \
         they are, decided once per book (on the judge's reference list, or else the judge's \
         label). Right: translations the judge accepts, of all kept. Recall: share of the \
         reference list the glossary got.\n\n",
        args.label, args.repeat
    );
    let header =
        "| | Kept | World | Everyday | Names | Right | Recall |\n|---|---|---|---|---|---|---|\n";
    let mut by_language: BTreeMap<String, Score> = BTreeMap::new();
    let mut by_run: BTreeMap<usize, Score> = BTreeMap::new();
    let mut book_rows = String::new();
    let mut learned_lists = String::new();

    for book in &books {
        eprintln!("== {} ({} chapters)", book.slug, book.chapters.len());
        // Notes and the reference list don't change between runs: made once and cached.
        let mut reference: Vec<String> = Vec::new();
        let mut merged_by_chapter = Vec::new();
        let mut entries: Vec<ChapterNotesEntry> = Vec::new();
        for chapter in &book.chapters {
            let notes_path = cache.join(format!("notes/{}/{}.json", book.slug, chapter.file));
            let characters: Vec<CharacterNote> =
                cached(notes_path, characters(&assistant, chapter)).await?;
            let ref_path = cache.join(format!("reference/{}/{}.json", book.slug, chapter.file));
            let chapter_reference: Vec<String> =
                cached(ref_path, reference_terms(&judge, chapter)).await?;
            for term in chapter_reference {
                if !reference
                    .iter()
                    .any(|r| r.to_lowercase() == term.to_lowercase())
                {
                    reference.push(term);
                }
            }
            entries.push(ChapterNotesEntry {
                chapter_title: chapter.title.clone(),
                notes: ChapterNotes {
                    summary: String::new(),
                    characters,
                },
            });
            merged_by_chapter.push(prompts::merge_characters(&entries));
        }

        // Term learning, chapter by chapter, every language at once, `repeat` times. Saved as
        // soon as it's done, so a run stopped later (by a rate limit, say) picks up from here.
        let learned_path = args
            .eval
            .join(format!("runs/{}/learned/{}.json", args.label, book.slug));
        let mut learned: BTreeMap<String, Vec<Learned>> = read_json(&learned_path);
        let complete = args.langs.iter().all(|to| {
            (0..args.repeat).all(|run| {
                learned
                    .get(to)
                    .is_some_and(|list| list.iter().any(|l| l.run == run))
            })
        });
        if complete {
            eprintln!("   learned terms from an earlier attempt of this run");
        } else {
            learned.clear();
            for run in 0..args.repeat {
                let mut glossaries: BTreeMap<&str, Vec<GlossaryEntry>> = BTreeMap::new();
                for (chapter, merged) in book.chapters.iter().zip(&merged_by_chapter) {
                    let runs = args.langs.iter().map(|to| {
                        let glossary = glossaries.get(to.as_str()).cloned().unwrap_or_default();
                        let assistant = &assistant;
                        async move {
                            let terms =
                                learn_terms(assistant, chapter, &glossary, merged, to).await;
                            (to.as_str(), terms)
                        }
                    });
                    for (to, terms) in futures::future::join_all(runs).await {
                        let terms = terms?;
                        eprintln!("   run {} {} {to}: +{}", run + 1, chapter.file, terms.len());
                        learned
                            .entry(to.to_string())
                            .or_default()
                            .extend(terms.iter().map(|t| Learned {
                                term: t.term.clone(),
                                translation: t.translation.clone(),
                                chapter: chapter.file.clone(),
                                run,
                                kind: String::new(),
                                right: false,
                            }));
                        glossaries.entry(to).or_default().extend(terms);
                    }
                }
            }
            write_json(&learned_path, &learned)?;
        }

        let kinds_path = cache.join(format!("verdicts/{}/kinds.json", book.slug));
        let mut kinds: BTreeMap<String, String> = read_json(&kinds_path);
        let all_terms: Vec<String> = learned.values().flatten().map(|l| l.term.clone()).collect();
        judge_kinds(&judge, book, &reference, &all_terms, &mut kinds).await?;
        write_json(&kinds_path, &kinds)?;

        let mut book_json = serde_json::Map::new();
        for to in &args.langs {
            let list = learned.entry(to.clone()).or_default();
            let right_path = cache.join(format!("verdicts/{}/{to}.json", book.slug));
            let mut right: BTreeMap<String, bool> = read_json(&right_path);
            let pairs: Vec<(String, String)> = list
                .iter()
                .map(|l| (l.term.clone(), l.translation.clone()))
                .collect();
            judge_translations(&judge, book, to, &pairs, &mut right).await?;
            write_json(&right_path, &right)?;

            let mut score = Score::default();
            for run in 0..args.repeat {
                let mut run_score = Score {
                    runs: 1,
                    reference: reference.len(),
                    ..Score::default()
                };
                let mut run_terms: Vec<Learned> = Vec::new();
                for item in list.iter_mut().filter(|l| l.run == run) {
                    item.kind = kinds.get(&item.term).cloned().unwrap_or_default();
                    item.right = right
                        .get(&format!("{}\t{}", item.term, item.translation))
                        .copied()
                        .unwrap_or(false);
                    run_score.kept += 1;
                    match item.kind.as_str() {
                        "world" => run_score.world += 1,
                        "common" => run_score.common += 1,
                        "name" => run_score.names += 1,
                        _ => {}
                    }
                    run_score.right += item.right as usize;
                    run_terms.push(item.clone());
                }
                run_score.found = reference
                    .iter()
                    .filter(|r| {
                        run_terms
                            .iter()
                            .any(|l| in_reference(&[(*r).clone()], &l.term))
                    })
                    .count();
                score.add(&run_score);
                by_run.entry(run).or_default().add(&run_score);
            }
            book_rows.push_str(&score.row(&format!("{} → {to}", book.slug), args.repeat));
            by_language.entry(to.clone()).or_default().add(&score);

            learned_lists.push_str(&format!("\n### {} → {to} (run 1)\n\n", book.slug));
            for item in list.iter().filter(|l| l.run == 0) {
                let mark = match (item.kind.as_str(), item.right) {
                    ("world", true) => "✓",
                    ("world", false) => "✗ translation",
                    ("common", _) => "– everyday",
                    ("name", _) => "– name",
                    _ => "?",
                };
                learned_lists.push_str(&format!(
                    "- {} = {} ({}) {mark}\n",
                    item.term, item.translation, item.chapter
                ));
            }
            book_json.insert(to.clone(), json!({ "score": score, "learned": list }));
        }
        book_json.insert("reference".into(), json!(reference));
        results.insert(book.slug.clone(), book_json.into());
    }

    let mut overall = Score::default();
    report.push_str("## By language\n\n");
    report.push_str(header);
    for (to, score) in &by_language {
        report.push_str(&score.row(to, args.repeat * books.len()));
        overall.add(score);
    }
    let per_run = args.repeat * books.len() * args.langs.len();
    report.push_str(&overall.row("**all**", per_run));
    if args.repeat > 1 {
        report.push_str("\n## By run (how much runs of the same code differ)\n\n");
        report.push_str(header);
        for (run, score) in &by_run {
            let label = format!("run {}", run + 1);
            report.push_str(&score.row(&label, books.len() * args.langs.len()));
        }
    }
    report.push_str("\n## By book\n\n");
    report.push_str(header);
    report.push_str(&book_rows);
    report.push_str(&format!(
        "\nKept is per book and language. {} requests in {:.0} s (cached notes, references and \
         verdicts aren't asked again).\n",
        REQUESTS.load(Ordering::Relaxed),
        started.elapsed().as_secs_f64()
    ));
    report.push_str("\n## Learned terms\n");
    report.push_str(&learned_lists);

    let out = args.eval.join("runs").join(&args.label);
    std::fs::create_dir_all(&out)?;
    std::fs::write(out.join("report.md"), &report)?;
    write_json(
        &out.join("results.json"),
        &serde_json::Value::Object(results),
    )?;
    println!(
        "{}",
        report.split("\n## Learned terms").next().unwrap_or(&report)
    );
    eprintln!("wrote {}", out.display());
    Ok(())
}
