//! Chapter translation: a machine draft per paragraph, then a language model
//! that finishes the drafts with the story's context. Paragraphs go out in
//! numbered batches and come back one per number, so each can be shown as soon
//! as its batch is done and cached on its own.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::ai::prompts::{is_caseless, name_words, Gender, MergedCharacter, Prompt};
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
    /// Added by the assistant and not yet looked at by the reader, who is asked to check it.
    #[serde(default)]
    pub unchecked: bool,
    /// Where an added entry came from, to check it by: the sentence a term was found in, or
    /// what the notes say about a character.
    #[serde(default)]
    pub context: String,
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
                ..GlossaryEntry::default()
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
    text: &str,
    to: &str,
) -> GlossaryUpdate {
    let mut update = GlossaryUpdate::default();
    let mut seen: Vec<String> = Vec::new();
    for character in characters {
        // "Nightmare Spell (the)": a note the model added, which the text doesn't write.
        let bare = bare_name(character.spelling_in_text());
        let term = bare.as_str();
        if term.is_empty() || seen.contains(&bare) {
            continue;
        }
        seen.push(bare.clone());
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
        // A name with an ordinary word in it ("Old Man Rom", "Ilya's Mother") is translated,
        // even into a language with the same letters.
        let name = bare_name(&character.name);
        let as_written = [name.as_str(), term].into_iter().find(|spelling| {
            !spelling.is_empty() && writes_like(spelling, to) && !has_ordinary_word(spelling, text)
        });
        if let Some(translation) = as_written {
            update.ready.push(GlossaryEntry {
                term: term.to_string(),
                translation: translation.to_string(),
                gender: character.gender,
                edited: false,
                unchecked: true,
                context: character.notes.last().cloned().unwrap_or_default(),
            });
        } else {
            update.to_translate.push(NameToTranslate {
                term: term.to_string(),
                name,
                gender: character.gender,
                note: character.notes.first().cloned().unwrap_or_default(),
            });
        }
    }

    // Short forms get entries of their own, so that "Subaru" is written as the part of
    // "Subaru Natsuki"'s translation it is, and not as the whole name. Asked after the full
    // names, in the same request, so that they agree.
    let known: Vec<String> = characters
        .iter()
        .map(|c| bare_name(c.spelling_in_text()))
        .collect();
    let known: Vec<&str> = known.iter().map(String::as_str).collect();
    for character in characters {
        let full = bare_name(character.spelling_in_text());
        let full_translation = glossary
            .iter()
            .chain(&update.ready)
            .find(|e| e.term == full && e.is_used())
            .map(|e| e.translation.clone());
        for short in short_forms(&full, &known) {
            // Only a part the text uses on its own, as a name: "Han" isn't one if the text
            // always writes "Han Xiao", and "Ilya's" from "Ilya's Mother" never is.
            let alone = !text.is_empty() && {
                let elsewhere = text.replace(full.as_str(), " ");
                elsewhere.lines().any(|line| mentions(line, short))
            };
            let taken = !alone
                || !short
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_uppercase() || !c.is_lowercase())
                || short.contains(['\'', '’'])
                || has_ordinary_word(short, text)
                || glossary.iter().any(|e| e.term == short)
                || seen.iter().any(|s| s == short);
            if taken {
                continue;
            }
            seen.push(short.to_string());
            let note = match &full_translation {
                Some(translation) => format!("Short for {full} ({translation})."),
                None => format!("Short for {full}."),
            };
            if writes_like(short, to) {
                update.ready.push(GlossaryEntry {
                    term: short.to_string(),
                    translation: short.to_string(),
                    gender: character.gender,
                    edited: false,
                    unchecked: true,
                    context: note,
                });
            } else {
                update.to_translate.push(NameToTranslate {
                    term: short.to_string(),
                    name: short.to_string(),
                    gender: character.gender,
                    note,
                });
            }
        }
    }
    update
}

/// Whether `name` has a word that `text` also writes in lowercase, so an ordinary word ("Mother"
/// in "Ilya's Mother", "Old" in "Old Man Rom") rather than part of a name. Only scripts with
/// capitals can show it.
fn has_ordinary_word(name: &str, text: &str) -> bool {
    name.split(|c: char| !c.is_alphabetic())
        .filter(|word| word.chars().next().is_some_and(char::is_uppercase))
        .any(|word| {
            let lower = word.to_lowercase();
            text.split(|c: char| !c.is_alphabetic()).any(|w| w == lower)
        })
}

/// A name without the notes in parentheses the notes sometimes add, as in "Old Wang (the
/// butcher)".
fn bare_name(name: &str) -> String {
    static NOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[(（][^)）]*[)）]").unwrap());
    NOTE.replace_all(name, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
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
        let term = line
            .term
            .trim_start_matches(['-', '*', ' '])
            .trim_matches(['<', '>', ' '])
            .trim();
        // "林雷 = Lin Lei = Il": a small model sometimes chains guesses; the first is the name.
        let first = line
            .translation
            .split(['=', '→'])
            .next()
            .unwrap_or_default();
        let translation = bare_name(first.trim_matches(['*', '"', '<', '>', ' ']));
        let translation = translation.as_str();
        let Some(asked) = names.iter().find(|n| n.term == term) else {
            continue;
        };
        // An echo of the original, even with a note added, isn't a translation.
        if entries.iter().any(|e| e.term == asked.term)
            || translation.is_empty()
            || translation.contains(asked.term.as_str())
            || !writes_like(translation, to)
        {
            continue;
        }
        entries.push(GlossaryEntry {
            term: asked.term.clone(),
            translation: translation.to_string(),
            gender: asked.gender,
            edited: false,
            unchecked: true,
            context: asked.note.clone(),
        });
    }
    entries
}

/// How many new terms one request may add: few enough that the glossary stays a list of what
/// really recurs.
pub const TERMS_PER_PART: usize = 8;

/// At most this many new terms join the glossary from one chapter, however long it is.
pub const TERMS_PER_CHAPTER: usize = 24;

/// How much of the sentence a term was found in is kept to check it by.
const CONTEXT_CHARS: usize = 200;

/// How much text one terms prompt reads; longer chapters go in parts (see `split_chapter`).
const TERMS_TEXT_CHARS: usize = 20_000;

/// Asks for the chapter's recurring terms that aren't people's names (places, ranks, invented
/// words, forms of address) with their translation into `to`, leaving out what the glossary and
/// the character list already have.
pub fn terms_prompt(
    chapter_text: &str,
    glossary: &[GlossaryEntry],
    characters: &[MergedCharacter],
    to: &str,
) -> Prompt {
    let target = language_name(to);
    let known: Vec<&str> = glossary
        .iter()
        .map(|e| e.term.as_str())
        .chain(characters.iter().map(|c| c.spelling_in_text()))
        .filter(|term| mentions(chapter_text, term))
        .collect();
    let candidates = recurring_capitalized(chapter_text)
        .into_iter()
        .filter(|phrase| {
            !known
                .iter()
                .any(|k| mentions(phrase, k) || mentions(k, phrase))
        })
        .take(CANDIDATES)
        .collect::<Vec<_>>();
    let known = if known.is_empty() {
        String::new()
    } else {
        format!(
            "Leave out these, which are already known: {}.\n",
            shorten(&known.join(", "), 1500)
        )
    };
    let checklist = if candidates.is_empty() {
        String::new()
    } else {
        format!(
            "First, a line for each of these capitalized words, which recur in the chapter. \
             An ordinary word a chapter capitalizes in mid-sentence is used as a term of the \
             story's world, so translate it; write - instead of a translation for a person's \
             name:\n{}\nThen ",
            candidates
                .iter()
                .map(|c| format!("{c} = ?"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    Prompt {
        system: format!(
            "You are a literary translator into {target}, keeping a novel's glossary so that its \
             special terms are translated the same way in every chapter."
        ),
        user: format!(
            "{checklist}list up to {TERMS_PER_PART} terms from the chapter below that belong to this \
             story's world and that a translator must write the same way every time: names of \
             places, countries, organizations and races, ranks and titles, kinds of magic, \
             skills and techniques, creatures, invented words, and set ways characters address \
             each other. Leave out people's names. Leave out everyday words a dictionary \
             translates well, even important ones, such as magic, badge, slum, coin or \
             commoner. Fewer terms are better than ordinary ones.\n{known}\n\
             Reply with one line per term in exactly this form, and nothing else:\n\
             <term exactly as the chapter writes it> = <term in {target}>\n\
             If there are none, reply NONE.\n\n<chapter>\n{}\n</chapter>",
            shorten_keeping_lines(chapter_text, TERMS_TEXT_CHARS)
        ),
        max_tokens: 40 * (TERMS_PER_PART + candidates.len()) + 32,
    }
}

/// Candidates asked about in one terms request.
const CANDIDATES: usize = 12;

/// Capitalized words and phrases that come up at least twice in `text` somewhere other than the
/// start of a sentence: "Nightmare Spell", "Aspect". These are what a book's world terms look
/// like in scripts with capitals; elsewhere this finds nothing. Most frequent first.
fn recurring_capitalized(text: &str) -> Vec<String> {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{L}[\p{L}'’-]*").unwrap());
    let capital = |w: &str| w.chars().next().is_some_and(char::is_uppercase);
    let possessive = |w: &str| w.ends_with("'s") || w.ends_with("’s");
    let mut counts: Vec<(String, usize)> = Vec::new();
    for line in text.lines() {
        let words: Vec<(usize, &str)> = WORD
            .find_iter(line)
            .map(|m| (m.start(), m.as_str()))
            .collect();
        let mut i = 0;
        while i < words.len() {
            let (start, word) = words[i];
            if !capital(word) {
                i += 1;
                continue;
            }
            // A run of capitalized words, up to four; a possessive ends it.
            let mut end = i;
            while end + 1 < words.len()
                && end - i < 3
                && !possessive(words[end].1)
                && capital(words[end + 1].1)
            {
                end += 1;
            }
            let next = end + 1;
            let before = line[..start].trim_end_matches([' ', '"', '“', '‘', '\'', '(', '[', '«']);
            let starts_sentence = before.is_empty()
                || before.ends_with(['.', '!', '?', '…', ':', '—'])
                || before.ends_with("...");
            // A sentence's first word says nothing by its capital; an ordinary one ("The") isn't
            // part of the phrase either.
            let mut first = i;
            if starts_sentence && (end == i || has_ordinary_word(word, text)) {
                first += 1;
            }
            if first <= end {
                let joined = words[first..=end]
                    .iter()
                    .map(|(_, w)| *w)
                    .collect::<Vec<_>>()
                    .join(" ");
                let phrase = joined
                    .strip_suffix("'s")
                    .or_else(|| joined.strip_suffix("’s"))
                    .unwrap_or(&joined)
                    .to_string();
                // "I" is no term; "Aspect" and "Aspects" are one.
                if phrase != "I" && !phrase.starts_with("I'") && !phrase.starts_with("I’") {
                    let same = |p: &str| mentions(p, &phrase) && mentions(&phrase, p);
                    match counts.iter_mut().find(|(p, _)| same(p)) {
                        Some((_, n)) => *n += 1,
                        None => counts.push((phrase, 1)),
                    }
                }
            }
            i = next;
        }
    }
    // An ordinary word capitalized now and then ("It", "Drink" opening a line of dialogue) is
    // written in lowercase more often than not; a term of the world isn't.
    let words: Vec<&str> = WORD.find_iter(text).map(|m| m.as_str()).collect();
    let lowercase = |phrase: &str| {
        let lower: Vec<String> = phrase.split(' ').map(str::to_lowercase).collect();
        words
            .windows(lower.len())
            .filter(|window| window.iter().zip(&lower).all(|(w, l)| *w == l.as_str()))
            .count()
    };
    counts.retain(|(phrase, n)| *n >= 2 && *n >= lowercase(phrase));
    counts.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    counts.into_iter().map(|(p, _)| p).collect()
}

/// `text` cut to at most `limit` characters at a line break.
fn shorten_keeping_lines(text: &str, limit: usize) -> &str {
    match text.char_indices().nth(limit) {
        None => text,
        Some((end, _)) => {
            let cut = &text[..end];
            cut.rfind('\n').map_or(cut, |at| &cut[..at])
        }
    }
}

/// Reads the reply to `terms_prompt`: terms the chapter really has, as it writes them, that are
/// new to the glossary, aren't characters, and came back in the target's script.
pub fn parse_terms(
    reply: &str,
    chapter_text: &str,
    glossary: &[GlossaryEntry],
    characters: &[MergedCharacter],
    to: &str,
) -> Vec<GlossaryEntry> {
    let known = |term: &str| {
        let lower = term.to_lowercase();
        glossary.iter().any(|e| e.term.to_lowercase() == lower)
            || characters.iter().any(|c| {
                c.name.trim().to_lowercase() == lower
                    || c.spelling_in_text().trim().to_lowercase() == lower
            })
    };
    // Two spellings of one term, such as its singular and plural, each mention the other.
    let same_term = |a: &str, b: &str| mentions(a, b) && mentions(b, a);
    let mut entries: Vec<GlossaryEntry> = Vec::new();
    for line in parse_glossary(reply) {
        // Small models copy the reply form's "<term>" brackets and the glossary's "(it)" notes.
        let term = bare_name(&line.term)
            .trim_start_matches(['-', '*', '•', ' '])
            .trim_matches(['*', '"', '\'', '‘', '’', '“', '”', '<', '>', ' '])
            .to_string();
        let translation = bare_name(&line.translation)
            .trim_matches(['*', '"', '“', '”', '<', '>', ' '])
            .to_string();
        let in_text = mentions(chapter_text, &term);
        // In scripts with capitals a world term is written as a proper noun or recurs; an
        // everyday word does neither. Scripts without capitals can't show it.
        let proper = is_caseless(&term) || term.chars().any(char::is_uppercase);
        let recurs = chapter_text.lines().filter(|l| mentions(l, &term)).count() >= 2;
        // An echo of a term in another script fails `writes_like`, so needs no check of its own.
        if term.is_empty()
            || !in_text
            || translation.is_empty()
            // A checklist answer for a name ("-"), or one left unanswered ("?").
            || !translation.chars().any(char::is_alphabetic)
            || term.chars().count() > 40
            || term.split_whitespace().count() > 5
            || !writes_like(&translation, to)
            || !(proper || recurs)
            // A phrase handed back unchanged wasn't translated; a single word may be a name.
            || (translation == term && term.split_whitespace().count() > 1)
            || known(&term)
            // "Sunny decided": a character doing something, not a term of the world.
            || characters
                .iter()
                .any(|c| mentions(&term, c.spelling_in_text().trim()))
            || glossary.iter().any(|e| same_term(&e.term, &term))
            || entries.iter().any(|e| same_term(&e.term, &term))
        {
            continue;
        }
        let context = chapter_text
            .lines()
            .find(|line| mentions(line, &term))
            .map(|line| shorten(line, CONTEXT_CHARS))
            .unwrap_or_default();
        entries.push(GlossaryEntry {
            term,
            translation,
            gender: Gender::Unknown,
            edited: false,
            unchecked: true,
            context,
        });
        if entries.len() == TERMS_PER_PART + CANDIDATES {
            break;
        }
    }
    entries
}

/// How much text one request carries: the paragraphs to translate and the story context sent
/// with them. Small models lose track of numbering in long batches and of long context; large
/// ones translate better with more of both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchSize {
    /// Characters of source text in one request.
    pub chars: usize,
    /// Characters of story context (summary, characters, paragraphs before) around it.
    pub context_chars: usize,
}

impl BatchSize {
    /// For small models, such as the on-device ones.
    pub const LOCAL: BatchSize = BatchSize {
        chars: 1200,
        context_chars: 1500,
    };
    /// For large models, such as the cloud ones.
    pub const CLOUD: BatchSize = BatchSize {
        chars: 5000,
        context_chars: 6000,
    };
    /// For the largest models: a whole chapter at once, so the translation keeps one voice, and
    /// all the story context there is.
    pub const WHOLE: BatchSize = BatchSize {
        chars: 40_000,
        context_chars: 40_000,
    };
}

/// The most tokens a translation reply may take: enough for every paragraph of the batch
/// (written out at most about twice as long as the original), whatever its size.
fn reply_tokens(source_chars: usize, paragraphs: usize) -> usize {
    (source_chars * 2 + 64 * paragraphs).clamp(256, 4096.max(source_chars * 3 / 2))
}

/// Groups `(block index, text)` pairs into batches of roughly `size`
/// characters. A paragraph longer than that goes alone.
pub fn batches(paragraphs: &[(usize, String)], size: BatchSize) -> Vec<Vec<(usize, String)>> {
    let limit = size.chars;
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
        .filter(|e| e.is_used() && batch.iter().any(|(_, text)| mentions(text, &e.term)))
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
    let max_tokens = reply_tokens(source_chars, batch.len());
    Prompt {
        system,
        user,
        max_tokens,
    }
}

static NUMBERED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:\*\*)?\[(\d+)\](?:\*\*)?[:.)]?\s*(.*)$").unwrap());

/// "1. text" or "1) text": how some models number paragraphs instead of "[1] text".
static LISTED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:\*\*)?(\d+)[.)](?:\*\*)?\s+(.*)$").unwrap());

/// Maps a reply back to block indexes. Unnumbered lines continue the
/// paragraph before them. Paragraphs missing from the reply are left out,
/// to be retried.
pub fn parse_translation(reply: &str, batch: &[(usize, String)]) -> HashMap<usize, String> {
    // "[1]" as asked, or else "1." if that's how the whole reply numbers them; a paragraph of a
    // "[1]" reply that happens to start with "2." stays text.
    let numbered = if reply.lines().any(|line| NUMBERED.is_match(line)) {
        &NUMBERED
    } else {
        &LISTED
    };
    let mut by_number: HashMap<usize, String> = HashMap::new();
    let mut current: Option<usize> = None;
    // After the last paragraph, a blank line ends the answer: what follows is a remark
    // ("Note: I kept the honorifics"), not translation.
    let mut finished = false;
    for line in reply.lines() {
        if let Some(caps) = numbered.captures(line) {
            let n: usize = caps[1].parse().unwrap_or(0);
            if (1..=batch.len()).contains(&n) {
                current = Some(n);
                finished = false;
                by_number.insert(n, caps[2].trim().to_string());
                continue;
            }
        }
        if line.trim().is_empty() && current == Some(batch.len()) {
            finished = true;
        }
        if finished {
            continue;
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

/// One paragraph of a batch going to the cleanup pass: the original, the machine draft of it,
/// and the glossary names the draft lost (from the draft step).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DraftParagraph {
    pub index: usize,
    pub source: String,
    pub draft: String,
    pub missing_names: Vec<String>,
}

/// What the cleanup pass knows about the story, beyond the batch itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct CleanupContext<'a> {
    /// The story so far, or the chapter summary; may be empty.
    pub summary: &'a str,
    /// The last finished paragraphs before the batch, oldest first, in the target language.
    pub previous: &'a [String],
    pub characters: &'a [MergedCharacter],
    pub glossary: &'a [GlossaryEntry],
    /// The reader's own instructions for the translation, such as a register to use; may be
    /// empty.
    pub instructions: &'a str,
}

/// Splits draft paragraphs into cleanup batches by the size of their original text.
pub fn draft_batches(paragraphs: &[DraftParagraph], size: BatchSize) -> Vec<Vec<DraftParagraph>> {
    let keyed: Vec<(usize, String)> = paragraphs
        .iter()
        .enumerate()
        .map(|(i, p)| (i, p.source.clone()))
        .collect();
    batches(&keyed, size)
        .into_iter()
        .map(|batch| {
            batch
                .into_iter()
                .map(|(i, _)| paragraphs[i].clone())
                .collect()
        })
        .collect()
}

/// How many earlier paragraphs the cleanup pass sees.
const PREVIOUS_PARAGRAPHS: usize = 3;
/// The longest note sent per character.
const NOTE_CHARS: usize = 200;

fn shorten(text: &str, limit: usize) -> String {
    let text = text.trim().replace('\n', " ");
    if text.chars().count() <= limit {
        return text;
    }
    let cut: String = text.chars().take(limit).collect();
    // Back up to a word break when there is one, for scripts that use spaces.
    let cut = match cut.rfind(' ') {
        Some(at) if at > limit / 2 => cut[..at].to_string(),
        _ => cut,
    };
    format!("{}…", cut.trim_end())
}

/// A character's gender as the prompts state it: in words after the name, not as "(she)", which
/// models copy into the translation.
fn gender_note(gender: Gender) -> &'static str {
    match gender {
        Gender::Male => " male.",
        Gender::Female => " female.",
        Gender::Unknown => "",
    }
}

/// Told to every translation prompt that carries story context.
const NOTES_ARE_NOT_TEXT: &str = "The story notes are only for you to get things right; never \
     copy them, or any gender words from them, into the translation.";

/// Removes gender notes a model copied from the prompt into a translation, like "Elsa (she)".
fn without_notes(text: &str) -> String {
    static NOTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\s*[(（]\s*(?:she|he|her|him|female|male)\s*[)）]").unwrap()
    });
    NOTE.replace_all(text, "").trim().to_string()
}

/// The parts of `name` that stand for it alone, as "Rom" for "Old Man Rom": words that identify
/// someone and belong to no other name in `known`. A one-word name has none.
fn short_forms<'a>(name: &'a str, known: &[&str]) -> Vec<&'a str> {
    if name.split_whitespace().count() < 2 {
        return Vec::new();
    }
    name_words(name)
        .into_iter()
        .filter(|word| {
            !known
                .iter()
                .filter(|other| other.trim() != name.trim())
                .any(|other| name_words(other).contains(word))
        })
        .collect()
}

/// Whether `text` mentions `term`, a name or glossary term, the way any language may write it:
/// - Chinese, Japanese and Thai have no spaces between words, and Arabic and Hebrew join
///   prefixes like "the" and "and" to them: the term just has to be in the text.
/// - Elsewhere it has to be there as whole words, each allowed the small changes a word takes
///   in a sentence: any case, except that a capitalized term (a name) stays capitalized, so
///   "Felt" isn't the verb "felt"; and for words over three letters a changed last letter and up
///   to two more ("slum" in "slums", "Москва" in "Москве"). Korean words also take particles
///   ("수바루" in "수바루는").
pub fn mentions(text: &str, term: &str) -> bool {
    let term = term.trim();
    if term.is_empty() {
        return false;
    }
    let script = main_script(term);
    if matches!(
        script,
        Some(Script::Han | Script::Kana | Script::Thai | Script::Arabic | Script::Hebrew)
    ) {
        return text.contains(term);
    }
    let wanted = word_spans(term);
    if wanted.is_empty() {
        return text.contains(term);
    }
    let hangul = script == Some(Script::Hangul);
    let found = word_spans(text);
    found.windows(wanted.len()).any(|window| {
        window
            .iter()
            .zip(&wanted)
            .all(|(found, wanted)| word_matches(found, wanted, hangul))
    })
}

/// The words of `text`, split at anything that isn't a letter or digit.
fn word_spans(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Whether `found` in a text is `wanted` as a sentence may write it; see `mentions`.
fn word_matches(found: &str, wanted: &str, hangul: bool) -> bool {
    let capital = |w: &str| w.chars().next().is_some_and(char::is_uppercase);
    if capital(wanted) && !capital(found) {
        return false;
    }
    let (found, wanted) = (found.to_lowercase(), wanted.to_lowercase());
    let (found_len, wanted_len) = (found.chars().count(), wanted.chars().count());
    if hangul {
        return found.starts_with(&wanted) && found_len <= wanted_len + 3;
    }
    if wanted_len <= 3 {
        return found == wanted;
    }
    let stem_end = wanted.char_indices().last().map_or(0, |(at, _)| at);
    found.starts_with(&wanted[..stem_end]) && found_len <= wanted_len + 2
}

/// The story context sent ahead of a batch: summary, the batch's characters, its names and the
/// paragraphs just before, filled by priority under a budget: the names first, then the
/// characters, the paragraphs just before, and last the summary. `drafts` are any translations
/// of the batch so far, for spotting the characters in them too.
fn story_context(
    sources: &[&str],
    drafts: &[&str],
    context: &CleanupContext,
    size: BatchSize,
) -> String {
    let in_batch = |needle: &str| {
        sources
            .iter()
            .chain(drafts)
            .any(|text| mentions(text, needle))
    };
    let mut budget = size.context_chars;
    let take = |text: String, budget: &mut usize| -> Option<String> {
        let len = text.chars().count();
        (len <= *budget).then(|| {
            *budget -= len;
            text
        })
    };

    // Every name known, to tell which short forms point at only one of them.
    let known: Vec<&str> = context
        .glossary
        .iter()
        .filter(|e| e.is_used())
        .map(|e| e.term.as_str())
        .chain(context.characters.iter().map(|c| c.name.trim()))
        .chain(
            context
                .characters
                .iter()
                .map(|c| c.spelling_in_text().trim()),
        )
        .collect();
    // The short form of `name` the batch's source text uses, as "Rom" for "Old Man Rom".
    let short_form = |name: &str| -> Option<String> {
        short_forms(name, &known)
            .into_iter()
            .find(|word| sources.iter().any(|text| mentions(text, word)))
            .map(str::to_string)
    };

    let mut names = Vec::new();
    let mut has_short_forms = false;
    for entry in context.glossary.iter().filter(|e| e.is_used()) {
        let line = if sources.iter().any(|text| mentions(text, &entry.term)) {
            format!("- {} → {}\n", entry.term, entry.translation)
        } else if let Some(short) = short_form(&entry.term).filter(|short| {
            !context
                .glossary
                .iter()
                .any(|e| e.term == *short && e.is_used())
        }) {
            has_short_forms = true;
            format!(
                "- {short}, short for {} → {}\n",
                entry.term, entry.translation
            )
        } else {
            continue;
        };
        names.extend(take(line, &mut budget));
    }

    let mut characters = Vec::new();
    for character in context.characters {
        let spelled = character.spelling_in_text();
        let translated = context
            .glossary
            .iter()
            .find(|e| e.term == spelled && e.is_used())
            .map(|e| e.translation.as_str());
        let present = in_batch(spelled)
            || in_batch(character.name.trim())
            || translated.is_some_and(&in_batch)
            || short_form(spelled).is_some()
            || short_form(character.name.trim()).is_some();
        if !present {
            continue;
        }
        let note = character.notes.last().map(|n| shorten(n, NOTE_CHARS));
        let line = format!(
            "- {}:{}{}\n",
            translated.unwrap_or(character.name.trim()),
            gender_note(character.gender),
            note.map(|n| format!(" {n}")).unwrap_or_default()
        );
        characters.extend(take(line, &mut budget));
    }

    let mut previous: Vec<String> = Vec::new();
    for paragraph in context.previous.iter().rev().take(PREVIOUS_PARAGRAPHS) {
        let line = format!("{}\n", shorten(paragraph, 600));
        match take(line, &mut budget) {
            Some(line) => previous.insert(0, line),
            None => break,
        }
    }

    let summary = (!context.summary.trim().is_empty())
        .then(|| shorten(context.summary, budget.saturating_sub(1)))
        .filter(|s| s.chars().count() > 40);

    let mut user = String::new();
    if let Some(summary) = summary {
        user.push_str(&format!("The story so far:\n{summary}\n\n"));
    }
    if !characters.is_empty() {
        user.push_str("Characters in these paragraphs:\n");
        user.extend(characters);
        user.push('\n');
    }
    if !names.is_empty() {
        user.push_str(if has_short_forms {
            "Always write these names like this. For \"Rom, short for Old Man Rom\", write \
             only the part that means Rom, not the whole name:\n"
        } else {
            "Always write these names like this:\n"
        });
        user.extend(names);
        user.push('\n');
    }
    if !previous.is_empty() {
        user.push_str("The paragraphs just before, already translated (do not repeat them):\n");
        user.extend(previous);
        user.push('\n');
    }
    user
}

/// `system` with the reader's instructions, which come after the app's and win over its style
/// guidance, but not over the reply's form.
fn with_instructions(system: String, context: &CleanupContext) -> String {
    let instructions = context.instructions.trim();
    if instructions.is_empty() {
        return system;
    }
    format!(
        "{system}\nThe reader also asks for this; follow it, keeping the reply in the same form:\n\
         {instructions}"
    )
}

/// The prompt that translates a batch directly, with the same story context the cleanup pass
/// gets but no machine draft.
pub fn context_translation_prompt(
    batch: &[(usize, String)],
    from: Option<&str>,
    to: &str,
    context: &CleanupContext,
    size: BatchSize,
) -> Prompt {
    let target = language_name(to);
    let source = from.map(language_name).unwrap_or("the original");
    let system = format!(
        "You are a literary translator into {target}. Translate fiction from {source} into \
         natural, fluent {target} that keeps the original's tone, dialogue style and meaning. \
         Use the story context you are given to get names, genders and pronouns right. \
         Translate everything; never summarize, skip, explain or add notes. Your reply is \
         written entirely in {target}.\n\
         The input is numbered paragraphs like \"[1] text\". Reply with exactly the same \
         numbers, one translated paragraph per number, in the form \"[1] translation\", and \
         nothing else."
    );
    let system = with_instructions(format!("{system}\n{NOTES_ARE_NOT_TEXT}"), context);
    let sources: Vec<&str> = batch.iter().map(|(_, text)| text.as_str()).collect();
    let mut user = story_context(&sources, &[], context, size);
    user.push_str(&title_marks_note(&sources, target));
    user.push_str(&format!("Translate these paragraphs into {target}.\n"));
    for (n, (_, text)) in batch.iter().enumerate() {
        user.push_str(&format!("[{}] {}\n", n + 1, text.replace('\n', " ")));
    }
    user.push_str(&format!(
        "\nNow write all {} paragraphs in {target}, numbered the same way.",
        batch.len()
    ));
    let source_chars: usize = sources.iter().map(|t| t.chars().count()).sum();
    Prompt {
        system,
        user,
        max_tokens: reply_tokens(source_chars, batch.len()),
    }
}

/// When the original marks titles with "<<…>>", as text converted from Chinese 《…》 often
/// does: models copy the marks as they are unless told what they stand for.
fn title_marks_note(sources: &[&str], target: &str) -> String {
    let marked = sources.iter().any(|text| {
        text.find("<<")
            .is_some_and(|start| text[start..].contains(">>"))
    });
    if !marked {
        return String::new();
    }
    format!(
        "The original writes \"<<\" and \">>\" around titles (of books, techniques and the \
         like): write each title with the title marks {target} uses, not with \"<<\" and \
         \">>\".\n"
    )
}

/// Maps a reply to `context_translation_prompt` back to block indexes, keeping the paragraphs
/// that came back in the target language, without notes copied from the prompt. Paragraphs
/// missing from the reply are left out, to be asked again.
pub fn parse_direct(reply: &str, batch: &[(usize, String)], to: &str) -> HashMap<usize, String> {
    let mut parsed = parse_translation(reply, batch);
    parsed.retain(|index, text| {
        *text = without_notes(text);
        !text.is_empty()
            && batch
                .iter()
                .find(|(i, _)| i == index)
                .is_some_and(|(_, source)| looks_translated(source, text, to))
    });
    parsed
}

/// The prompt that turns a batch of machine drafts into finished translation, using the story's
/// context to fix names, genders, pronouns and mistranslations. Context is filled by priority
/// under a budget: the batch's names first, then its characters, the paragraphs just before,
/// and last the summary.
pub fn cleanup_prompt(
    batch: &[DraftParagraph],
    from: Option<&str>,
    to: &str,
    context: &CleanupContext,
    size: BatchSize,
) -> Prompt {
    let target = language_name(to);
    let source = from.map(language_name).unwrap_or("the original");
    let system = format!(
        "You are a literary translator and editor working into {target}. Each numbered \
         paragraph comes with the {source} original and a rough machine draft in {target}. \
         Rewrite every draft into natural, fluent {target} that says exactly what the original \
         says. Drafts are often wrong: check every sentence against the original and fix \
         mistranslated words, wrong pronouns and genders, wrong names, and dialogue or \
         sentences the draft dropped or added. Keep what is already right. Never summarize, \
         skip, explain or add notes.\n\
         Reply with exactly the same numbers, one finished paragraph per number, in the form \
         \"[1] translation\", and nothing else."
    );
    let system = with_instructions(format!("{system}\n{NOTES_ARE_NOT_TEXT}"), context);

    let sources: Vec<&str> = batch.iter().map(|p| p.source.as_str()).collect();
    let drafts: Vec<&str> = batch.iter().map(|p| p.draft.as_str()).collect();
    let mut user = story_context(&sources, &drafts, context, size);
    user.push_str(&title_marks_note(&sources, target));
    for (n, paragraph) in batch.iter().enumerate() {
        user.push_str(&format!(
            "[{}]\nOriginal: {}\nDraft: {}\n",
            n + 1,
            paragraph.source.replace('\n', " "),
            paragraph.draft.replace('\n', " ")
        ));
        if !paragraph.missing_names.is_empty() {
            user.push_str(&format!(
                "(The draft lost {}; put it back.)\n",
                paragraph.missing_names.join(", ")
            ));
        }
    }
    user.push_str(&format!(
        "\nNow write all {} finished paragraphs in {target}, numbered the same way.",
        batch.len()
    ));

    let source_chars: usize = batch.iter().map(|p| p.source.chars().count()).sum();
    let draft_chars: usize = batch.iter().map(|p| p.draft.chars().count()).sum();
    let max_tokens = reply_tokens(source_chars.max(draft_chars / 2), batch.len());
    Prompt {
        system,
        user,
        max_tokens,
    }
}

/// The words of `text` worth comparing: longer words where words are spaced, else pairs of
/// characters.
fn words(text: &str, language: &str) -> HashSet<String> {
    let lower = text.to_lowercase();
    if matches!(language, "zh" | "ja" | "th" | "lo" | "my" | "km") {
        let letters: Vec<char> = lower.chars().filter(|c| c.is_alphanumeric()).collect();
        return letters.windows(2).map(|w| w.iter().collect()).collect();
    }
    lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4)
        .map(str::to_string)
        .collect()
}

/// How much of `draft` shows up in `reply`, and in how many words.
fn overlap(reply: &HashSet<String>, draft: &HashSet<String>) -> (f32, usize) {
    let shared = draft.intersection(reply).count();
    (shared as f32 / draft.len().max(1) as f32, shared)
}

/// Whether a reply paragraph answers its own draft: small models sometimes shift numbering,
/// merge neighbours into one paragraph or repeat them. A reply that matches another draft better
/// than its own, or takes in most of another, is out of place.
fn in_its_place(reply: &HashSet<String>, own: usize, drafts: &[HashSet<String>]) -> bool {
    let (own_share, _) = overlap(reply, &drafts[own]);
    drafts.iter().enumerate().all(|(j, draft)| {
        let (share, shared) = overlap(reply, draft);
        j == own || shared < 2 || (share <= own_share && share < 0.5)
    })
}

/// A paragraph after the cleanup pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinishedParagraph {
    pub index: usize,
    pub text: String,
    /// False when the reply was missing or unusable and the draft was kept.
    pub cleaned: bool,
}

static ECHOED_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:\*\*)?(?:draft|translation|finished|corrected|final)(?:\*\*)?\s*[:：]\s*")
        .unwrap()
});

/// Maps a cleanup reply back to the batch. Every paragraph comes back: one the reply skipped,
/// left in the original's script, or cut far shorter than its draft keeps the draft.
pub fn parse_cleanup(reply: &str, batch: &[DraftParagraph], to: &str) -> Vec<FinishedParagraph> {
    let keyed: Vec<(usize, String)> = batch
        .iter()
        .enumerate()
        .map(|(i, p)| (i, p.source.clone()))
        .collect();
    let mut replies = parse_translation(reply, &keyed);
    let draft_words: Vec<HashSet<String>> = batch.iter().map(|p| words(&p.draft, to)).collect();
    batch
        .iter()
        .enumerate()
        .map(|(i, paragraph)| {
            let cleaned = replies
                .remove(&i)
                .map(|text| without_notes(&ECHOED_LABEL.replace(&text, "")))
                .filter(|text| {
                    let len = text.chars().count();
                    let draft = paragraph.draft.chars().count();
                    !text.starts_with("Original")
                        && len * 5 >= draft * 2
                        && looks_translated(&paragraph.source, text, to)
                        && in_its_place(&words(text, to), i, &draft_words)
                });
            FinishedParagraph {
                index: paragraph.index,
                cleaned: cleaned.is_some(),
                text: cleaned.unwrap_or_else(|| paragraph.draft.clone()),
            }
        })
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
    // Runs of letters in one script. A run in the source's script that starts with a capital
    // is a name or an acronym ("NPC") kept as written, which translations often do: it counts
    // for neither side.
    let mut letters: Vec<Script> = Vec::new();
    let mut run: Vec<(char, Script)> = Vec::new();
    let flush = |run: &mut Vec<(char, Script)>, letters: &mut Vec<Script>| {
        let kept_name = run
            .first()
            .is_some_and(|(c, script)| *script == source && c.is_uppercase());
        if !kept_name {
            letters.extend(run.iter().map(|(_, script)| *script));
        }
        run.clear();
    };
    for c in translation.chars() {
        match script_of(c) {
            Some(script) if run.last().is_none_or(|(_, last)| *last == script) => {
                run.push((c, script))
            }
            Some(script) => {
                flush(&mut run, &mut letters);
                run.push((c, script));
            }
            None => flush(&mut run, &mut letters),
        }
    }
    flush(&mut run, &mut letters);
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

/// What's wrong with each translated paragraph of a batch, as notes for asking again: trusted
/// glossary terms the source uses that the translation doesn't write the glossary's way (entries
/// the reader wrote or checked), and paragraphs
/// much shorter than the batch's others, compared with their sources, which usually means
/// sentences were left out. Comparing within the batch needs no figures for each language.
pub fn translation_problems(
    batch: &[(usize, String)],
    done: &HashMap<usize, String>,
    glossary: &[GlossaryEntry],
) -> HashMap<usize, Vec<String>> {
    let mut problems: HashMap<usize, Vec<String>> = HashMap::new();
    let ratio = |source: &str, text: &str| {
        text.chars().count() as f32 / source.chars().count().max(1) as f32
    };
    let mut ratios: Vec<f32> = batch
        .iter()
        .filter(|(_, source)| source.chars().count() >= SHORT_CHECK_CHARS)
        .filter_map(|(index, source)| Some(ratio(source, done.get(index)?)))
        .collect();
    ratios.sort_by(f32::total_cmp);
    let usual = (ratios.len() >= 3).then(|| ratios[ratios.len() / 2]);
    for (index, source) in batch {
        let Some(text) = done.get(index) else {
            continue;
        };
        let mut notes = Vec::new();
        // Only entries the reader wrote or checked are held to. The assistant's own entries,
        // names included, may be wrong (a small model spelled "Sunny" as "Sandy"), and asking
        // again to follow one would make the translation worse.
        let trusted = |e: &&GlossaryEntry| e.is_used() && (e.edited || !e.unchecked);
        for entry in glossary.iter().filter(trusted) {
            if mentions(source, &entry.term) && !mentions(text, &entry.translation) {
                notes.push(format!(
                    "write \"{}\" as \"{}\"",
                    entry.term, entry.translation
                ));
            }
        }
        if let Some(usual) = usual {
            if source.chars().count() >= SHORT_CHECK_CHARS && ratio(source, text) < usual * 0.6 {
                notes.push("translate every sentence; the last attempt left some out".into());
            }
        }
        if !notes.is_empty() {
            problems.insert(*index, notes);
        }
    }
    problems
}

/// Whether `retry` of paragraph `index` has fewer problems than what `done` holds for it.
pub fn retry_is_better(
    batch: &[(usize, String)],
    done: &HashMap<usize, String>,
    glossary: &[GlossaryEntry],
    index: usize,
    retry: &str,
) -> bool {
    let count = |done: &HashMap<usize, String>| {
        translation_problems(batch, done, glossary)
            .get(&index)
            .map_or(0, Vec::len)
    };
    let mut with_retry = done.clone();
    with_retry.insert(index, retry.to_string());
    count(&with_retry) < count(done)
}

/// Paragraphs shorter than this are too short to tell a left-out sentence by length.
const SHORT_CHECK_CHARS: usize = 120;

/// `prompt` for asking again, told what was wrong the first time.
pub fn with_problems(mut prompt: Prompt, problems: &[String]) -> Prompt {
    if !problems.is_empty() {
        prompt
            .user
            .push_str("\n\nAn earlier attempt got this wrong; this time ");
        prompt.user.push_str(&problems.join("; "));
        prompt.user.push('.');
    }
    prompt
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
    fn the_readers_instructions_reach_both_prompts() {
        let batch = vec![(0, "Hello, Sunny-san.".to_string())];
        let mut context = CleanupContext::default();
        let plain =
            context_translation_prompt(&batch, Some("en"), "fr", &context, BatchSize::CLOUD);
        assert!(!plain.system.contains("The reader also asks"));

        context.instructions = "  Keep honorifics like -san.\n";
        let direct =
            context_translation_prompt(&batch, Some("en"), "fr", &context, BatchSize::CLOUD);
        assert!(direct
            .system
            .ends_with("same form:\nKeep honorifics like -san."));
        let drafts = [DraftParagraph {
            index: 0,
            source: batch[0].1.clone(),
            draft: "Bonjour, Sunny-san.".into(),
            missing_names: vec![],
        }];
        let cleanup = cleanup_prompt(&drafts, Some("en"), "fr", &context, BatchSize::CLOUD);
        assert!(cleanup.system.contains("Keep honorifics like -san."));
    }

    #[test]
    fn title_marks_are_explained_only_when_the_text_has_them() {
        let context = CleanupContext::default();
        let marked = paras(&["He read <<Tom's Introduction to Machinery>>."]);
        let prompt =
            context_translation_prompt(&marked, Some("en"), "fr", &context, BatchSize::CLOUD);
        assert!(prompt.user.contains("title marks French uses"));
        let none = paras(&["He read a book.", "Shift a >> b, then b << c."]);
        let prompt =
            context_translation_prompt(&none, Some("en"), "fr", &context, BatchSize::CLOUD);
        assert!(!prompt.user.contains("title marks"));
    }

    #[test]
    fn replies_from_other_models_are_read_too() {
        let batch = paras(&["Hello.", "Goodbye."]);
        let by_index = |reply: &str| {
            let mut got: Vec<(usize, String)> =
                parse_translation(reply, &batch).into_iter().collect();
            got.sort();
            got
        };
        let both = vec![(0, "Bonjour.".to_string()), (2, "Au revoir.".to_string())];
        // Numbered as a list instead of "[1]".
        assert_eq!(by_index("1. Bonjour.\n2. Au revoir."), both);
        assert_eq!(by_index("**1)** Bonjour.\n**2)** Au revoir."), both);
        // A preamble before, and a remark after the last paragraph.
        assert_eq!(
            by_index("Here is the translation:\n\n[1] Bonjour.\n[2] Au revoir.\n\nNote: I kept it short."),
            both
        );
        // A line of a "[1]" reply that starts like a list stays part of its paragraph.
        assert_eq!(
            by_index("[1] Bonjour.\n[2] Au revoir,\n2. dit-il."),
            vec![
                (0, "Bonjour.".to_string()),
                (2, "Au revoir, 2. dit-il.".to_string())
            ]
        );
    }

    #[test]
    fn problems_name_missed_terms_and_left_out_sentences() {
        let long = |n: usize| "Sunny walked on. ".repeat(n);
        let batch = vec![
            (0, long(10)),
            (1, long(10)),
            (2, long(10)),
            (3, "The Spell chose Sunny with a chain.".to_string()),
        ];
        let mut glossary = parse_glossary("Spell = Sortilège\nSunny = Sunny\nchain = corde");
        // The assistant's guess, which the reader hasn't checked: not held to.
        glossary[2].unchecked = true;
        let done: HashMap<usize, String> = [
            (0, "Sunny marcha. ".repeat(10)),
            (1, "Sunny marcha. ".repeat(10)),
            (2, "Sunny marcha. ".repeat(3)),
            (3, "Le Sort choisit Sunny avec une chaîne.".to_string()),
        ]
        .into();
        let problems = translation_problems(&batch, &done, &glossary);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[&2][0].contains("every sentence"));
        assert_eq!(problems[&3], ["write \"Spell\" as \"Sortilège\""]);
        assert!(retry_is_better(
            &batch,
            &done,
            &glossary,
            3,
            "Le Sortilège choisit Sunny avec une chaîne."
        ));
        assert!(!retry_is_better(
            &batch,
            &done,
            &glossary,
            3,
            "Le Sort choisit Sunny !"
        ));
        assert!(retry_is_better(
            &batch,
            &done,
            &glossary,
            2,
            &"Sunny marcha. ".repeat(9)
        ));

        let prompt = with_problems(
            Prompt {
                system: String::new(),
                user: "[1] x".into(),
                max_tokens: 10,
            },
            &problems[&3],
        );
        assert!(prompt
            .user
            .ends_with("this time write \"Spell\" as \"Sortilège\"."));
    }

    #[test]
    fn batches_respect_the_size() {
        let long = "x".repeat(800);
        let paragraphs = paras(&[&long, &long, "short", &"y".repeat(3000)]);
        let local = batches(&paragraphs, BatchSize::LOCAL);
        let sizes: Vec<usize> = local.iter().map(Vec::len).collect();
        assert_eq!(sizes, [1, 2, 1]);
        assert_eq!(local[1][1].0, 4);
        assert_eq!(batches(&paragraphs, BatchSize::CLOUD).len(), 1);
        assert!(batches(&[], BatchSize::LOCAL).is_empty());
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
            ..GlossaryEntry::default()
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
    fn recurring_capitalized_phrases_are_offered_as_candidates() {
        let text = "The Nightmare Spell chose him. He checked the Aspect.\n\
                    \"Aspects are rare,\" Sunny said. The Nightmare Spell was cruel.\n\
                    Sunny's Aspect glowed. Then he slept. Then he woke.\n\
                    An old Spell. He said, \"Drink it.\" She said, \"Drink!\"\n\
                    They drink and drink and drink.";
        let found = recurring_capitalized(text);
        // "Then" and "The" only start sentences, "Sunny" comes up once elsewhere, and "Drink"
        // is mostly written "drink".
        assert_eq!(found, ["Nightmare Spell", "Aspect"]);
        assert!(recurring_capitalized("林雷举起木剑。林雷笑了。").is_empty());

        // Known terms aren't offered again.
        let glossary = parse_glossary("Nightmare Spell = Sortilège du Cauchemar");
        let prompt = terms_prompt(text, &glossary, &[], "fr");
        assert!(
            prompt
                .user
                .contains("for a person's name:\nAspect = ?\nThen list up to"),
            "{}",
            prompt.user
        );
        let terms = parse_terms(
            "Aspect’ = Aspect\nSunny = -\nDormant = ?\nNightmare Spell = Sortilège",
            text,
            &[],
            &[],
            "fr",
        );
        let kept: Vec<&str> = terms.iter().map(|e| e.term.as_str()).collect();
        assert_eq!(kept, ["Aspect", "Nightmare Spell"]);
    }

    #[test]
    fn short_forms_get_their_own_entries() {
        let characters = [
            character("Subaru Natsuki", "", Gender::Male),
            character("Felt", "", Gender::Female),
        ];
        let glossary = parse_glossary("Subaru Natsuki = ナツキ・スバル (he)");
        let text = "Subaru Natsuki woke. Subaru laughed. \"Natsuki?\" Felt asked.";
        let update = glossary_update(&characters, &glossary, text, "ja");
        let asked: Vec<(&str, &str)> = update
            .to_translate
            .iter()
            .map(|n| (n.term.as_str(), n.note.as_str()))
            .collect();
        assert_eq!(
            asked,
            [
                ("Felt", "Felt note"),
                ("Subaru", "Short for Subaru Natsuki (ナツキ・スバル)."),
                ("Natsuki", "Short for Subaru Natsuki (ナツキ・スバル)."),
            ]
        );
        assert_eq!(update.to_translate[1].gender, Gender::Male);

        // Into a language with the same letters, they're ready as they are.
        let update = glossary_update(&characters, &[], text, "fr");
        let ready: Vec<&str> = update.ready.iter().map(|e| e.term.as_str()).collect();
        assert_eq!(ready, ["Subaru Natsuki", "Felt", "Subaru", "Natsuki"]);

        // A part the text never uses alone gets no entry: "Han Xiao" is always "Han Xiao".
        let han = [character("Han Xiao", "", Gender::Male)];
        let update = glossary_update(&han, &[], "Han Xiao woke. Han Xiao sighed.", "fr");
        let ready: Vec<&str> = update.ready.iter().map(|e| e.term.as_str()).collect();
        assert_eq!(ready, ["Han Xiao"]);

        // A name with an ordinary word in it is translated, even into French; a name that
        // only ever comes capitalized is copied.
        let characters = [
            character("Old Man Rom", "", Gender::Male),
            character("Ilya's Mother", "", Gender::Female),
            character("Lord Valentin", "", Gender::Male),
        ];
        let text = "The old man laughed. His mother waited. Lord Valentin bowed.\n\
                    Rom nodded. Valentin smiled.";
        let update = glossary_update(&characters, &[], text, "fr");
        let asked: Vec<&str> = update
            .to_translate
            .iter()
            .map(|n| n.term.as_str())
            .collect();
        let ready: Vec<&str> = update.ready.iter().map(|e| e.term.as_str()).collect();
        assert_eq!(asked, ["Old Man Rom", "Ilya's Mother"]);
        assert_eq!(ready, ["Lord Valentin", "Rom", "Valentin"]);

        // Once "Subaru" has its own entry, the prompt gives that and not the whole name.
        let glossary = parse_glossary("Subaru Natsuki = ナツキ・スバル (he)\nSubaru = スバル (he)");
        let context = CleanupContext {
            glossary: &glossary,
            ..CleanupContext::default()
        };
        let batch = paras(&["Subaru looked at his stomach."]);
        let user =
            context_translation_prompt(&batch, Some("en"), "ja", &context, BatchSize::CLOUD).user;
        assert!(user.contains("- Subaru → スバル\n"), "{user}");
        assert!(!user.contains("short for"), "{user}");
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
        let update = glossary_update(&characters, &glossary, "", "en");
        // New names wait for the reader to check them, with what the notes say; a gender learned
        // for an entry already there doesn't make it new.
        let added = |term: &str, name: &str| GlossaryEntry {
            unchecked: true,
            context: format!("{name} note"),
            ..entry(term, name, Gender::Male, false)
        };
        assert_eq!(
            update.ready,
            [
                added("林雷", "Lin Lei"),
                entry("迪莉娅", "Delia", Gender::Female, false),
                added("沃顿", "Wharton"),
            ]
        );
        assert!(update.to_translate.is_empty());

        // Into Arabic the names need its script, so the model is asked.
        let update = glossary_update(&characters, &[], "", "ar");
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
        let update = glossary_update(&[character("Felt", "", Gender::Female)], &[], "", "fr");
        let added = |term: &str, translation: &str, gender: Gender, name: &str| GlossaryEntry {
            unchecked: true,
            context: format!("{name} note"),
            ..entry(term, translation, gender, false)
        };
        assert_eq!(
            update.ready,
            [added("Felt", "Felt", Gender::Female, "Felt")]
        );
        // Into Japanese, Chinese names are already written right.
        let update = glossary_update(&[character("Lin Lei", "林雷", Gender::Male)], &[], "", "ja");
        assert_eq!(
            update.ready,
            [added("林雷", "林雷", Gender::Male, "Lin Lei")]
        );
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
            "",
            "ar",
        )
        .to_translate;
        let prompt = name_translation_prompt(&names, "ar");
        assert!(prompt.user.contains("- 林雷 (Lin Lei, he): Lin Lei note"));
        let reply = "Here are the names:\n- 林雷 = لين لي\n**迪莉娅** = Delia\n希尔曼 = 希尔曼\n沃顿 = وارتون";
        let entries = parse_name_translations(reply, &names, "ar");
        // Delia came back in Latin letters, Hillman untranslated, Wharton wasn't asked.
        let expected = GlossaryEntry {
            unchecked: true,
            context: "Lin Lei note".into(),
            ..entry("林雷", "لين لي", Gender::Male, false)
        };
        assert_eq!(entries, [expected]);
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

        // Names and acronyms kept as written don't make a short line look untranslated, but
        // the rest of a sentence left in English does.
        let en = "If I'm an NPC... I should be protected by the system... right?";
        assert!(looks_translated(
            en,
            "もし俺がNPCなら……システムによって守られているはず……だよな？",
            "ja"
        ));
        assert!(!looks_translated(
            en,
            "If I'm an NPC... 守られているはず",
            "ja"
        ));
        assert!(!looks_translated(en, en, "ja"));
    }

    fn draft(index: usize, source: &str, draft: &str) -> DraftParagraph {
        DraftParagraph {
            index,
            source: source.into(),
            draft: draft.into(),
            missing_names: Vec::new(),
        }
    }

    fn noted(name: &str, original: &str, gender: Gender, note: &str) -> MergedCharacter {
        MergedCharacter {
            name: name.into(),
            notes: vec![note.into()],
            chapters: vec!["1".into()],
            original: original.into(),
            gender,
        }
    }

    #[test]
    fn cleanup_prompt_sends_the_batchs_context() {
        let mut first = draft(4, "林雷点了点头。", "Linley a frappé la tête.");
        first.missing_names = vec!["Doehring".into()];
        let batch = [first, draft(6, "“你来了。”德林说。", "dit Doehring.")];
        let glossary = parse_glossary("林雷 = Linley (he)\n德林 = Doehring (he)\n沃顿 = Wharton");
        let characters = [
            noted("Linley", "林雷", Gender::Male, "A young mage."),
            noted("Wharton", "沃顿", Gender::Male, "Linley's brother."),
        ];
        let previous = [
            "Un.".to_string(),
            "Deux.".into(),
            "Trois.".into(),
            "Quatre.".into(),
        ];
        let context = CleanupContext {
            summary: "Linley trains with the ring spirit Doehring Cowart in Wushan town.",
            previous: &previous,
            characters: &characters,
            glossary: &glossary,
            instructions: "",
        };
        let prompt = cleanup_prompt(&batch, Some("zh"), "fr", &context, BatchSize::LOCAL);
        let user = &prompt.user;
        assert!(user.contains("- 林雷 → Linley\n"));
        assert!(user.contains("- 德林 → Doehring\n"));
        assert!(!user.contains("沃顿"), "unused names stay out");
        assert!(user.contains("- Linley: male. A young mage."));
        assert!(!user.contains("(he)"), "models copy gender marks like this");
        assert!(!user.contains("Wharton"));
        assert!(!user.contains("Un."), "only the last few paragraphs");
        assert!(user.contains("Deux.\nTrois.\nQuatre."));
        assert!(user.contains("ring spirit"));
        assert!(user.contains("[1]\nOriginal: 林雷点了点头。\nDraft: Linley a frappé la tête.\n(The draft lost Doehring; put it back.)\n[2]"));
        assert!(user.trim_end().ends_with("numbered the same way."));
        assert!(prompt.system.contains("French"));
    }

    #[test]
    fn cleanup_context_gives_way_to_names_when_short_of_room() {
        let batch = [draft(0, "林雷点了点头。", "Linley nodded.")];
        let glossary = parse_glossary("林雷 = Linley");
        let previous = ["a".repeat(600), "b".repeat(600), "c".repeat(600)];
        let summary = "y ".repeat(2000);
        let context = CleanupContext {
            summary: &summary,
            previous: &previous,
            characters: &[],
            glossary: &glossary,
            instructions: "",
        };
        let prompt = cleanup_prompt(&batch, None, "en", &context, BatchSize::LOCAL);
        let user = &prompt.user;
        assert!(user.contains("- 林雷 → Linley"));
        assert!(user.contains(&"c".repeat(600)) && user.contains(&"b".repeat(600)));
        assert!(
            !user.contains("aaa"),
            "the oldest paragraph is dropped first"
        );
        let before_batch = user[..user.find("[1]").unwrap()].chars().count();
        assert!(before_batch < 1500 + 250, "context stays near the budget");
    }

    #[test]
    fn cleanup_keeps_the_draft_when_the_reply_is_unusable() {
        let batch = [
            draft(2, "他点了点头。", "Il a frappé la tête."),
            draft(5, "“你来了。”", "« Tu es là. »"),
            draft(
                7,
                "林雷笑了，然后转身离开了房间。",
                "Linley sourit, puis quitta la pièce.",
            ),
            draft(9, "天黑了。", "Il faisait nuit."),
        ];
        let reply = "[1] Draft: Il hocha la tête.\n[2] 你来了。\n[3] Linley.\n";
        let finished = parse_cleanup(reply, &batch, "fr");
        let texts: Vec<(&str, bool)> = finished
            .iter()
            .map(|p| (p.text.as_str(), p.cleaned))
            .collect();
        assert_eq!(
            texts,
            [
                ("Il hocha la tête.", true),
                ("« Tu es là. »", false),
                ("Linley sourit, puis quitta la pièce.", false),
                ("Il faisait nuit.", false),
            ]
        );
        assert_eq!(
            finished.iter().map(|p| p.index).collect::<Vec<_>>(),
            [2, 5, 7, 9]
        );
    }

    #[test]
    fn draft_batches_split_on_the_original_text() {
        let long = "字".repeat(800);
        let paragraphs = [
            draft(0, &long, "a"),
            draft(1, &long, "b"),
            draft(3, "短", "c"),
        ];
        let sizes: Vec<Vec<usize>> = draft_batches(&paragraphs, BatchSize::LOCAL)
            .iter()
            .map(|b| b.iter().map(|p| p.index).collect())
            .collect();
        assert_eq!(sizes, [vec![0], vec![1, 3]]);
    }

    #[test]
    fn cleanup_rejects_replies_out_of_their_place() {
        let batch = [
            draft(
                0,
                "林雷走进房间，德林看着他说：“你来了。”",
                "Lin Lei est entré dans la pièce, et Delain a regardé et a dit: \"Oh, tu es là.",
            ),
            draft(
                1,
                "林雷点点头，把剑递给了德林。",
                "Lin Lei a frappé la tête et a remis l'épée à Delain.",
            ),
            draft(
                2,
                "德林笑了，他告诉林雷明天再来。",
                "Delain sourit et dit à Lin Lei qu'il reviendra demain.",
            ),
        ];
        // A real reply from the 3B model: merged, shifted, then repeated.
        let shifted =
            "[1] Lin Lei est entré dans la pièce, et Delain a regardé et a dit: \"Tu es là.\"\n\
            Lin Lei a hoché la tête, puis il a remis l'épée à Delain.\n\
            [2] Delain sourit, et il a informé Lin Lei qu'il reviendrait demain.\n\
            [3] Lin Lei est entré dans la pièce, et Delain a regardé et a dit: \"Oh, tu es là.\"\n\
            Lin Lei a hoché la tête, puis il a remis l'épée à Delain.";
        let finished = parse_cleanup(shifted, &batch, "fr");
        assert!(finished.iter().all(|p| !p.cleaned), "{finished:?}");

        let aligned =
            "[1] Lin Lei entra dans la pièce ; Delain le regarda et dit : « Tu es là. »\n\
            [2] Lin Lei hocha la tête et remit l'épée à Delain.\n\
            [3] Delain sourit et dit à Lin Lei de revenir demain.";
        let finished = parse_cleanup(aligned, &batch, "fr");
        assert!(finished.iter().all(|p| p.cleaned), "{finished:?}");
    }

    #[test]
    fn notes_in_parentheses_stay_out_of_glossary_names() {
        let characters = [
            noted(
                "林雷 (the main character)",
                "林雷",
                Gender::Male,
                "the hero",
            ),
            noted("Old Wang (the butcher)", "老王", Gender::Male, "sells meat"),
        ];
        let update = glossary_update(&characters, &[], "", "en");
        assert_eq!(update.ready.len(), 1);
        assert_eq!(update.ready[0].translation, "Old Wang");
        assert_eq!(update.to_translate[0].name, "林雷");

        let names = &update.to_translate;
        let reply = "林雷 = 林雷 (the main character)";
        assert!(parse_name_translations(reply, names, "en").is_empty());
        let reply = "林雷 = Lin Lei = Il (he)";
        assert_eq!(
            parse_name_translations(reply, names, "en")[0].translation,
            "Lin Lei"
        );
        let reply = "林雷 = Lin Lei (the hero)";
        assert_eq!(
            parse_name_translations(reply, names, "en")[0].translation,
            "Lin Lei"
        );
    }

    #[test]
    fn direct_prompt_gets_the_same_context_as_the_cleanup() {
        let glossary = parse_glossary("林雷 = Linley (he)");
        let characters = [noted("Linley", "林雷", Gender::Male, "A young mage.")];
        let previous = ["Il faisait nuit.".to_string()];
        let context = CleanupContext {
            summary: "Linley secretly trains with the spirit of an old ring.",
            previous: &previous,
            characters: &characters,
            glossary: &glossary,
            instructions: "",
        };
        let batch = paras(&["林雷点了点头。"]);
        let direct =
            context_translation_prompt(&batch, Some("zh"), "fr", &context, BatchSize::LOCAL);
        let drafts = [draft(0, "林雷点了点头。", "Linley hocha la tête.")];
        let cleanup = cleanup_prompt(&drafts, Some("zh"), "fr", &context, BatchSize::LOCAL);
        let context_of = |user: &str, end: &str| user[..user.find(end).unwrap()].to_string();
        assert_eq!(
            context_of(&direct.user, "Translate these"),
            context_of(&cleanup.user, "[1]")
        );
        assert!(direct.user.contains("[1] 林雷点了点头。"));
        assert!(!direct.user.contains("Draft:"));
    }

    #[test]
    fn gender_notes_copied_into_a_translation_are_removed() {
        assert_eq!(
            without_notes("Elsa (she) haussa les sourcils, et Rom（he） sourit."),
            "Elsa haussa les sourcils, et Rom sourit."
        );
        assert_eq!(
            without_notes("Il a dit (enfin) oui."),
            "Il a dit (enfin) oui."
        );
        let batch = paras(&["Felt smiled.", "Rom nodded."]);
        let parsed = parse_direct(
            "[1] Felt (she) sourit.\n[2] Rom (He) hocha la tête.",
            &batch,
            "fr",
        );
        assert_eq!(parsed[&0], "Felt sourit.");
        assert_eq!(parsed[&2], "Rom hocha la tête.");
    }

    #[test]
    fn a_short_form_in_the_text_brings_in_the_full_name() {
        let glossary = parse_glossary("Old Man Rom = العجوز روم (he)\nRom Baker = روم الخباز");
        let characters = [
            noted(
                "Old Man Rom",
                "",
                Gender::Male,
                "A giant who runs a loot cellar.",
            ),
            noted("Felt Ashwood", "", Gender::Female, "A young thief."),
        ];
        let context = CleanupContext {
            summary: "",
            previous: &[],
            characters: &characters,
            glossary: &glossary,
            instructions: "",
        };
        // "Rom" belongs to two names, so it brings in neither; "Felt" names only one person.
        let batch = paras(&["Felt glared at Rom.", "Rome is far."]);
        let user =
            context_translation_prompt(&batch, Some("en"), "ar", &context, BatchSize::CLOUD).user;
        assert!(!user.contains("Old Man Rom"), "{user}");
        assert!(
            user.contains("- Felt Ashwood: female. A young thief."),
            "{user}"
        );

        let glossary = parse_glossary("Old Man Rom = العجوز روم (he)");
        let context = CleanupContext {
            glossary: &glossary,
            ..context
        };
        let user =
            context_translation_prompt(&batch, Some("en"), "ar", &context, BatchSize::CLOUD).user;
        assert!(
            user.contains("- Rom, short for Old Man Rom → العجوز روم\n"),
            "{user}"
        );
        assert!(user.contains("- العجوز روم: male."), "{user}");

        // Only whole words count: "Rome" is not "Rom".
        let batch = paras(&["Rome is far."]);
        let user =
            context_translation_prompt(&batch, Some("en"), "ar", &context, BatchSize::CLOUD).user;
        assert!(!user.contains("Old Man Rom"), "{user}");
    }

    #[test]
    fn terms_come_back_new_real_and_in_the_targets_letters() {
        let chapter = "Felt called him \"employer\" again. The loot cellar stood in the slums \
                       of Lugunica. 王都 was far.\n\
                       Her employer paid in the loot cellar, out of the slum.";
        let glossary = parse_glossary("Lugunica = لوغونيكا");
        let characters = [noted("Felt", "", Gender::Female, "A thief.")];
        let prompt = terms_prompt(chapter, &glossary, &characters, "ar");
        assert!(
            prompt.user.contains("already known: Lugunica, Felt."),
            "{}",
            prompt.user
        );

        let reply = "- **employer** = صاحب العمل\n\
                     loot cellar = قبو الغنائم (place)\n\
                     Lugunica = لوغونيكا\n\
                     Felt = فيلت\n\
                     Felt called = فيلت نادت\n\
                     slum = الأحياء الفقيرة\n\
                     dragon = تنين\n\
                     cellar = Cellar\n\
                     NONE";
        let terms = parse_terms(reply, chapter, &glossary, &characters, "ar");
        let pairs: Vec<(&str, &str)> = terms
            .iter()
            .map(|e| (e.term.as_str(), e.translation.as_str()))
            .collect();
        // Known terms and names, words not in the chapter ("dragon"), and Latin letters for
        // Arabic are all left out; "slum" is in "slums".
        assert_eq!(
            pairs,
            [
                ("employer", "صاحب العمل"),
                ("loot cellar", "قبو الغنائم"),
                ("slum", "الأحياء الفقيرة")
            ]
        );
        assert!(terms
            .iter()
            .all(|e| e.gender == Gender::Unknown && !e.edited && e.unchecked));
        assert_eq!(
            terms[1].context,
            "Felt called him \"employer\" again. The loot cellar stood in the slums of Lugunica. 王都 was far."
        );

        // A lowercase word said once is an everyday word; a proper noun said once is kept.
        // Copied "<term>" brackets and "(it)" notes are dropped, and a plural of a known term
        // is the same term.
        let spell = "The Nightmare Spell chose him. The tea was bitter.\n\
                       First Nightmares are hard. The First Nightmare began.";
        let glossary = parse_glossary("First Nightmare = الكابوس الأول");
        let reply = "<Nightmare Spell> (it) = <تعويذة الكابوس>\n\
                     bitter = مر\n\
                     First Nightmares = الكوابيس الأولى";
        let terms = parse_terms(reply, spell, &glossary, &[], "ar");
        let pairs: Vec<(&str, &str)> = terms
            .iter()
            .map(|e| (e.term.as_str(), e.translation.as_str()))
            .collect();
        assert_eq!(pairs, [("Nightmare Spell", "تعويذة الكابوس")]);
        let echo = parse_terms("Nightmare Spell = Nightmare Spell", spell, &[], &[], "fr");
        assert!(echo.is_empty());

        // Chinese terms are found without spaces around them.
        let terms = parse_terms("王都 = العاصمة الملكية", chapter, &[], &[], "ar");
        assert_eq!(terms.len(), 1);
    }

    #[test]
    fn names_and_terms_are_found_however_a_sentence_writes_them() {
        // Case: a lowercase term starting a sentence, but a name never as an ordinary word.
        assert!(mentions("Employer, wait!", "employer"));
        assert!(!mentions("She felt cold.", "Felt"));
        assert!(mentions("FELT shouted.", "Felt"));
        // Endings, in English and in Russian, and whole words only.
        assert!(mentions("The slums were quiet.", "slum"));
        assert!(mentions("Они вернулись в Москве.", "Москва"));
        assert!(mentions("Subaru's tracksuit", "Subaru"));
        assert!(!mentions("Rome is far.", "Rom"));
        assert!(!mentions("a magician", "magic"));
        assert!(!mentions("Lin Leigh", "Lin Lei"));
        // Several words, across a hyphen.
        assert!(mentions("Two half-elves and a half-elf.", "half-elf"));
        assert!(mentions("down in the loot cellars", "loot cellar"));
        assert!(!mentions("the loot was in the cellar", "loot cellar"));
        // Korean particles; no spaces in Chinese; Arabic prefixes.
        assert!(mentions("수바루는 웃었다.", "수바루"));
        assert!(mentions("林雷点了点头。", "林雷"));
        assert!(mentions("قال لفيلت", "فيلت"));
        assert!(!mentions("anything", "  "));
    }

    #[test]
    fn added_names_carry_their_note_and_editing_one_checks_it() {
        let characters = [noted("Felt", "", Gender::Female, "A young thief.")];
        let update = glossary_update(&characters, &[], "", "fr");
        assert_eq!(update.ready.len(), 1);
        assert!(update.ready[0].unchecked);
        assert_eq!(update.ready[0].context, "A young thief.");

        let names = [NameToTranslate {
            term: "Felt".into(),
            name: "Felt".into(),
            gender: Gender::Female,
            note: "A young thief.".into(),
        }];
        let entries = parse_name_translations("Felt = فيلت", &names, "ar");
        assert!(entries[0].unchecked);
        assert_eq!(entries[0].context, "A young thief.");

        // The reader changing an added entry in the editor has checked it.
        let edits = glossary_edits(&update.ready, "Felt = Phelte (she)");
        assert_eq!(edits.len(), 1);
        assert!(edits[0].edited && !edits[0].unchecked);
    }
}
