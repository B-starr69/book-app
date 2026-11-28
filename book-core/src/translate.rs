//! Chapter translation with a language model: paragraphs go out in numbered
//! batches and come back one per number, so each can be shown as soon as its
//! batch is done and cached on its own.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::ai::prompts::{Gender, MergedCharacter, Prompt};
use crate::tts::language_name;

/// A chapter's translation into one language, as stored.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ChapterTranslation {
    /// Translation of each reader block, `None` until translated (images stay `None`).
    pub blocks: Vec<Option<String>>,
    /// What translated it, e.g. the model id.
    pub engine_id: String,
}

impl ChapterTranslation {
    pub fn new(block_count: usize, engine_id: &str) -> Self {
        Self {
            blocks: vec![None; block_count],
            engine_id: engine_id.to_string(),
        }
    }

    pub fn done_count(&self) -> usize {
        self.blocks.iter().filter(|b| b.is_some()).count()
    }
}

/// A term and how to render it in the target language.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GlossaryEntry {
    /// As the source text writes it.
    pub term: String,
    /// Empty for a term the reader removed, so it isn't filled in again.
    pub translation: String,
    /// For names: lets gendered languages agree with the character.
    #[serde(default)]
    pub gender: Gender,
    /// Set by the reader rather than filled in from the notes; never overwritten by them.
    #[serde(default)]
    pub edited: bool,
}

impl GlossaryEntry {
    /// False for a term the reader removed.
    pub fn is_used(&self) -> bool {
        !self.translation.is_empty()
    }
}

/// Reads `term = translation` lines, with an optional `(he)` or `(she)` at the
/// end; blank lines and `#` comments are skipped. A term without `=` is kept as is.
pub fn parse_glossary(text: &str) -> Vec<GlossaryEntry> {
    static GENDER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\s*[(（]([^)）]*)[)）]\s*$").unwrap());
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let mut gender = Gender::Unknown;
            let line = match GENDER.captures(line) {
                Some(caps) => match Gender::parse(&caps[1]) {
                    Some(found) => {
                        gender = found;
                        &line[..caps.get(0).unwrap().start()]
                    }
                    None => line,
                },
                None => line,
            };
            let (term, translation) = match line.split_once('=') {
                Some((t, r)) => (t.trim(), r.trim()),
                None => (line, line),
            };
            (!term.is_empty()).then(|| GlossaryEntry {
                term: term.to_string(),
                translation: if translation.is_empty() {
                    term
                } else {
                    translation
                }
                .to_string(),
                gender,
                edited: false,
            })
        })
        .collect()
}

/// The glossary as the reader edits it: removed terms are left out.
pub fn format_glossary(entries: &[GlossaryEntry]) -> String {
    entries
        .iter()
        .filter(|e| e.is_used())
        .map(|e| {
            let gender = match e.gender {
                Gender::Male => " (he)",
                Gender::Female => " (she)",
                Gender::Unknown => "",
            };
            format!("{} = {}{gender}", e.term, e.translation)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What saving the edited glossary text changes, against the stored entries: changed and new
/// lines, and removed terms (with an empty translation). All of them count as the reader's.
pub fn glossary_edits(stored: &[GlossaryEntry], text: &str) -> Vec<GlossaryEntry> {
    let lines = parse_glossary(text);
    let mut edits: Vec<GlossaryEntry> = lines
        .iter()
        .filter(|line| {
            !stored.iter().any(|s| {
                s.term == line.term && s.translation == line.translation && s.gender == line.gender
            })
        })
        .map(|line| GlossaryEntry {
            edited: true,
            ..line.clone()
        })
        .collect();
    edits.extend(
        stored
            .iter()
            .filter(|s| s.is_used() && !lines.iter().any(|line| line.term == s.term))
            .map(|s| GlossaryEntry {
                term: s.term.clone(),
                edited: true,
                ..GlossaryEntry::default()
            }),
    );
    edits
}

/// A character the glossary doesn't have yet, whose name the language model has to write in the
/// target language's script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameToTranslate {
    pub term: String,
    /// The name in English letters, from the notes.
    pub name: String,
    pub gender: Gender,
    /// What the notes say about them, to help tell names apart.
    pub note: String,
}

/// How the glossary catches up with the characters noted so far.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GlossaryUpdate {
    /// Entries to save as they are: names that only need copying into a target written in the
    /// same letters as the notes, and newly known genders for entries filled in earlier.
    pub ready: Vec<GlossaryEntry>,
    /// Names the language model has to write in the target's script.
    pub to_translate: Vec<NameToTranslate>,
}

/// Compares the characters noted so far with the glossary for language `to`. Terms the glossary
/// has, removed ones included, are never added again; the reader's own entries are never changed.
pub fn glossary_update(
    characters: &[MergedCharacter],
    glossary: &[GlossaryEntry],
    to: &str,
) -> GlossaryUpdate {
    let mut update = GlossaryUpdate::default();
    let mut seen: Vec<&str> = Vec::new();
    for character in characters {
        let term = character.spelling_in_text().trim();
        if term.is_empty() || seen.contains(&term) {
            continue;
        }
        seen.push(term);
        if let Some(existing) = glossary.iter().find(|e| e.term == term) {
            let learned_gender = !existing.edited
                && existing.is_used()
                && existing.gender == Gender::Unknown
                && character.gender != Gender::Unknown;
            if learned_gender {
                update.ready.push(GlossaryEntry {
                    gender: character.gender,
                    ..existing.clone()
                });
            }
            continue;
        }
        // Already in the target's letters: the English-letters name, or the original itself
        // (Chinese names into Japanese).
        let as_written = [character.name.trim(), term]
            .into_iter()
            .find(|spelling| writes_like(spelling, to));
        if let Some(translation) = as_written {
            update.ready.push(GlossaryEntry {
                term: term.to_string(),
                translation: translation.to_string(),
                gender: character.gender,
                edited: false,
            });
        } else {
            update.to_translate.push(NameToTranslate {
                term: term.to_string(),
                name: character.name.trim().to_string(),
                gender: character.gender,
                note: character.notes.first().cloned().unwrap_or_default(),
            });
        }
    }
    update
}

/// Whether `name` is already written in the script language `to` uses.
fn writes_like(name: &str, to: &str) -> bool {
    let Some(script) = main_script(name) else {
        return false;
    };
    match to {
        "ja" => matches!(script, Script::Han | Script::Kana),
        _ => language_script(to) == script,
    }
}

/// How many names go in one request: enough to be quick, few enough for a small model to answer
/// every one.
pub const NAMES_PER_PROMPT: usize = 25;

/// Asks for the target-language spelling of up to `NAMES_PER_PROMPT` names.
pub fn name_translation_prompt(names: &[NameToTranslate], to: &str) -> Prompt {
    let target = language_name(to);
    let mut list = String::new();
    for name in names {
        let gender = match name.gender {
            Gender::Male => "he",
            Gender::Female => "she",
            Gender::Unknown => "unknown",
        };
        list.push_str(&format!(
            "- {} ({}, {gender}): {}\n",
            name.term, name.name, name.note
        ));
    }
    Prompt {
        system: format!(
            "You are a literary translator into {target}. You write characters' names the way \
             {target} translations of novels write them."
        ),
        user: format!(
            "These are characters in a novel: each name as the original writes it, then in \
             English letters, their gender and who they are.\n\n{list}\n\
             Write each name in {target}: the usual {target} form if the name has one, \
             otherwise how it sounds, in {target} script. Reply with one line per name in \
             exactly this form, and nothing else:\n\
             <name as the original writes it> = <name in {target}>"
        ),
        max_tokens: 24 * names.len() + 32,
    }
}

/// Reads the reply to `name_translation_prompt`, keeping only the names that were asked for and
/// came back in the target's script.
pub fn parse_name_translations(
    reply: &str,
    names: &[NameToTranslate],
    to: &str,
) -> Vec<GlossaryEntry> {
    let mut entries: Vec<GlossaryEntry> = Vec::new();
    for line in parse_glossary(reply) {
        let term = line.term.trim_start_matches(['-', '*', ' ']).trim();
        let translation = line.translation.trim_matches(['*', '"', ' ']);
        let Some(asked) = names.iter().find(|n| n.term == term) else {
            continue;
        };
        if entries.iter().any(|e| e.term == asked.term)
            || translation == asked.term
            || !writes_like(translation, to)
        {
            continue;
        }
        entries.push(GlossaryEntry {
            term: asked.term.clone(),
            translation: translation.to_string(),
            gender: asked.gender,
            edited: false,
        });
    }
    entries
}

/// How much source text one request carries. Small local models lose track of
/// numbering in long batches; cloud models handle far more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchSize {
    Local,
    Cloud,
}

impl BatchSize {
    fn chars(self) -> usize {
        match self {
            BatchSize::Local => 1200,
            BatchSize::Cloud => 5000,
        }
    }
}

/// Groups `(block index, text)` pairs into batches of roughly `size`
/// characters. A paragraph longer than that goes alone.
pub fn batches(paragraphs: &[(usize, String)], size: BatchSize) -> Vec<Vec<(usize, String)>> {
    let limit = size.chars();
    let mut batches: Vec<Vec<(usize, String)>> = Vec::new();
    let mut current: Vec<(usize, String)> = Vec::new();
    let mut chars = 0;
    for (index, text) in paragraphs {
        let len = text.chars().count();
        if !current.is_empty() && chars + len > limit {
            batches.push(std::mem::take(&mut current));
            chars = 0;
        }
        chars += len;
        current.push((*index, text.clone()));
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

/// The prompt for one batch. `from` is the source language when known.
/// Only glossary terms that occur in the batch are sent.
pub fn translation_prompt(
    batch: &[(usize, String)],
    from: Option<&str>,
    to: &str,
    glossary: &[GlossaryEntry],
) -> Prompt {
    let target = language_name(to);
    let source = from.map(language_name);
    let system = format!(
        "You are a literary translator into {target}. Translate fiction into natural, fluent \
         {target} that keeps the original's tone, dialogue style and meaning. Translate \
         everything; never summarize, skip, explain or add notes. Your reply is written \
         entirely in {target}, never in the original language.\n\
         The input is numbered paragraphs like \"[1] text\". Reply with exactly the same \
         numbers, one translated paragraph per number, in the form \"[1] translation\", \
         and nothing else."
    );

    let mut user = match source {
        Some(source) => format!("Translate these {source} paragraphs into {target}.\n"),
        None => format!("Translate these paragraphs into {target}.\n"),
    };
    let used: Vec<&GlossaryEntry> = glossary
        .iter()
        .filter(|e| e.is_used() && batch.iter().any(|(_, text)| text.contains(&e.term)))
        .collect();
    if !used.is_empty() {
        user.push_str("Always translate these terms exactly like this:\n");
        for entry in used {
            user.push_str(&format!("- {} → {}\n", entry.term, entry.translation));
        }
    }
    user.push('\n');
    for (n, (_, text)) in batch.iter().enumerate() {
        user.push_str(&format!("[{}] {}\n", n + 1, text.replace('\n', " ")));
    }
    // Small models drift back to the source language unless reminded last.
    user.push_str(&format!(
        "\nNow write all {} paragraphs in {target}, numbered the same way.",
        batch.len()
    ));

    let source_chars: usize = batch.iter().map(|(_, t)| t.chars().count()).sum();
    // Room for expansion (CJK into European languages roughly doubles in tokens).
    let max_tokens = (source_chars * 2 + 64 * batch.len()).clamp(256, 4096);
    Prompt {
        system,
        user,
        max_tokens,
    }
}

static NUMBERED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:\*\*)?\[(\d+)\](?:\*\*)?[:.)]?\s*(.*)$").unwrap());

/// Maps a reply back to block indexes. Unnumbered lines continue the
/// paragraph before them. Paragraphs missing from the reply are left out,
/// to be retried.
pub fn parse_translation(reply: &str, batch: &[(usize, String)]) -> HashMap<usize, String> {
    let mut by_number: HashMap<usize, String> = HashMap::new();
    let mut current: Option<usize> = None;
    for line in reply.lines() {
        if let Some(caps) = NUMBERED.captures(line) {
            let n: usize = caps[1].parse().unwrap_or(0);
            if (1..=batch.len()).contains(&n) {
                current = Some(n);
                by_number.insert(n, caps[2].trim().to_string());
                continue;
            }
        }
        if let (Some(n), text) = (current, line.trim()) {
            if !text.is_empty() {
                let entry = by_number.entry(n).or_default();
                if !entry.is_empty() {
                    entry.push(' ');
                }
                entry.push_str(text);
            }
        }
    }
    // A one-paragraph batch answered without its number still counts.
    if batch.len() == 1 && by_number.is_empty() && !reply.trim().is_empty() {
        by_number.insert(1, reply.trim().to_string());
    }
    by_number
        .into_iter()
        .filter(|(_, text)| !text.is_empty())
        .filter_map(|(n, text)| Some((batch.get(n - 1)?.0, text)))
        .collect()
}

/// Writing systems, enough to tell when a reply is still in the source script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Script {
    Latin,
    Han,
    Kana,
    Hangul,
    Cyrillic,
    Arabic,
    Devanagari,
    Thai,
    Greek,
    Hebrew,
    Georgian,
}

fn script_of(c: char) -> Option<Script> {
    Some(match c as u32 {
        0x41..=0x5A | 0x61..=0x7A | 0xC0..=0x24F => Script::Latin,
        0x3040..=0x30FF => Script::Kana,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF => Script::Han,
        0xAC00..=0xD7AF | 0x1100..=0x11FF => Script::Hangul,
        0x400..=0x4FF => Script::Cyrillic,
        0x600..=0x6FF | 0x750..=0x77F => Script::Arabic,
        0x900..=0x97F => Script::Devanagari,
        0xE00..=0xE7F => Script::Thai,
        0x370..=0x3FF => Script::Greek,
        0x590..=0x5FF => Script::Hebrew,
        0x10A0..=0x10FF => Script::Georgian,
        _ => return None,
    })
}

fn main_script(text: &str) -> Option<Script> {
    let mut counts: HashMap<Script, usize> = HashMap::new();
    for script in text.chars().filter_map(script_of) {
        *counts.entry(script).or_default() += 1;
    }
    counts.into_iter().max_by_key(|(_, n)| *n).map(|(s, _)| s)
}

/// The script a language is normally written in.
fn language_script(language: &str) -> Script {
    match language {
        "zh" => Script::Han,
        "ja" => Script::Kana,
        "ko" => Script::Hangul,
        "ru" | "uk" | "bg" | "sr" | "kk" | "mk" | "be" => Script::Cyrillic,
        "ar" | "fa" | "ur" | "ku" => Script::Arabic,
        "hi" | "ne" | "mr" => Script::Devanagari,
        "th" => Script::Thai,
        "el" => Script::Greek,
        "he" => Script::Hebrew,
        "ka" => Script::Georgian,
        _ => Script::Latin,
    }
}

/// False when `translation` is still largely in the original's script though
/// the target language uses another one (a small model echoing its input).
/// Japanese mixes kana and Han, so the two count as one there.
pub fn looks_translated(original: &str, translation: &str, to: &str) -> bool {
    let Some(source) = main_script(original) else {
        return true;
    };
    let target_uses_source = match to {
        "ja" => matches!(source, Script::Han | Script::Kana),
        _ => language_script(to) == source,
    };
    if target_uses_source {
        return true;
    }
    let letters: Vec<Script> = translation.chars().filter_map(script_of).collect();
    if letters.is_empty() {
        return true;
    }
    let leftover = letters
        .iter()
        .filter(|s| **s == source || (source == Script::Han && **s == Script::Kana))
        .count();
    // A name or two kept in the original script is fine; more means it wasn't translated.
    leftover * 20 < letters.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paras(texts: &[&str]) -> Vec<(usize, String)> {
        texts
            .iter()
            .enumerate()
            .map(|(i, t)| (i * 2, t.to_string()))
            .collect()
    }

    #[test]
    fn batches_respect_the_size() {
        let long = "x".repeat(800);
        let paragraphs = paras(&[&long, &long, "short", &"y".repeat(3000)]);
        let local = batches(&paragraphs, BatchSize::Local);
        let sizes: Vec<usize> = local.iter().map(Vec::len).collect();
        assert_eq!(sizes, [1, 2, 1]);
        assert_eq!(local[1][1].0, 4);
        assert_eq!(batches(&paragraphs, BatchSize::Cloud).len(), 1);
        assert!(batches(&[], BatchSize::Local).is_empty());
    }

    #[test]
    fn prompt_numbers_paragraphs_and_sends_only_used_terms() {
        let batch = paras(&["林雷深吸了一口气。", "他的旅程才刚刚开始。"]);
        let glossary = parse_glossary("林雷 = Linley\n# comment\n德林 = Doehring\n\n");
        let prompt = translation_prompt(&batch, Some("zh"), "en", &glossary);
        assert!(prompt
            .user
            .starts_with("Translate these Chinese paragraphs into English."));
        assert!(prompt.user.contains("- 林雷 → Linley"));
        assert!(!prompt.user.contains("Doehring"));
        assert!(prompt
            .user
            .contains("[1] 林雷深吸了一口气。\n[2] 他的旅程才刚刚开始。"));
        assert!(prompt.system.contains("natural, fluent English"));
        assert!(prompt
            .user
            .ends_with("Now write all 2 paragraphs in English, numbered the same way."));
    }

    #[test]
    fn parses_numbered_replies_back_to_blocks() {
        let batch = paras(&["a", "b", "c"]);
        let reply = "Here you go:\n[1] First.\n**[2]** Second,\ncontinued.\n[7] stray\n";
        let parsed = parse_translation(reply, &batch);
        assert_eq!(parsed.get(&0).map(String::as_str), Some("First."));
        assert_eq!(
            parsed.get(&2).map(String::as_str),
            Some("Second, continued. [7] stray")
        );
        // Paragraph 3 was skipped by the model: left for a retry.
        assert!(!parsed.contains_key(&4));

        let single = paras(&["一"]);
        assert_eq!(
            parse_translation("One.", &single)
                .get(&0)
                .map(String::as_str),
            Some("One.")
        );
    }

    #[test]
    fn glossary_round_trips_and_bare_terms_stay_unchanged() {
        let entries = parse_glossary("Linley\nMagus = Mage\n = nothing");
        assert_eq!(
            entries,
            [
                GlossaryEntry {
                    term: "Linley".into(),
                    translation: "Linley".into(),
                    ..Default::default()
                },
                GlossaryEntry {
                    term: "Magus".into(),
                    translation: "Mage".into(),
                    ..Default::default()
                },
            ]
        );
        assert_eq!(format_glossary(&entries), "Linley = Linley\nMagus = Mage");
    }

    fn entry(term: &str, translation: &str, gender: Gender, edited: bool) -> GlossaryEntry {
        GlossaryEntry {
            term: term.into(),
            translation: translation.into(),
            gender,
            edited,
        }
    }

    fn character(name: &str, original: &str, gender: Gender) -> MergedCharacter {
        MergedCharacter {
            name: name.into(),
            notes: vec![format!("{name} note")],
            chapters: Vec::new(),
            original: original.into(),
            gender,
        }
    }

    #[test]
    fn glossary_lines_carry_gender_both_ways() {
        let entries = parse_glossary(
            "林雷 = Linley (he)
迪莉娅 = Delia（she）
Magus = Mage (rank)",
        );
        assert_eq!(
            entries,
            [
                entry("林雷", "Linley", Gender::Male, false),
                entry("迪莉娅", "Delia", Gender::Female, false),
                // Not a gender: part of the translation.
                entry("Magus", "Mage (rank)", Gender::Unknown, false),
            ]
        );
        let text = format_glossary(&entries);
        assert_eq!(
            text,
            "林雷 = Linley (he)\n迪莉娅 = Delia (she)\nMagus = Mage (rank)"
        );
        assert_eq!(parse_glossary(&text), entries);
    }

    #[test]
    fn removed_terms_are_hidden_and_skipped() {
        let entries = [
            entry("林雷", "Linley", Gender::Male, false),
            entry("德林", "", Gender::Unknown, true),
        ];
        assert_eq!(format_glossary(&entries), "林雷 = Linley (he)");
        let batch = [(0, "林雷和德林说话。".to_string())];
        let prompt = translation_prompt(&batch, Some("zh"), "en", &entries);
        assert!(prompt.user.contains("林雷 → Linley"));
        assert!(!prompt.user.contains("德林 →"));
    }

    #[test]
    fn saving_the_editor_records_only_what_the_reader_changed() {
        let stored = [
            entry("林雷", "Linley", Gender::Male, false),
            entry("德林", "Doehring", Gender::Unknown, false),
            entry("希尔曼", "Hillman", Gender::Male, false),
        ];
        // Linley untouched, Doehring renamed, Hillman deleted, Delia added.
        let text = "林雷 = Linley (he)\n德林 = Delling\n迪莉娅 = Delia (she)";
        let edits = glossary_edits(&stored, text);
        assert_eq!(
            edits,
            [
                entry("德林", "Delling", Gender::Unknown, true),
                entry("迪莉娅", "Delia", Gender::Female, true),
                entry("希尔曼", "", Gender::Unknown, true),
            ]
        );
        assert!(glossary_edits(&stored, &format_glossary(&stored)).is_empty());
    }

    #[test]
    fn notes_fill_the_glossary_without_overriding_the_reader() {
        let characters = [
            character("Lin Lei", "林雷", Gender::Male),
            character("Delia", "迪莉娅", Gender::Female),
            character("Hillman", "希尔曼", Gender::Male),
            character("Doehring", "德林", Gender::Male),
            character("Wharton", "沃顿", Gender::Male),
        ];
        let glossary = [
            // Filled in before the notes knew Delia's gender.
            entry("迪莉娅", "Delia", Gender::Unknown, false),
            // The reader's choices stand, removals included.
            entry("希尔曼", "Hillman Sr", Gender::Unknown, true),
            entry("德林", "", Gender::Unknown, true),
        ];
        let update = glossary_update(&characters, &glossary, "en");
        assert_eq!(
            update.ready,
            [
                entry("林雷", "Lin Lei", Gender::Male, false),
                entry("迪莉娅", "Delia", Gender::Female, false),
                entry("沃顿", "Wharton", Gender::Male, false),
            ]
        );
        assert!(update.to_translate.is_empty());

        // Into Arabic the names need its script, so the model is asked.
        let update = glossary_update(&characters, &[], "ar");
        assert!(update.ready.is_empty());
        let terms: Vec<_> = update
            .to_translate
            .iter()
            .map(|n| n.term.as_str())
            .collect();
        assert_eq!(terms, ["林雷", "迪莉娅", "希尔曼", "德林", "沃顿"]);
        assert_eq!(update.to_translate[0].name, "Lin Lei");
    }

    #[test]
    fn latin_names_are_kept_as_they_are_in_latin_targets() {
        // An English novel into French: "Felt" stays a name, not "Senti".
        let update = glossary_update(&[character("Felt", "", Gender::Female)], &[], "fr");
        assert_eq!(update.ready, [entry("Felt", "Felt", Gender::Female, false)]);
        // Into Japanese, Chinese names are already written right.
        let update = glossary_update(&[character("Lin Lei", "林雷", Gender::Male)], &[], "ja");
        assert_eq!(update.ready, [entry("林雷", "林雷", Gender::Male, false)]);
    }

    #[test]
    fn name_replies_keep_only_what_was_asked_in_the_right_script() {
        let names = glossary_update(
            &[
                character("Lin Lei", "林雷", Gender::Male),
                character("Delia", "迪莉娅", Gender::Female),
                character("Hillman", "希尔曼", Gender::Male),
            ],
            &[],
            "ar",
        )
        .to_translate;
        let prompt = name_translation_prompt(&names, "ar");
        assert!(prompt.user.contains("- 林雷 (Lin Lei, he): Lin Lei note"));
        let reply = "Here are the names:\n- 林雷 = لين لي\n**迪莉娅** = Delia\n希尔曼 = 希尔曼\n沃顿 = وارتون";
        let entries = parse_name_translations(reply, &names, "ar");
        // Delia came back in Latin letters, Hillman untranslated, Wharton wasn't asked.
        assert_eq!(entries, [entry("林雷", "لين لي", Gender::Male, false)]);
    }

    #[test]
    fn spots_replies_left_in_the_source_script() {
        let zh = "林雷举起木剑，一直挥到双臂发抖。";
        assert!(looks_translated(
            zh,
            "Linley raised the wooden sword.",
            "en"
        ));
        assert!(!looks_translated(
            zh,
            "Linley举起木剑，一直挥到双臂发抖。",
            "fr"
        ));
        assert!(!looks_translated(
            zh,
            "لينلي رفع السيف من الخشب، وواصل حمله حتى بدأ ي抖抖抖抖",
            "ar"
        ));
        assert!(looks_translated(
            zh,
            "لينلي رفع السيف الخشبي وظل يلوح به حتى ارتجفت ذراعاه.",
            "ar"
        ));
        // Same script both sides: nothing to check.
        assert!(looks_translated(
            "He raised the sword.",
            "He raised the sword.",
            "fr"
        ));
        assert!(looks_translated(
            "He raised the sword.",
            "彼は剣を上げた。",
            "ja"
        ));
        assert!(looks_translated("剑", "剣を上げた", "ja"));
    }
}
