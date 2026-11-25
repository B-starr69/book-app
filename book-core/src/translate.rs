//! Chapter translation with a language model: paragraphs go out in numbered
//! batches and come back one per number, so each can be shown as soon as its
//! batch is done and cached on its own.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::ai::prompts::Prompt;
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlossaryEntry {
    pub term: String,
    pub translation: String,
}

/// Reads `term = translation` lines; blank lines and `#` comments are skipped.
/// A term without `=` is kept as is.
pub fn parse_glossary(text: &str) -> Vec<GlossaryEntry> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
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
            })
        })
        .collect()
}

pub fn format_glossary(entries: &[GlossaryEntry]) -> String {
    entries
        .iter()
        .map(|e| format!("{} = {}", e.term, e.translation))
        .collect::<Vec<_>>()
        .join("\n")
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
        .filter(|e| batch.iter().any(|(_, text)| text.contains(&e.term)))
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
                    translation: "Linley".into()
                },
                GlossaryEntry {
                    term: "Magus".into(),
                    translation: "Mage".into()
                },
            ]
        );
        assert_eq!(format_glossary(&entries), "Linley = Linley\nMagus = Mage");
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
