//! Prompt construction and output parsing. Small local models follow simple,
//! rigid formats best, so every prompt asks for plain labelled sections.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// A system prompt, user prompt and reply length limit, ready for any backend.
#[derive(Debug, Clone)]
pub struct Prompt {
    pub system: String,
    pub user: String,
    pub max_tokens: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct CharacterNote {
    pub name: String,
    pub note: String,
    /// The name exactly as the chapter writes it, when that differs from `name`: 林雷 for
    /// "Lin Lei". Empty when the text writes it as `name`. Translation finds names by this.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub original: String,
    #[serde(default)]
    pub gender: Gender,
}

impl CharacterNote {
    /// How the chapter text spells this name.
    pub fn spelling_in_text(&self) -> &str {
        if self.original.is_empty() {
            &self.name
        } else {
            &self.original
        }
    }
}

/// A character's gender as the text gives it. Translation into gendered languages needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Gender {
    #[default]
    Unknown,
    Male,
    Female,
}

impl Gender {
    /// Reads the words models use for it: "he", "female", "M". `None` when it isn't one.
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word.trim().to_lowercase().as_str() {
            "he" | "him" | "male" | "m" | "man" | "boy" => Gender::Male,
            "she" | "her" | "female" | "f" | "woman" | "girl" => Gender::Female,
            "unknown" | "?" | "unclear" | "they" | "n/a" | "none" => Gender::Unknown,
            _ => return None,
        })
    }

    /// The word stored for it, which `parse` reads back.
    pub fn as_str(self) -> &'static str {
        match self {
            Gender::Unknown => "unknown",
            Gender::Male => "male",
            Gender::Female => "female",
        }
    }

    /// Combines two readings of one person: a known gender beats an unknown one.
    pub fn or(self, other: Gender) -> Gender {
        if self == Gender::Unknown {
            other
        } else {
            self
        }
    }
}

/// Whether a text is mostly in a script without capital letters (Chinese, Japanese, Arabic...),
/// where names can't be told apart by spelling.
pub fn is_caseless(text: &str) -> bool {
    let (mut cased, mut caseless) = (0usize, 0usize);
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        if c.is_uppercase() || c.is_lowercase() {
            cased += 1;
        } else {
            caseless += 1;
        }
    }
    caseless > cased
}

/// Whether a name starts the way names do: with a capital, or in a script without capitals.
fn starts_like_a_name(name: &str) -> bool {
    name.chars()
        .next()
        .is_some_and(|c| c.is_uppercase() || (c.is_alphabetic() && !c.is_lowercase()))
}

/// What one pass over a chapter produces; stored per chapter.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChapterNotes {
    pub summary: String,
    pub characters: Vec<CharacterNote>,
}

/// Bump when chapter notes get meaningfully better, so older ones are redone. Version 2 is the
/// first to read long chapters whole; before it most of their characters were missed. Version 3
/// filters out entries that aren't people. Version 4 records each character's gender and how the
/// text spells their name, and keeps characters in scripts without capitals.
pub const NOTES_VERSION: i64 = 4;
/// The oldest notes the reading assistant uses as they are. Version 4 only added what
/// translation needs, so the assistant doesn't reread chapters for it; translation asks for
/// `NOTES_VERSION`.
pub const ASSISTANT_NOTES_VERSION: i64 = 3;
/// Notes from this version on only need filtering again when outdated, not rereading.
pub const FIRST_WHOLE_CHAPTER_VERSION: i64 = 2;

/// A stored chapter's notes, in reading order, for the book-level prompts.
#[derive(Debug, Clone)]
pub struct ChapterNotesEntry {
    pub chapter_title: String,
    pub notes: ChapterNotes,
}

const SYSTEM: &str =
    "You are a careful reading assistant for novels. Use only the text you are given. \
Never invent events, names or details, and never guess what happens later.";

/// Rough characters-per-token for English prose; used to keep book-level prompts in budget.
const CHARS_PER_TOKEN: usize = 4;
const NOTES_BUDGET_TOKENS: usize = 5000;

/// Most names suggested to the model for one chapter.
const MAX_NAME_HINTS: usize = 20;

/// Capitalized words that are not names, even in the middle of a sentence.
const NOT_NAMES: &[&str] = &[
    "I",
    "Mr",
    "Mrs",
    "Ms",
    "Dr",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
    "God",
    "OK",
    "Okay",
];

/// Finds likely names by spelling alone: capitalized words that also occur mid-sentence, where
/// capitals aren't just grammar. Small models tend to report only the main character when asked
/// to recall names themselves, but they do describe the names they're handed.
pub fn candidate_names(text: &str) -> Vec<String> {
    let stats = word_stats(text);
    candidate_spellings(text)
        .into_iter()
        .filter(|name| names_someone(name, &stats))
        .collect()
}

/// How one word is written across a text.
#[derive(Debug, Clone, Copy, Default)]
struct WordStats {
    /// Capitalized where grammar doesn't call for it.
    mid_sentence_capitals: usize,
    lowercase: usize,
}

/// Counts how each word is written, keyed by its lowercase form.
fn word_stats(text: &str) -> HashMap<String, WordStats> {
    let mut stats: HashMap<String, WordStats> = HashMap::new();
    for line in text.lines() {
        let mut sentence_start = true;
        for raw in line.split_whitespace() {
            let word = raw.trim_matches(|c: char| !c.is_alphanumeric());
            let word = word
                .strip_suffix("'s")
                .or_else(|| word.strip_suffix("’s"))
                .unwrap_or(word);
            if let Some(first) = word.chars().next() {
                let opens_quote = raw.starts_with(|c: char| !c.is_alphanumeric());
                let entry = stats.entry(word.to_lowercase()).or_default();
                if first.is_lowercase() {
                    entry.lowercase += 1;
                } else if first.is_uppercase() && !sentence_start && !opens_quote {
                    entry.mid_sentence_capitals += 1;
                }
            }
            sentence_start = raw.ends_with(['.', '!', '?', ':', '…', '"', '”', '\'', '’', '」'])
                || word.is_empty();
        }
    }
    stats
}

/// How many lowercase uses one mid-sentence capital can outweigh. Generous because real names can
/// be ordinary words too: "Felt" sits alongside plenty of "felt", while "If" is capitalized only
/// by accident and "if" is everywhere.
const LOWERCASE_PER_CAPITAL: usize = 10;

/// Whether a name holds a word written the way names are. One is enough: "Old Man Rom" counts for
/// "Rom", while nothing in "Two Thugs" or "Large Build Man" is a name.
fn names_someone(name: &str, stats: &HashMap<String, WordStats>) -> bool {
    name.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .filter(|w| !NOT_IDENTIFYING.contains(&w.as_str()))
        .any(|word| {
            stats.get(&word).is_some_and(|s| {
                s.mid_sentence_capitals > 0
                    && s.lowercase <= s.mid_sentence_capitals * LOWERCASE_PER_CAPITAL
            })
        })
}

/// Whether a note says it isn't about a person: "The unnamed city", or the model echoing our own
/// hint back at us.
fn note_rules_out_person(note: &str) -> bool {
    static NOT_A_PERSON: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:the |an? )?(?:[\w'’-]+\s+){0,2}(?:city|town|village|kingdom|country|nation|continent|planet|region|place|location|capital|empire)\b|capitalized name|place or thing|not a person|rather than a person",
        )
        .unwrap()
    });
    NOT_A_PERSON.is_match(note)
}

/// Drops list entries that aren't people, judged against the chapter they came from. Small models
/// list words, descriptions and places as characters however clearly they're told not to, but
/// the text shows which words really are names.
pub fn real_characters(
    characters: Vec<CharacterNote>,
    chapter_title: &str,
    chapter_text: &str,
) -> Vec<CharacterNote> {
    // Without capitals, spelling can't single out names, but a name has to be in the text.
    let caseless = is_caseless(chapter_text);
    let stats = word_stats(chapter_text);
    characters
        .into_iter()
        .filter(|c| {
            let spelling = c.spelling_in_text();
            let named = if caseless {
                !spelling.is_empty() && chapter_text.contains(spelling)
            } else {
                names_someone(&c.name, &stats)
            };
            named
                && !note_rules_out_person(&c.note)
                // A title repeated in the text is spelled just like a name.
                && !chapter_title.contains(spelling)
        })
        .collect()
}

/// Removes characters the reader said aren't worth tracking, along with variants of their name.
pub fn without_ignored(
    mut entries: Vec<ChapterNotesEntry>,
    ignored: &[String],
) -> Vec<ChapterNotesEntry> {
    if ignored.is_empty() {
        return entries;
    }
    let canonical = canonical_names(
        entries
            .iter()
            .flat_map(|e| &e.notes.characters)
            .map(|c| normalize_name(&c.name))
            .chain(ignored.iter().map(|name| normalize_name(name))),
    );
    let person = |name: &str| {
        let key = normalize_name(name);
        canonical.get(&key).cloned().unwrap_or(key)
    };
    let ignored: HashSet<String> = ignored.iter().map(|name| person(name)).collect();
    for entry in &mut entries {
        entry
            .notes
            .characters
            .retain(|c| !ignored.contains(&person(&c.name)));
    }
    entries
}

fn candidate_spellings(text: &str) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut seen_mid_sentence: HashSet<String> = HashSet::new();
    let mut order: Vec<String> = Vec::new();

    for line in text.lines() {
        let mut sentence_start = true;
        let mut name: Vec<&str> = Vec::new();
        let mut name_mid_sentence = false;
        let mut flush = |name: &mut Vec<&str>, mid_sentence: bool| {
            if name.is_empty() {
                return;
            }
            let mut record = |full: String, mid_sentence: bool| {
                if !counts.contains_key(&full) {
                    order.push(full.clone());
                }
                *counts.entry(full.clone()).or_default() += 1;
                if mid_sentence {
                    seen_mid_sentence.insert(full);
                }
            };
            record(name.join(" "), mid_sentence);
            // In "Then Subaru ran", only the first word's capital is down to grammar.
            if !mid_sentence && name.len() > 1 {
                record(name[1..].join(" "), true);
            }
            name.clear();
        };
        for raw in line.split_whitespace() {
            let word = raw.trim_matches(|c: char| !c.is_alphanumeric());
            let word = word
                .strip_suffix("'s")
                .or_else(|| word.strip_suffix("’s"))
                .unwrap_or(word);
            let opens_quote = raw.starts_with(|c: char| !c.is_alphanumeric());
            let starts_sentence = sentence_start || opens_quote;
            let closes = raw.ends_with(|c: char| !c.is_alphanumeric());
            // What's left with an apostrophe is a contraction ("I'll"), not a name.
            let is_name_word = word.chars().count() >= 2
                && word.chars().next().is_some_and(char::is_uppercase)
                && word.chars().any(char::is_lowercase)
                && !word.contains(['\'', '’'])
                && !NOT_NAMES.contains(&word);

            if is_name_word {
                if starts_sentence && !name.is_empty() {
                    flush(&mut name, name_mid_sentence);
                }
                if name.is_empty() {
                    name_mid_sentence = !starts_sentence;
                }
                name.push(word);
                if closes {
                    flush(&mut name, name_mid_sentence);
                }
            } else {
                flush(&mut name, name_mid_sentence);
            }
            sentence_start = raw.ends_with(['.', '!', '?', ':', '…', '"', '”', '\'', '’', '」'])
                || word.is_empty();
        }
        flush(&mut name, name_mid_sentence);
    }

    let multi_word: Vec<String> = order
        .iter()
        .filter(|n| n.contains(' ') && seen_mid_sentence.contains(*n))
        .cloned()
        .collect();
    let mut candidates: Vec<(String, usize)> = order
        .into_iter()
        .filter(|name| {
            let count = counts[name];
            seen_mid_sentence.contains(name) && (count >= 2 || name.contains(' '))
        })
        .filter(|name| {
            // "Subaru" adds nothing when "Subaru Natsuki" is listed.
            !multi_word
                .iter()
                .any(|m| m != name && m.split(' ').any(|w| w == name))
        })
        .map(|name| {
            let count = counts[&name];
            (name, count)
        })
        .collect();
    candidates.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    candidates
        .into_iter()
        .take(MAX_NAME_HINTS)
        .map(|(name, _)| name)
        .collect()
}

/// Longest piece of a chapter to send in one prompt: about 5000 tokens of the local model's 8192,
/// leaving room for the instructions and the reply.
const MAX_PART_CHARS: usize = 20_000;

/// Splits a chapter into parts that each fit in one prompt, at paragraph breaks where possible.
/// Light novel "chapters" can run past 100k characters, far more than a model can read at once.
pub fn split_chapter(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text.trim();
    while rest.len() > MAX_PART_CHARS {
        let window = &rest[..rest.floor_char_boundary(MAX_PART_CHARS)];
        // Fall back through weaker break points rather than cut through a word.
        let cut = ["\n\n", "\n", ". ", " "]
            .iter()
            .find_map(|separator| {
                window
                    .rfind(separator)
                    .filter(|at| *at > MAX_PART_CHARS / 2)
                    .map(|at| at + separator.len())
            })
            .unwrap_or(window.len());
        let (part, remainder) = rest.split_at(cut);
        parts.push(part.trim());
        rest = remainder.trim_start();
    }
    if !rest.is_empty() {
        parts.push(rest);
    }
    parts
}

/// Combines the notes from each part of one chapter: one line per person, their notes joined.
pub fn combine_chapter_parts(parts: Vec<ChapterNotes>) -> ChapterNotes {
    let entries: Vec<ChapterNotesEntry> = parts
        .iter()
        .map(|notes| ChapterNotesEntry {
            chapter_title: String::new(),
            notes: notes.clone(),
        })
        .collect();
    let mut characters: Vec<(usize, CharacterNote)> = merge_characters(&entries)
        .into_iter()
        .map(|character| {
            let first_seen = parts
                .iter()
                .flat_map(|p| &p.characters)
                .position(|c| character.notes.first() == Some(&c.note))
                .unwrap_or(usize::MAX);
            let note = character.notes.join(" ");
            (
                first_seen,
                CharacterNote {
                    name: character.name,
                    note,
                    original: character.original,
                    gender: character.gender,
                },
            )
        })
        .collect();
    characters.sort_by_key(|(first_seen, _)| *first_seen);
    let summaries: Vec<String> = parts.into_iter().map(|p| p.summary).collect();
    ChapterNotes {
        summary: summaries.join("\n\n"),
        characters: characters.into_iter().map(|(_, c)| c).collect(),
    }
}

/// Condenses the summaries of a long chapter's parts into one.
pub fn condense_summary(chapter_title: &str, part_summaries: &str) -> Prompt {
    Prompt {
        system: SYSTEM.into(),
        user: format!(
            "These are summaries of consecutive parts of one chapter, titled \"{chapter_title}\":\n\n\
             {part_summaries}\n\n\
             Combine them into a single summary of the whole chapter, in 5 to 8 sentences and past \
             tense. Write only the summary."
        ),
        max_tokens: 400,
    }
}

pub fn chapter_notes(chapter_title: &str, chapter_text: &str) -> Prompt {
    // A chapter title repeated in the text looks just like a name.
    let names: Vec<String> = candidate_names(chapter_text)
        .into_iter()
        .filter(|name| !chapter_title.contains(name.as_str()))
        .collect();
    let hint = if names.is_empty() {
        String::new()
    } else {
        format!(
            "\nNames that may be in this chapter. Only list the ones that are people: {}.\n",
            names.join(", ")
        )
    };
    // Names written without Latin letters also need their spelling in the text, which is how
    // translation finds them; in Latin text the name already is that spelling.
    let (line, spelling_rule) = if is_caseless(chapter_text) {
        (
            "- <Name in English letters> [<the name exactly as written in the chapter>] \
             (<he, she or unknown>): <who they are and what they do in this chapter, one sentence>",
            "Write each name in English letters, then in square brackets copy it exactly as the \
             chapter writes it, in the chapter's own script.\n",
        )
    } else {
        (
            "- <Name> (<he, she or unknown>): <who they are and what they do in this chapter, \
             one sentence>",
            "",
        )
    };
    Prompt {
        system: SYSTEM.into(),
        // The instructions come first because the local backend cuts over-long prompts from the
        // end: losing the end of a chapter is fine, losing the format is not.
        user: format!(
            "Write notes on the chapter below in exactly this format:\n\n\
             SUMMARY:\n<4 to 6 sentences covering the main events, in past tense>\n\n\
             CHARACTERS:\n{line}\n\n\
             Give every named character their own line: not only the main character, but also \
             side characters, people who appear briefly and people who are only talked about. \
             A name is what people in the story call them. Leave out unnamed people and \
             descriptions like \"two thugs\" or \"the silver-haired girl\", and leave out places. \
             Use he or she only if the text does; otherwise write unknown.\n\
             {spelling_rule}\
             {hint}\n\
             Chapter title: {chapter_title}\n\n<chapter>\n{chapter_text}\n</chapter>\n\n\
             Now write the SUMMARY and the CHARACTERS list."
        ),
        max_tokens: 900,
    }
}

pub fn story_so_far(entries: &[ChapterNotesEntry]) -> Prompt {
    let summaries = fit_summaries(entries, NOTES_BUDGET_TOKENS * CHARS_PER_TOKEN);
    Prompt {
        system: SYSTEM.into(),
        user: format!(
            "Here are summaries of the chapters read so far, in order:\n\n{summaries}\n\n\
             Write a recap of the story so far in 2 to 4 short paragraphs. Focus on the main plot, \
             the key turning points and where things stand at the end of the last chapter."
        ),
        max_tokens: 700,
    }
}

/// Most characters to send to the model; minor ones beyond this are dropped.
const MAX_CHARACTERS: usize = 25;
/// Most recent notes kept per character.
const NOTES_PER_CHARACTER: usize = 3;
/// Longest single note in a book-level prompt; notes from long chapters can run to a paragraph.
const MAX_NOTE_CHARS: usize = 200;
/// Room for one character's notes in their profile prompt.
const PROFILE_NOTES_CHARS: usize = 6000;

/// Shortens `note` to about `max` bytes, ending on a sentence or word where possible.
fn clip_note(note: &str, max: usize) -> String {
    if note.len() <= max {
        return note.to_string();
    }
    let window = &note[..note.floor_char_boundary(max)];
    match window.rfind(". ").filter(|at| *at > max / 2) {
        Some(at) => window[..=at].to_string(),
        None => {
            let cut = window.rfind(' ').unwrap_or(window.len());
            format!("{}…", &window[..cut])
        }
    }
}

pub fn characters(entries: &[ChapterNotesEntry]) -> Prompt {
    let mut listing = String::new();
    let merged = merge_characters(entries);
    let count = merged.len().min(MAX_CHARACTERS);
    for character in merged.into_iter().take(MAX_CHARACTERS) {
        listing.push_str(&format!("{}:\n", character.name));
        let skip = character.notes.len().saturating_sub(NOTES_PER_CHARACTER);
        for note in &character.notes[skip..] {
            listing.push_str(&format!("  - {}\n", clip_note(note, MAX_NOTE_CHARS)));
        }
    }
    Prompt {
        system: SYSTEM.into(),
        user: format!(
            "Here are notes about the {count} characters, gathered chapter by chapter in reading order:\n\n\
             {listing}\n\
             For each of the {count} characters, in the same order, write one line in exactly this format:\n\
             - <Name>: <1 to 2 sentences on who they are, their relationships and their latest situation>\n\n\
             Don't stop until all {count} have a line. Use he or she only if the notes do."
        ),
        max_tokens: 100 + 70 * count,
    }
}

/// A profile of one character. `entries` must stop at the reader's position.
pub fn character_profile(name: &str, entries: &[ChapterNotesEntry]) -> Option<Prompt> {
    let merged = merge_characters(entries);
    let key = normalize_name(name);
    let character = merged.iter().find(|c| normalize_name(&c.name) == key)?;

    // Their first appearance says who they are and the latest say where they stand; across a
    // long series the middle has to give way.
    let lines: Vec<String> = character
        .chapters
        .iter()
        .zip(&character.notes)
        .map(|(chapter, note)| format!("- {chapter}: {}\n", clip_note(note, MAX_NOTE_CHARS)))
        .collect();
    let mut latest: Vec<&str> = Vec::new();
    let mut room = PROFILE_NOTES_CHARS.saturating_sub(lines.first().map_or(0, String::len));
    for line in lines.iter().skip(1).rev() {
        if line.len() > room {
            break;
        }
        room -= line.len();
        latest.push(line);
    }
    latest.reverse();
    let mut notes = lines.first().cloned().unwrap_or_default();
    notes.extend(latest);

    // Chapter summaries that mention them, for what per-chapter notes leave out.
    let words = name_words(&character.name);
    let relevant: Vec<ChapterNotesEntry> = entries
        .iter()
        .filter(|e| words.iter().any(|w| e.notes.summary.contains(w)))
        .cloned()
        .collect();
    let summaries = fit_summaries(&relevant, NOTES_BUDGET_TOKENS * CHARS_PER_TOKEN / 2);

    let full_name = &character.name;
    Some(Prompt {
        system: SYSTEM.into(),
        user: format!(
            "Notes about {full_name}, chapter by chapter:\n{notes}\n\
             Summaries of chapters that mention them:\n{summaries}\n\n\
             Write a short profile of {full_name} in 3 to 5 sentences: who they are, how they \
             relate to the other characters, what they have done, and where they stand now. \
             Write only about {full_name}. Use he or she only if the notes do. Plain prose, \
             no headings."
        ),
        max_tokens: 300,
    })
}

pub fn ask(question: &str, recap: Option<&str>, entries: &[ChapterNotesEntry]) -> Prompt {
    let mut context = String::new();
    if let Some(recap) = recap {
        context.push_str(&format!("Story so far:\n{recap}\n\n"));
    }
    let names: Vec<String> = merge_characters(entries)
        .into_iter()
        .take(MAX_CHARACTERS)
        .map(|c| match c.notes.last() {
            Some(note) => format!("- {}: {}", c.name, clip_note(note, MAX_NOTE_CHARS)),
            None => format!("- {}", c.name),
        })
        .collect();
    if !names.is_empty() {
        context.push_str(&format!("Characters:\n{}\n\n", names.join("\n")));
    }
    context.push_str(&format!(
        "Chapter summaries:\n{}",
        fit_summaries(entries, NOTES_BUDGET_TOKENS * CHARS_PER_TOKEN / 2)
    ));
    Prompt {
        system: format!(
            "{SYSTEM} Answer only from the notes provided. If they don't contain the answer, say so."
        ),
        user: format!("{context}\n\nQuestion: {question}"),
        max_tokens: 400,
    }
}

/// Joins chapter summaries, shortening older ones to their first sentence when over budget.
fn fit_summaries(entries: &[ChapterNotesEntry], budget_chars: usize) -> String {
    let full = |e: &ChapterNotesEntry| format!("{}: {}", e.chapter_title, e.notes.summary);
    let short = |e: &ChapterNotesEntry| {
        let first = e.notes.summary.split_inclusive(". ").next().unwrap_or("");
        format!("{}: {}", e.chapter_title, first.trim())
    };

    let mut lines: Vec<String> = entries.iter().map(full).collect();
    let mut total: usize = lines.iter().map(|l| l.len() + 1).sum();
    for (i, entry) in entries.iter().enumerate() {
        if total <= budget_chars {
            break;
        }
        let shortened = short(entry);
        total -= lines[i].len() - shortened.len();
        lines[i] = shortened;
    }
    // Still too long: drop the oldest chapters entirely.
    let mut start = 0;
    while total > budget_chars && start + 1 < lines.len() {
        total -= lines[start].len() + 1;
        start += 1;
    }
    lines[start..].join("\n")
}

/// A character with every note about them across chapters, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MergedCharacter {
    pub name: String,
    pub notes: Vec<String>,
    /// Title of the chapter each entry of `notes` came from.
    pub chapters: Vec<String>,
    /// The first spelling in the text that differs from `name`, as in `CharacterNote`.
    pub original: String,
    /// The first gender the notes give.
    pub gender: Gender,
}

impl MergedCharacter {
    /// How the chapter text spells this name.
    pub fn spelling_in_text(&self) -> &str {
        if self.original.is_empty() {
            &self.name
        } else {
            &self.original
        }
    }
}

/// Groups per-chapter character notes by person, most frequently mentioned first. Name variants
/// count as one person when unambiguous, so "Subaru" joins "Subaru Natsuki" while "Baruch" stays
/// apart if both Hogg and Linley Baruch exist.
pub fn merge_characters(entries: &[ChapterNotesEntry]) -> Vec<MergedCharacter> {
    let all_names = entries
        .iter()
        .flat_map(|e| &e.notes.characters)
        .map(|c| normalize_name(&c.name))
        .filter(|key| !key.is_empty());
    let canonical = canonical_names(all_names);

    let mut order: Vec<String> = Vec::new();
    let mut merged: HashMap<String, MergedCharacter> = HashMap::new();
    for entry in entries {
        for character in &entry.notes.characters {
            let key = normalize_name(&character.name);
            let Some(key) = canonical.get(&key) else {
                continue;
            };
            let slot = merged.entry(key.clone()).or_insert_with(|| {
                order.push(key.clone());
                MergedCharacter {
                    name: character.name.trim().to_string(),
                    notes: Vec::new(),
                    chapters: Vec::new(),
                    original: String::new(),
                    gender: Gender::Unknown,
                }
            });
            if slot.original.is_empty() {
                slot.original = character.original.clone();
            }
            slot.gender = slot.gender.or(character.gender);
            // The fullest spelling seen is the one to show.
            if character.name.split_whitespace().count() > slot.name.split_whitespace().count() {
                slot.name = character.name.trim().to_string();
            }
            slot.notes.push(character.note.clone());
            slot.chapters.push(entry.chapter_title.clone());
        }
    }
    let mut result: Vec<MergedCharacter> = order
        .into_iter()
        .filter_map(|k| merged.remove(&k))
        .collect();
    // Stable sort keeps first-appearance order among equally frequent characters.
    result.sort_by_key(|c| std::cmp::Reverse(c.notes.len()));
    result
}

/// Maps each normalized name to the one naming the same person.
fn canonical_names(names: impl Iterator<Item = String>) -> HashMap<String, String> {
    let mut unique: Vec<String> = Vec::new();
    for name in names {
        if !unique.contains(&name) {
            unique.push(name);
        }
    }
    // Fullest names first, so shorter ones can find what they're part of.
    unique.sort_by_key(|n| std::cmp::Reverse(n.split_whitespace().count()));

    let mut canonical: HashMap<String, String> = HashMap::new();
    let mut people: Vec<String> = Vec::new();
    for name in unique {
        let words: HashSet<&str> = name.split_whitespace().collect();
        let containing: Vec<&String> = people
            .iter()
            .filter(|person| {
                let person_words: HashSet<&str> = person.split_whitespace().collect();
                words.is_subset(&person_words)
            })
            .collect();
        if let [person] = containing[..] {
            let person = person.clone();
            canonical.insert(name, person);
        } else {
            canonical.insert(name.clone(), name.clone());
            people.push(name);
        }
    }
    canonical
}

/// Honorifics and small words that don't identify anyone on their own.
const NOT_IDENTIFYING: &[&str] = &[
    "the", "of", "de", "van", "von", "mr", "mrs", "ms", "miss", "sir", "lady", "lord", "king",
    "queen", "prince", "princess", "master", "doctor", "dr", "captain", "general", "young", "old",
    "great", "little", "big", "man", "woman", "boy", "girl", "guy", "kid", "person", "thug",
    "guard", "soldier", "stranger",
];

/// The parts of a name that could refer to this person by themselves.
pub(crate) fn name_words(name: &str) -> Vec<&str> {
    name.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| w.chars().count() >= 3 && !NOT_IDENTIFYING.contains(&w.to_lowercase().as_str()))
        .collect()
}

/// Finds mentions of known characters in reader text.
#[derive(Debug, Clone)]
pub struct CharacterIndex {
    pattern: Regex,
    /// Spelling in the text to the name in `merge_characters`.
    spellings: HashMap<String, String>,
}

impl CharacterIndex {
    pub fn new(characters: &[MergedCharacter]) -> Option<Self> {
        // A word shared by two people ("Baruch") could mean either, so it links to neither.
        let mut word_owners: HashMap<&str, usize> = HashMap::new();
        for character in characters {
            for word in name_words(&character.name) {
                *word_owners.entry(word).or_default() += 1;
            }
        }
        let mut spellings: HashMap<String, String> = HashMap::new();
        for character in characters {
            spellings.insert(character.name.clone(), character.name.clone());
            for word in name_words(&character.name) {
                if word_owners[word] == 1 {
                    spellings.insert(word.to_string(), character.name.clone());
                }
            }
        }
        if spellings.is_empty() {
            return None;
        }
        // Longest first: the regex takes the first alternative that matches.
        let mut alternatives: Vec<&String> = spellings.keys().collect();
        alternatives.sort_by_key(|s| std::cmp::Reverse(s.len()));
        let alternatives: Vec<String> = alternatives.iter().map(|s| regex::escape(s)).collect();
        let pattern = Regex::new(&format!(r"\b(?:{})\b", alternatives.join("|"))).ok()?;
        Some(Self { pattern, spellings })
    }

    /// Byte ranges of mentions in `text`, in order, with the character each one names.
    pub fn mentions<'a>(&'a self, text: &str) -> Vec<(Range<usize>, &'a str)> {
        self.pattern
            .find_iter(text)
            .filter_map(|m| {
                let name = self.spellings.get(m.as_str())?;
                Some((m.range(), name.as_str()))
            })
            .collect()
    }
}

pub fn normalize_name(name: &str) -> String {
    let name = name.trim().trim_matches(|c: char| c == '*' || c == '"');
    let lower = name.to_lowercase();
    lower
        .strip_prefix("the ")
        .unwrap_or(&lower)
        .trim()
        .to_string()
}

/// Parses the `SUMMARY:` / `CHARACTERS:` reply. Falls back to treating the whole
/// reply as the summary when the model ignored the format.
pub fn parse_chapter_notes(reply: &str) -> ChapterNotes {
    // A heading on its own line, however it's decorated: `SUMMARY:`, `**Characters**`, `## Summary`.
    static HEADING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?im)^[\s*#_]*(summary|characters?)[\s*_]*(?::[\s*_]*|\r?$)").unwrap()
    });
    let mut summary_at = None;
    let mut characters_at = None;
    for heading in HEADING.captures_iter(reply) {
        let whole = heading.get(0).unwrap();
        let slot = if heading[1].to_lowercase().starts_with("summary") {
            &mut summary_at
        } else {
            &mut characters_at
        };
        slot.get_or_insert((whole.start(), whole.end()));
    }

    let summary = match (summary_at, characters_at) {
        (Some((_, s)), Some((c, _))) if s <= c => &reply[s..c],
        (Some((_, s)), _) => &reply[s..],
        (None, Some((c, _))) => &reply[..c],
        (None, None) => reply,
    };
    let characters = characters_at
        .map(|(_, c)| parse_character_lines(&reply[c..]))
        .unwrap_or_default();

    ChapterNotes {
        summary: clean_markdown(summary),
        characters,
    }
}

/// Parses `- Name: note` lines, tolerating the other list styles models like to use.
pub fn parse_character_lines(text: &str) -> Vec<CharacterNote> {
    text.lines()
        .filter_map(|line| {
            let line = line
                .trim()
                .trim_start_matches(|c: char| {
                    c.is_ascii_digit() || matches!(c, '-' | '*' | '•' | '.' | ')' | ' ')
                })
                .trim_start();
            // The first colon, either width: Chinese replies often use `：`.
            let colon = line
                .char_indices()
                .find(|(_, c)| matches!(c, ':' | '：'))
                .map(|(at, c)| (&line[..at], &line[at + c.len_utf8()..]));
            let (name, note) = colon.or_else(|| {
                [" - ", " – ", " — "]
                    .iter()
                    .find_map(|separator| line.split_once(separator))
            })?;
            // The prompt asks for (he) or (she); small models mark things they list as "(it)".
            static THING: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"(?i)[(（]\s*it\s*[)）]").unwrap());
            if THING.is_match(name) {
                return None;
            }
            let (name, original, gender) = split_name_details(name);
            let note = note.trim().trim_start_matches('*').trim();
            let not_a_name = name.is_empty()
                || name.split_whitespace().count() > 5
                || !starts_like_a_name(&name)
                || {
                    let lower = name.to_lowercase();
                    lower == "none" || lower == "n/a" || lower.starts_with("unnamed")
                };
            if not_a_name || note.is_empty() {
                return None;
            }
            Some(CharacterNote {
                name,
                note: note.to_string(),
                original,
                gender,
            })
        })
        .collect()
}

/// Splits `Lin Lei [林雷] (he)` into the name, its spelling in the text and the gender. Brackets
/// and parentheses may come in either order and either width; parentheses that don't hold a
/// gender stay part of the name.
fn split_name_details(raw: &str) -> (String, String, Gender) {
    static BRACKETS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\[【]([^\]】]*)[\]】]").unwrap());
    static PARENS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[(（]([^)）]*)[)）]").unwrap());
    let clean = |s: &str| s.trim().trim_matches('*').trim().to_string();

    let mut original = String::new();
    let without_brackets = BRACKETS.replace_all(raw, |caps: &regex::Captures| {
        if original.is_empty() {
            original = clean(&caps[1]);
        }
        String::new()
    });
    let mut gender = Gender::Unknown;
    let without_gender =
        PARENS.replace_all(
            &without_brackets,
            |caps: &regex::Captures| match Gender::parse(&caps[1]) {
                Some(found) => {
                    gender = gender.or(found);
                    String::new()
                }
                None => caps[0].to_string(),
            },
        );
    let mut name = clean(&without_gender);
    if name.is_empty() {
        name = std::mem::take(&mut original);
    }
    if original == name {
        original.clear();
    }
    (name, original, gender)
}

fn clean_markdown(text: &str) -> String {
    text.replace("**", "").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::characters as characters_prompt;
    use super::*;

    fn entry(title: &str, summary: &str, characters: &[(&str, &str)]) -> ChapterNotesEntry {
        ChapterNotesEntry {
            chapter_title: title.into(),
            notes: ChapterNotes {
                summary: summary.into(),
                characters: characters
                    .iter()
                    .map(|(n, d)| CharacterNote {
                        name: (*n).into(),
                        note: (*d).into(),
                        ..Default::default()
                    })
                    .collect(),
            },
        }
    }

    #[test]
    fn parses_formatted_notes() {
        let reply = "SUMMARY:\nLinley found a ring. He kept it secret.\n\n\
                     CHARACTERS:\n- Linley: a boy who finds a ring.\n- **Hogg**: Linley's father, worried.\n";
        let notes = parse_chapter_notes(reply);
        assert_eq!(notes.summary, "Linley found a ring. He kept it secret.");
        assert_eq!(notes.characters.len(), 2);
        assert_eq!(notes.characters[1].name, "Hogg");
        assert_eq!(notes.characters[1].note, "Linley's father, worried.");
    }

    #[test]
    fn unformatted_reply_becomes_summary() {
        let notes = parse_chapter_notes("Just a plain paragraph.");
        assert_eq!(notes.summary, "Just a plain paragraph.");
        assert!(notes.characters.is_empty());
    }

    #[test]
    fn merges_characters_by_name_and_frequency() {
        let entries = [
            entry("1", "", &[("Hogg", "father"), ("Linley", "finds ring")]),
            entry("2", "", &[("linley", "trains"), ("The Doehring", "ghost")]),
            entry("3", "", &[("Doehring", "teaches")]),
        ];
        let merged = merge_characters(&entries);
        let names: Vec<_> = merged.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Linley", "The Doehring", "Hogg"]);
        assert_eq!(merged[0].notes, ["finds ring", "trains"]);
    }

    #[test]
    fn finds_side_characters_by_spelling() {
        let text = "He ran. The girl called Emilia smiled at Subaru. Then Subaru ran to Emilia.\n\
                    \"Run,\" said Reinhard Astrea. Windows broke as Felt laughed at Felt.\n\
                    Tuesday came, and on Tuesday nothing happened. Monsters fled.";
        let names = candidate_names(text);
        for expected in ["Emilia", "Subaru", "Reinhard Astrea", "Felt"] {
            assert!(
                names.iter().any(|n| n.starts_with(expected)),
                "{expected} missing from {names:?}"
            );
        }
        // Only ever capitalized at the start of a sentence, or not a name at all.
        for wrong in ["He", "The", "Then", "Windows", "Monsters", "Tuesday"] {
            assert!(!names.iter().any(|n| n == wrong), "{wrong} in {names:?}");
        }
    }

    #[test]
    fn contractions_and_titles_are_not_names() {
        let names = candidate_names("Then I’ll wait and I'll go. Ask Mr Rom, ask Mr Rom now.");
        assert!(
            names.iter().all(|n| !n.contains('I') && n != "Mr"),
            "{names:?}"
        );
        assert!(names.iter().any(|n| n == "Rom"), "{names:?}");
    }

    #[test]
    fn long_chapters_split_at_paragraphs_without_losing_text() {
        let paragraph = format!("{}\n\n", "word ".repeat(1000));
        let chapter = paragraph.repeat(25);
        let parts = split_chapter(&chapter);
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.len() <= MAX_PART_CHARS));
        let words: usize = parts.iter().map(|p| p.split_whitespace().count()).sum();
        assert_eq!(words, 25_000);
        // Multi-byte text with no spaces at all still cuts on a character boundary.
        let dense = "語".repeat(MAX_PART_CHARS);
        assert!(split_chapter(&dense).len() > 1);
        assert_eq!(split_chapter("short"), ["short"]);
    }

    #[test]
    fn parts_of_a_chapter_combine_into_one_line_per_person() {
        let part =
            |summary: &str, characters: &[(&str, &str)]| entry("", summary, characters).notes;
        let combined = combine_chapter_parts(vec![
            part(
                "First.",
                &[("Emilia", "meets him."), ("Subaru", "arrives.")],
            ),
            part(
                "Second.",
                &[("Subaru Natsuki", "fights."), ("Felt", "steals.")],
            ),
        ]);
        assert_eq!(combined.summary, "First.\n\nSecond.");
        let names: Vec<_> = combined
            .characters
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(names, ["Emilia", "Subaru Natsuki", "Felt"]);
        assert_eq!(combined.characters[1].note, "arrives. fights.");
    }

    #[test]
    fn chapter_title_is_not_suggested_as_a_name() {
        let text = "A sad Struggle Too Late began. A long Struggle Too Late ended near Felt, and Felt ran.";
        let prompt = chapter_notes("Chapter 2: A Struggle Too Late", text);
        let hint = prompt
            .user
            .split("Only list the ones that are people:")
            .nth(1)
            .unwrap();
        let hint = hint.split('\n').next().unwrap();
        assert!(hint.contains("Felt"), "{hint}");
        assert!(!hint.contains("Struggle"), "{hint}");
    }

    /// Prose where ordinary words start sentences and names are used like names.
    const PROSE: &str = "If he ran, she would look. If only. Look at that. She felt it, and if it \
        hurt she felt no fear. He said to look at Puck, and if Puck agreed then Felt would go. \
        She felt that Felt was right. Two thugs saw a large man and a silver-haired girl. They \
        told Old Man Rom about Lugunika. Hey, go. Hey! Satella ran to Satella's friend Puck.";

    #[test]
    fn keeps_names_and_drops_words_and_descriptions() {
        let stats = word_stats(PROSE);
        for real in ["Puck", "Felt", "Old Man Rom", "Satella"] {
            assert!(names_someone(real, &stats), "{real} should count");
        }
        for junk in [
            "If",
            "Look",
            "She",
            "Hey",
            "Two Thugs",
            "Large Man",
            "Silver-haired Girl",
            "The Girl (Silver-haired)",
            "Nobody Mentioned",
        ] {
            assert!(!names_someone(junk, &stats), "{junk} shouldn't count");
        }
    }

    #[test]
    fn chapter_titles_are_not_characters() {
        let title = "Chapter 2: A Struggle Too Late";
        let text = "A long Struggle Too Late and a sad Struggle Too Late, said Puck to Puck.";
        let character = |name: &str| CharacterNote {
            name: name.to_string(),
            note: "x".to_string(),
            ..Default::default()
        };
        let kept = real_characters(
            vec![character("Struggle Too Late"), character("Puck")],
            title,
            text,
        );
        assert_eq!(kept, [character("Puck")]);
    }

    #[test]
    fn notes_can_rule_out_people() {
        let keep = |note: &str| {
            let character = CharacterNote {
                name: "Puck".to_string(),
                note: note.to_string(),
                ..Default::default()
            };
            !real_characters(vec![character], "Chapter 1", PROSE).is_empty()
        };
        assert!(keep("A cat spirit."));
        assert!(keep("A girl from the city who steals."));
        assert!(!keep("The unnamed city where the story takes place."));
        assert!(!keep("A capitalized name found in the chapter."));
        assert!(!keep("Likely a place or thing."));
    }

    #[test]
    fn ignoring_someone_covers_their_name_variants_only() {
        let entries = vec![
            entry("1", "", &[("Subaru", "a"), ("Puck", "b")]),
            entry("2", "", &[("Subaru Natsuki", "c")]),
        ];
        let kept = without_ignored(entries.clone(), &["Subaru Natsuki".to_string()]);
        let names: Vec<_> = merge_characters(&kept)
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["Puck"]);
        assert_eq!(without_ignored(entries.clone(), &[]).len(), 2);
        // Summaries are untouched: this hides a list entry, it doesn't rewrite the story.
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn format_instructions_survive_truncation() {
        let prompt = chapter_notes("Ch", &"word ".repeat(1000));
        let chapter_at = prompt.user.find("<chapter>").unwrap();
        assert!(prompt.user.find("CHARACTERS:").unwrap() < chapter_at);
    }

    #[test]
    fn parses_the_list_styles_models_actually_write() {
        let reply = "**Summary**\nA thing happened.\n\n## Characters\n\
                     1. **Emilia**: a silver-haired girl.\n\
                     2) Puck - her cat spirit.\n\
                     - **Felt:** a thief.\n\
                     - None: nobody else.\n\
                     - Unnamed man: a passerby.\n";
        let notes = parse_chapter_notes(reply);
        assert_eq!(notes.summary, "A thing happened.");
        let names: Vec<_> = notes.characters.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Emilia", "Puck", "Felt"]);
        assert_eq!(notes.characters[2].note, "a thief.");
    }

    #[test]
    fn parses_gender_and_the_spelling_in_the_text() {
        let reply = "SUMMARY:\n林雷找到了戒指。\n\nCHARACTERS:\n\
                     - Lin Lei [林雷] (he): a boy who finds a ring.\n\
                     - **Hogg** (male): Linley's father.\n\
                     - Delia（she）【迪莉娅】：a girl he meets.\n\
                     - 德林 (unknown): an old ghost.\n\
                     - Old Wang (the butcher): sells meat.\n\
                     - Puck: a cat spirit.\n\
                     - Nightmare Spell (it): the curse that chose him.\n";
        let notes = parse_chapter_notes(reply);
        let got: Vec<_> = notes
            .characters
            .iter()
            .map(|c| (c.name.as_str(), c.original.as_str(), c.gender))
            .collect();
        assert_eq!(
            got,
            [
                ("Lin Lei", "林雷", Gender::Male),
                ("Hogg", "", Gender::Male),
                ("Delia", "迪莉娅", Gender::Female),
                // Written only in the text's script: that's already its spelling there.
                ("德林", "", Gender::Unknown),
                // Parentheses that aren't a gender are part of how it's written.
                ("Old Wang (the butcher)", "", Gender::Unknown),
                ("Puck", "", Gender::Unknown),
            ]
        );
        assert_eq!(notes.characters[2].note, "a girl he meets.");
        assert_eq!(notes.characters[0].spelling_in_text(), "林雷");
        assert_eq!(notes.characters[3].spelling_in_text(), "德林");
    }

    #[test]
    fn notes_stored_before_gender_still_load() {
        let old = r#"[{"name":"Linley","note":"a boy"}]"#;
        let characters: Vec<CharacterNote> = serde_json::from_str(old).unwrap();
        assert_eq!(characters[0].gender, Gender::Unknown);
        assert_eq!(characters[0].original, "");
        let new = CharacterNote {
            name: "Lin Lei".into(),
            note: "a boy".into(),
            original: "林雷".into(),
            gender: Gender::Male,
        };
        let json = serde_json::to_string(&new).unwrap();
        assert!(json.contains(r#""gender":"male""#), "{json}");
        assert_eq!(serde_json::from_str::<CharacterNote>(&json).unwrap(), new);
    }

    #[test]
    fn characters_in_scripts_without_capitals_are_kept_when_in_the_text() {
        let text = "林雷走进了房间。德林看着他，说：“你来了。”";
        let note = |name: &str, original: &str| CharacterNote {
            name: name.into(),
            note: "x".into(),
            original: original.into(),
            ..Default::default()
        };
        let kept = real_characters(
            vec![
                note("Lin Lei", "林雷"),
                note("德林", ""),
                // Made up by the model: nowhere in the chapter.
                note("Hogg", "霍格"),
                note("Delia", ""),
            ],
            "第一章",
            text,
        );
        let names: Vec<_> = kept.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Lin Lei", "德林"]);
    }

    #[test]
    fn only_text_without_capitals_is_asked_for_its_spelling() {
        assert!(is_caseless(
            "林雷走进了房间，看见德林站在窗边。他说：“OK。”"
        ));
        assert!(is_caseless("قال ليلي مرحبا"));
        assert!(!is_caseless("Linley walked in. 林雷"));
        let chinese = chapter_notes("第一章", "林雷走进了房间。");
        assert!(chinese.user.contains("[<the name exactly as written"));
        assert!(chinese.user.contains("he, she or unknown"));
        let english = chapter_notes("Chapter 1", "Linley walked in.");
        assert!(!english.user.contains("[<the name"));
        assert!(english.user.contains("he, she or unknown"));
    }

    #[test]
    fn merging_keeps_the_first_spelling_and_known_gender() {
        let note = |name: &str, original: &str, gender: Gender| CharacterNote {
            name: name.into(),
            note: "x".into(),
            original: original.into(),
            gender,
        };
        let entries = [
            ChapterNotesEntry {
                chapter_title: "1".into(),
                notes: ChapterNotes {
                    summary: String::new(),
                    characters: vec![note("Lin Lei", "", Gender::Unknown)],
                },
            },
            ChapterNotesEntry {
                chapter_title: "2".into(),
                notes: ChapterNotes {
                    summary: String::new(),
                    characters: vec![note("Lin Lei", "林雷", Gender::Male)],
                },
            },
        ];
        let merged = merge_characters(&entries);
        assert_eq!(merged[0].original, "林雷");
        assert_eq!(merged[0].gender, Gender::Male);

        // A long chapter read in parts keeps them too.
        let combined = combine_chapter_parts(entries.into_iter().map(|e| e.notes).collect());
        assert_eq!(combined.characters[0].original, "林雷");
        assert_eq!(combined.characters[0].gender, Gender::Male);
    }

    #[test]
    fn name_variants_merge_unless_ambiguous() {
        let entries = [
            entry("1", "", &[("Subaru", "arrives"), ("Baruch", "a family")]),
            entry("2", "", &[("Subaru Natsuki", "fights")]),
            entry(
                "3",
                "",
                &[("Hogg Baruch", "father"), ("Linley Baruch", "son")],
            ),
        ];
        let merged = merge_characters(&entries);
        let subaru = merged.iter().find(|c| c.name == "Subaru Natsuki").unwrap();
        assert_eq!(subaru.notes, ["arrives", "fights"]);
        assert_eq!(subaru.chapters, ["1", "2"]);
        assert!(merged.iter().any(|c| c.name == "Baruch"));
    }

    #[test]
    fn finds_mentions_by_full_name_and_unique_parts() {
        let entries = [entry(
            "1",
            "",
            &[
                ("Subaru Natsuki", "x"),
                ("Hogg Baruch", "x"),
                ("Linley Baruch", "x"),
                ("Lady Emilia", "x"),
            ],
        )];
        let index = CharacterIndex::new(&merge_characters(&entries)).unwrap();
        let text = "Subaru Natsuki met Emilia's cat. Subaru saw Lady and Baruch, then Subarus.";
        let found: Vec<(&str, &str)> = index
            .mentions(text)
            .into_iter()
            .map(|(range, name)| (&text[range], name))
            .collect();
        assert_eq!(
            found,
            [
                ("Subaru Natsuki", "Subaru Natsuki"),
                ("Emilia", "Lady Emilia"),
                ("Subaru", "Subaru Natsuki"),
            ]
        );
    }

    #[test]
    fn profile_only_uses_what_it_is_given() {
        let entries = [
            entry("Ch1", "Emilia met Subaru.", &[("Emilia", "a girl")]),
            entry("Ch2", "Rain fell.", &[("Subaru", "a boy")]),
        ];
        let prompt = character_profile("Emilia", &entries).unwrap();
        assert!(prompt.user.contains("Ch1: a girl"));
        assert!(!prompt.user.contains("Rain fell"));
        assert!(character_profile("Nobody", &entries).is_none());
    }

    #[test]
    fn book_level_prompts_fit_the_context_window_however_much_is_noted() {
        // Long-chapter notes across a long series: everything here is far too big unclipped.
        let note = "Did a thing that mattered a great deal to everyone. ".repeat(20);
        let names: Vec<String> = (0..40).map(|i| format!("Person{i}")).collect();
        let characters: Vec<(&str, &str)> =
            names.iter().map(|n| (n.as_str(), note.as_str())).collect();
        let entries: Vec<ChapterNotesEntry> = (0..300)
            .map(|i| entry(&format!("Volume 9 · Chapter {i}"), &note, &characters))
            .collect();
        let context_chars = 8192 * CHARS_PER_TOKEN;
        for prompt in [
            characters_prompt(&entries),
            ask("Who is Person1?", Some(&note), &entries),
            character_profile("Person1", &entries).unwrap(),
        ] {
            let needed = prompt.user.len() + prompt.max_tokens * CHARS_PER_TOKEN;
            assert!(needed < context_chars, "{needed} chars of {context_chars}");
        }
        // The profile keeps the first appearance and the latest ones.
        let profile = character_profile("Person1", &entries).unwrap().user;
        assert!(profile.contains("Chapter 0:"));
        assert!(profile.contains("Chapter 299:"));
    }

    #[test]
    fn clipped_notes_end_cleanly() {
        assert_eq!(clip_note("short", 200), "short");
        assert_eq!(clip_note("One two. Three four five", 12), "One two.");
        assert_eq!(
            clip_note("oneword twoword threeword", 16),
            "oneword twoword…"
        );
        assert!(clip_note(&"語".repeat(100), 10).len() <= 13);
    }

    #[test]
    fn long_summaries_are_shortened_oldest_first() {
        let long = "First sentence. ".to_string() + &"filler ".repeat(50);
        let entries = [entry("Ch1", &long, &[]), entry("Ch2", &long, &[])];
        let text = fit_summaries(&entries, long.len() + 40);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines[0], "Ch1: First sentence.");
        assert!(lines[1].len() > 100);
    }
}
