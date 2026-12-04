//! Offline chapter translation with Meta's NLLB-200 models, run through
//! CTranslate2. A dedicated translation model: much better than a small chat
//! model for pairs like Chinese → Arabic, and needs no prompt.
//!
//! The model weights are licensed CC-BY-NC 4.0 (non-commercial use only).

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use anyhow::{bail, Context, Result};

use crate::ai::download_file;
use crate::platform;
use crate::translate::GlossaryEntry;

/// Engine id stored with translations made by NLLB, as `nllb:<model id>`.
pub const ENGINE_PREFIX: &str = "nllb:";

/// The weights' license, shown before download.
pub const LICENSE_NOTE: &str =
    "NLLB-200 by Meta, licensed CC-BY-NC 4.0: free for personal, non-commercial use.";

/// A downloadable NLLB model, converted to CTranslate2 with int8 weights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NllbModel {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    /// Hugging Face repository and the commit its files are pinned to.
    pub repo: &'static str,
    pub revision: &'static str,
    pub files: &'static [(&'static str, u64)],
}

impl NllbModel {
    pub fn size_bytes(&self) -> u64 {
        self.files.iter().map(|(_, size)| size).sum()
    }

    pub fn engine_id(&self) -> String {
        format!("{ENGINE_PREFIX}{}", self.id)
    }

    fn url(&self, file: &str) -> String {
        format!(
            "https://huggingface.co/{}/resolve/{}/{file}",
            self.repo, self.revision
        )
    }
}

const SPM_FILE: &str = "sentencepiece.bpe.model";

pub const MODELS: &[NllbModel] = &[
    NllbModel {
        id: "nllb-600m",
        name: "NLLB 600M",
        description: "Fast (about a second per sentence on a laptop CPU), good quality.",
        repo: "JustFrederik/nllb-200-distilled-600M-ct2-int8",
        revision: "302d78f00e6fdb50a1064059df7c392b735e9d05",
        files: &[
            ("config.json", 159),
            (SPM_FILE, 4_852_054),
            ("shared_vocabulary.txt", 2_568_098),
            ("model.bin", 622_595_991),
        ],
    },
    NllbModel {
        id: "nllb-1.3b",
        name: "NLLB 1.3B",
        description: "Better translations, about twice as slow.",
        repo: "JustFrederik/nllb-200-distilled-1.3B-ct2-int8",
        revision: "30c36268408177b0fce2bfcfa205d877accd327d",
        files: &[
            ("config.json", 159),
            (SPM_FILE, 4_852_054),
            ("shared_vocabulary.txt", 2_568_098),
            ("model.bin", 1_381_827_087),
        ],
    },
];

pub fn model(id: &str) -> Option<&'static NllbModel> {
    MODELS.iter().find(|m| m.id == id)
}

pub fn models_dir() -> PathBuf {
    platform::get_app_data_dir().join("mt")
}

pub fn model_dir(model: &NllbModel) -> PathBuf {
    models_dir().join(model.id)
}

/// Every file of the model is fully downloaded.
pub fn is_downloaded(model: &NllbModel) -> bool {
    let dir = model_dir(model);
    model
        .files
        .iter()
        .all(|(file, size)| std::fs::metadata(dir.join(file)).is_ok_and(|m| m.len() == *size))
}

/// Downloads the model's files one after another, resuming partial ones.
/// Progress is reported over all files together.
pub async fn download(
    model: &NllbModel,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<()> {
    let dir = model_dir(model);
    let total = model.size_bytes();
    let mut finished = 0;
    for (file, size) in model.files {
        let dest = dir.join(file);
        if !std::fs::metadata(&dest).is_ok_and(|m| m.len() == *size) {
            download_file(&model.url(file), *size, &dest, cancel, |done, _| {
                on_progress(finished + done, total)
            })
            .await
            .map_err(|e| {
                if crate::ai::is_cancelled(&e) {
                    e
                } else {
                    e.context(format!("Downloading {} ({file})", model.name))
                }
            })?;
        }
        finished += size;
        on_progress(finished, total);
    }
    Ok(())
}

pub fn delete(model: &NllbModel) -> Result<()> {
    let dir = model_dir(model);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).with_context(|| format!("Deleting {}", model.name))?;
    }
    Ok(())
}

/// NLLB's code (language + script) for an ISO 639-1 language.
pub fn language_code(iso: &str) -> Option<&'static str> {
    Some(match iso {
        "af" => "afr_Latn",
        "ar" => "arb_Arab",
        "bg" => "bul_Cyrl",
        "bn" => "ben_Beng",
        "ca" => "cat_Latn",
        "cs" => "ces_Latn",
        "cy" => "cym_Latn",
        "da" => "dan_Latn",
        "de" => "deu_Latn",
        "el" => "ell_Grek",
        "en" => "eng_Latn",
        "es" => "spa_Latn",
        "et" => "est_Latn",
        "eu" => "eus_Latn",
        "fa" => "pes_Arab",
        "fi" => "fin_Latn",
        "fr" => "fra_Latn",
        "ga" => "gle_Latn",
        "gu" => "guj_Gujr",
        "he" => "heb_Hebr",
        "hi" => "hin_Deva",
        "hr" => "hrv_Latn",
        "hu" => "hun_Latn",
        "id" => "ind_Latn",
        "is" => "isl_Latn",
        "it" => "ita_Latn",
        "ja" => "jpn_Jpan",
        "ka" => "kat_Geor",
        "kk" => "kaz_Cyrl",
        "ko" => "kor_Hang",
        "ku" => "kmr_Latn",
        "lb" => "ltz_Latn",
        "lt" => "lit_Latn",
        "lv" => "lvs_Latn",
        "ml" => "mal_Mlym",
        "mt" => "mlt_Latn",
        "ne" => "npi_Deva",
        "nl" => "nld_Latn",
        "no" | "nb" => "nob_Latn",
        "pl" => "pol_Latn",
        "pt" => "por_Latn",
        "ro" => "ron_Latn",
        "ru" => "rus_Cyrl",
        "sk" => "slk_Latn",
        "sl" => "slv_Latn",
        "sq" => "als_Latn",
        "sr" => "srp_Cyrl",
        "sv" => "swe_Latn",
        "sw" => "swh_Latn",
        "ta" => "tam_Taml",
        "te" => "tel_Telu",
        "th" => "tha_Thai",
        "tl" => "tgl_Latn",
        "tr" => "tur_Latn",
        "uk" => "ukr_Cyrl",
        "ur" => "urd_Arab",
        "vi" => "vie_Latn",
        "zh" => "zho_Hans",
        _ => return None,
    })
}

/// Languages written without spaces between sentences.
fn joins_without_space(iso: &str) -> bool {
    matches!(iso, "zh" | "ja" | "th")
}

/// Longest piece (in characters) sent to the model at once. NLLB was trained
/// on single sentences and starts dropping content on long inputs.
pub const MAX_PIECE_CHARS: usize = 300;

/// Splits a paragraph into pieces of whole sentences, each at most `max`
/// characters unless one sentence alone is longer.
pub fn split_paragraph(text: &str, max: usize) -> Vec<String> {
    let text = text.trim();
    if text.chars().count() <= max {
        return vec![text.to_string()];
    }
    let mut pieces: Vec<String> = Vec::new();
    let mut current = String::new();
    for sentence in sentences(text) {
        if !current.is_empty() && current.chars().count() + sentence.chars().count() > max {
            pieces.push(std::mem::take(&mut current).trim().to_string());
        }
        current.push_str(sentence);
    }
    if !current.trim().is_empty() {
        pieces.push(current.trim().to_string());
    }
    pieces
}

/// Sentences of `text`, each keeping its closing punctuation, quotes and the
/// whitespace after it, so they concatenate back to the original.
fn sentences(text: &str) -> Vec<&str> {
    const ENDS: &[char] = &['.', '!', '?', '…', '。', '！', '？'];
    const CLOSERS: &[char] = &['"', '\'', '”', '’', '」', '』', ')', '）', '»'];
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        if !ENDS.contains(&c) {
            continue;
        }
        // Take the rest of a run like "?!" or "..." and any closing quotes.
        while let Some(&(_, next)) = chars.peek() {
            if ENDS.contains(&next) || CLOSERS.contains(&next) {
                chars.next();
            } else {
                break;
            }
        }
        let wide = matches!(c, '。' | '！' | '？');
        match chars.peek() {
            Some(&(_, next)) if next.is_whitespace() => {
                while chars.peek().is_some_and(|&(_, n)| n.is_whitespace()) {
                    chars.next();
                }
            }
            // CJK sentences follow each other with no space.
            Some(_) if wide => {}
            Some(_) => continue,
            None => {}
        }
        let end = chars.peek().map_or(text.len(), |&(i, _)| i);
        out.push(&text[start..end]);
        start = end;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Joins translated pieces of one paragraph back together.
pub fn join_pieces(pieces: &[String], to: &str) -> String {
    let separator = if joins_without_space(to) { "" } else { " " };
    pieces
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(separator)
}

/// A paragraph with the glossary's names written in, as NLLB is given it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedParagraph {
    pub text: String,
    /// The names written in, in the target language, as many times as each occurs.
    pub names: Vec<String>,
}

/// Writes each glossary term in `text` as its translation, longest terms first so a name inside
/// a longer one isn't split. NLLB copies a name it's handed in the target language far more
/// reliably than it renders one consistently from the source; numbered placeholders survive too,
/// but the model then translates the sentence around them worse.
pub fn write_in_names(text: &str, glossary: &[GlossaryEntry]) -> NamedParagraph {
    let mut entries: Vec<&GlossaryEntry> = glossary
        .iter()
        .filter(|e| e.is_used() && !e.term.is_empty() && text.contains(e.term.as_str()))
        .collect();
    if entries.is_empty() {
        return NamedParagraph {
            text: text.to_string(),
            names: Vec::new(),
        };
    }
    entries.sort_by_key(|e| std::cmp::Reverse(e.term.chars().count()));
    let alternatives: Vec<String> = entries.iter().map(|e| regex::escape(&e.term)).collect();
    let Ok(pattern) = regex::Regex::new(&alternatives.join("|")) else {
        return NamedParagraph {
            text: text.to_string(),
            names: Vec::new(),
        };
    };
    let mut names = Vec::new();
    let text = pattern
        .replace_all(text, |caps: &regex::Captures| {
            let entry = entries.iter().find(|e| e.term == caps[0]).unwrap();
            names.push(entry.translation.clone());
            entry.translation.clone()
        })
        .into_owned();
    NamedParagraph { text, names }
}

/// The names written into a paragraph that its translation lost or changed, for the cleanup
/// pass to restore. A name counts as kept with its last letter changed too, since languages like
/// Russian inflect names ("Дерин" → "Дерине").
pub fn missing_names(translation: &str, names: &[String]) -> Vec<String> {
    let mut missing: Vec<String> = Vec::new();
    let mut counted: Vec<&String> = Vec::new();
    for name in names {
        if counted.contains(&name) {
            continue;
        }
        counted.push(name);
        let wanted = names.iter().filter(|n| *n == name).count();
        let chars: Vec<char> = name.chars().collect();
        let stem: String = if chars.len() >= 4 {
            chars[..chars.len() - 1].iter().collect()
        } else {
            name.clone()
        };
        let found = translation.matches(stem.as_str()).count();
        if found < wanted && !missing.contains(name) {
            missing.push(name.clone());
        }
    }
    missing
}

/// One paragraph from NLLB.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NllbParagraph {
    pub text: String,
    /// Glossary names the translation doesn't have as given; see `missing_names`.
    pub missing_names: Vec<String>,
}

/// Resolves the language pair to NLLB codes, or explains which side is missing.
pub fn language_pair(from: &str, to: &str) -> Result<(&'static str, &'static str)> {
    let Some(source) = language_code(from) else {
        bail!("NLLB can't translate from this language ({from})");
    };
    let Some(target) = language_code(to) else {
        bail!("NLLB can't translate into this language ({to})");
    };
    Ok((source, target))
}

/// Whether this build can run NLLB (the `local-mt` feature). Without it the on-device
/// assistant translates directly, like a cloud one.
pub const BUILT_IN: bool = cfg!(feature = "local-mt");

#[cfg(feature = "local-mt")]
pub use engine::NllbEngine;

/// Stands in for the engine in builds without NLLB, so callers compile the same way; it never
/// translates.
#[cfg(not(feature = "local-mt"))]
#[derive(Default)]
pub struct NllbEngine;

#[cfg(not(feature = "local-mt"))]
impl NllbEngine {
    pub fn new() -> Self {
        Self
    }

    pub fn unload(&self) {}

    pub fn translate(
        &self,
        _model: &'static NllbModel,
        _paragraphs: &[String],
        _glossary: &[GlossaryEntry],
        _from: &str,
        _to: &str,
        _cancel: &AtomicBool,
    ) -> Result<Vec<NllbParagraph>> {
        bail!("This build doesn't include offline translation (NLLB)")
    }
}

#[cfg(feature = "local-mt")]
mod engine {
    use std::sync::atomic::AtomicBool;
    use std::sync::Mutex;

    use anyhow::{bail, Context, Result};
    use ct2rs::tokenizers::sentencepiece::Tokenizer;
    use ct2rs::{Config, TranslationOptions, Translator};

    use super::*;

    fn check_cancel(cancel: &AtomicBool) -> Result<()> {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(crate::ai::Cancelled.into());
        }
        Ok(())
    }

    /// Sentences translated together in one call.
    const CHUNK: usize = 8;

    /// Keeps the last used model loaded.
    #[derive(Default)]
    pub struct NllbEngine {
        loaded: Mutex<Option<(&'static str, Translator<Tokenizer>)>>,
    }

    impl NllbEngine {
        pub fn new() -> Self {
            Self::default()
        }

        /// Frees the loaded model, unless a translation is using it right now.
        pub fn unload(&self) {
            if let Ok(mut loaded) = self.loaded.try_lock() {
                *loaded = None;
            }
        }

        /// Translates whole paragraphs, splitting long ones into sentences, with the glossary's
        /// names written in first (see `write_in_names`). Blocking: run it off the async runtime.
        pub fn translate(
            &self,
            model: &'static NllbModel,
            paragraphs: &[String],
            glossary: &[GlossaryEntry],
            from: &str,
            to: &str,
            cancel: &AtomicBool,
        ) -> Result<Vec<NllbParagraph>> {
            let (source, target) = language_pair(from, to)?;
            let named: Vec<NamedParagraph> = paragraphs
                .iter()
                .map(|p| write_in_names(p, glossary))
                .collect();
            let pieces: Vec<Vec<String>> = named
                .iter()
                .map(|p| split_paragraph(&p.text, MAX_PIECE_CHARS))
                .collect();
            let flat: Vec<&String> = pieces.iter().flatten().collect();

            let mut guard = self.loaded.lock().unwrap_or_else(|e| e.into_inner());
            if guard.as_ref().is_none_or(|(id, _)| *id != model.id) {
                *guard = None;
                *guard = Some((model.id, load(model)?));
            }
            let Some((_, translator)) = guard.as_ref() else {
                bail!("{} isn't loaded", model.name);
            };

            let options = TranslationOptions {
                beam_size: 2,
                max_decoding_length: 400,
                ..Default::default()
            };
            let mut translated = Vec::with_capacity(flat.len());
            for chunk in flat.chunks(CHUNK) {
                check_cancel(cancel)?;
                let out = translator
                    .translate_batch_with_source_and_target_prefix(
                        chunk,
                        &vec![vec![source]; chunk.len()],
                        &vec![vec![target]; chunk.len()],
                        &options,
                        None,
                    )
                    .context("NLLB translation failed")?;
                translated.extend(
                    out.into_iter()
                        .map(|(text, _)| strip_language_token(&text, target)),
                );
            }

            let mut translated = translated.into_iter();
            Ok(pieces
                .iter()
                .zip(&named)
                .map(|(p, named)| {
                    let done: Vec<String> = translated.by_ref().take(p.len()).collect();
                    let text = join_pieces(&done, to);
                    NllbParagraph {
                        missing_names: missing_names(&text, &named.names),
                        text,
                    }
                })
                .collect())
        }
    }

    fn load(model: &NllbModel) -> Result<Translator<Tokenizer>> {
        if !is_downloaded(model) {
            bail!("{} isn't downloaded", model.name);
        }
        let dir = model_dir(model);
        let spm = dir.join(SPM_FILE);
        let tokenizer = Tokenizer::from_file(&spm, &spm)
            .with_context(|| format!("Loading {} tokenizer", model.name))?;
        let config = Config {
            num_threads_per_replica: threads(),
            ..Default::default()
        };
        Translator::with_tokenizer(&dir, tokenizer, &config)
            .with_context(|| format!("Loading {}", model.name))
    }

    fn threads() -> usize {
        std::thread::available_parallelism()
            .map_or(2, |n| n.get() / 2)
            .clamp(1, 6)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// Needs the 600M model in the app data dir; run with `--ignored`.
        #[test]
        #[ignore]
        fn live_nllb_translates_chinese() {
            let model = super::super::model("nllb-600m").unwrap();
            let engine = NllbEngine::new();
            let cancel = AtomicBool::new(false);
            let input = vec![
                "她走进房间，发现桌子上放着一封信。".to_string(),
                "他抬头看向天空。老人笑了笑，把剑递给了男孩。".to_string(),
            ];
            let out = engine
                .translate(model, &input, &[], "zh", "en", &cancel)
                .unwrap();
            eprintln!("{out:?}");
            assert_eq!(out.len(), 2);
            assert!(out[0].text.to_lowercase().contains("letter"), "{out:?}");
            let fr = engine
                .translate(model, &input[..1], &[], "zh", "fr", &cancel)
                .unwrap();
            assert!(fr[0].text.to_lowercase().contains("lettre"), "{fr:?}");
        }

        /// Needs the 600M model in the app data dir; run with `--ignored`. Without the
        /// glossary the same name comes out as "Linley", "Lin Lightning" and "Linney".
        #[test]
        #[ignore]
        fn live_nllb_keeps_glossary_names() {
            let model = super::super::model("nllb-600m").unwrap();
            let engine = NllbEngine::new();
            let cancel = AtomicBool::new(false);
            let input = [
                "林雷走进房间，德林看着他说：“你来了。”",
                "林雷点点头，把剑递给了德林。",
                "德林笑了，他告诉林雷明天再来。",
            ]
            .map(String::from);
            let glossary = crate::translate::parse_glossary("林雷 = Linley\n德林 = Doehring");
            for to in ["en", "fr"] {
                let out = engine
                    .translate(model, &input, &glossary, "zh", to, &cancel)
                    .unwrap();
                eprintln!("{to}: {out:?}");
                for paragraph in &out {
                    assert!(paragraph.missing_names.is_empty(), "{to}: {out:?}");
                }
            }
        }

        /// The whole pipeline: an NLLB draft with names locked, finished by the local
        /// assistant model. Needs both models in the app data dir; run with `--ignored`.
        #[cfg(feature = "local-ai")]
        #[test]
        #[ignore]
        fn live_draft_then_cleanup() {
            use crate::ai::prompts::{Gender, MergedCharacter};
            use crate::translate::{
                cleanup_prompt, parse_cleanup, BatchSize, CleanupContext, DraftParagraph,
            };

            let model = super::super::model("nllb-600m").unwrap();
            let engine = NllbEngine::new();
            let cancel = AtomicBool::new(false);
            let input = [
                "林雷走进房间，德林看着他说：“你来了。”",
                "林雷点点头，把剑递给了德林。",
                "德林笑了，他告诉林雷明天再来。",
            ]
            .map(String::from);
            let glossary =
                crate::translate::parse_glossary("林雷 = Linley (he)\n德林 = Doehring (he)");
            let characters = [
                MergedCharacter {
                    name: "Linley".into(),
                    notes: vec!["A young mage training in secret.".into()],
                    original: "林雷".into(),
                    gender: Gender::Male,
                    ..Default::default()
                },
                MergedCharacter {
                    name: "Doehring".into(),
                    notes: vec!["An old ring spirit who teaches Linley.".into()],
                    original: "德林".into(),
                    gender: Gender::Male,
                    ..Default::default()
                },
            ];
            let llm_path = crate::ai::models_dir().join("qwen2.5-3b-instruct-q4_k_m.gguf");
            let llm = crate::ai::local::LocalLlm::load(&llm_path, true).unwrap();
            for to in ["en", "fr"] {
                let drafts = engine
                    .translate(model, &input, &glossary, "zh", to, &cancel)
                    .unwrap();
                let batch: Vec<DraftParagraph> = input
                    .iter()
                    .zip(drafts)
                    .enumerate()
                    .map(|(index, (source, draft))| DraftParagraph {
                        index,
                        source: source.clone(),
                        draft: draft.text,
                        missing_names: draft.missing_names,
                    })
                    .collect();
                let context = CleanupContext {
                    summary:
                        "Linley secretly trains with Doehring Cowart, the spirit of an old ring.",
                    previous: &[],
                    characters: &characters,
                    glossary: &glossary,
                    instructions: "",
                };
                let prompt = cleanup_prompt(&batch, Some("zh"), to, &context, BatchSize::LOCAL);
                let reply = llm
                    .generate(
                        &prompt.system,
                        &prompt.user,
                        prompt.max_tokens,
                        &cancel,
                        |_| {},
                    )
                    .unwrap();
                let finished = parse_cleanup(&reply, &batch, to);
                for (draft, done) in batch.iter().zip(&finished) {
                    eprintln!(
                        "{to} draft: {}\n{to} final: {} (cleaned: {})",
                        draft.draft, done.text, done.cleaned
                    );
                }
                assert!(finished.iter().all(|p| p.cleaned), "{reply}");
            }
        }
    }
}

/// ct2rs drops the target prefix; this guards against a model that repeats it.
pub fn strip_language_token(text: &str, target: &str) -> String {
    text.trim()
        .strip_prefix(target)
        .unwrap_or(text.trim())
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glossary(text: &str) -> Vec<GlossaryEntry> {
        crate::translate::parse_glossary(text)
    }

    #[test]
    fn names_are_written_in_longest_first() {
        let named = write_in_names(
            "林雷对林说，德林爷爷来了。林雷笑了。",
            &glossary("林 = Lin\n林雷 = Linley\n德林 = Doehring\n霍格 = Hogg"),
        );
        assert_eq!(named.text, "Linley对Lin说，Doehring爷爷来了。Linley笑了。");
        assert_eq!(named.names, ["Linley", "Lin", "Doehring", "Linley"]);
    }

    #[test]
    fn removed_terms_and_paragraphs_without_names_pass_through() {
        let mut entries = glossary("德林 = Doehring");
        entries[0].translation.clear();
        let named = write_in_names("德林来了。", &entries);
        assert_eq!(named.text, "德林来了。");
        assert!(named.names.is_empty());
        assert_eq!(
            write_in_names("她来了。", &glossary("林雷 = Linley")).text,
            "她来了。"
        );
    }

    #[test]
    fn lost_or_changed_names_are_reported_once() {
        let names = ["Linley", "Doehring", "Linley"].map(String::from);
        assert!(missing_names("Linley saw Doehring. Linley left.", &names).is_empty());
        // One Linley became "Linney"; Doehring is gone.
        assert_eq!(
            missing_names("Linley saw him. Linney left.", &names),
            ["Linley", "Doehring"]
        );
        // Inflected endings still count.
        let russian = ["Дерин"].map(String::from);
        assert!(missing_names("Он передал меч Дерине.", &russian).is_empty());
        // Arabic joins prepositions onto the name.
        let arabic = ["لينلي"].map(String::from);
        assert!(missing_names("وقال للينلي", &arabic).is_empty());
    }

    #[test]
    fn every_app_language_has_an_nllb_code() {
        for (iso, name) in crate::tts::LANGUAGES {
            assert!(
                language_code(iso).is_some(),
                "{name} ({iso}) has no NLLB code"
            );
        }
        assert!(language_pair("zh", "xx").is_err());
    }

    #[test]
    fn short_paragraphs_stay_whole() {
        assert_eq!(
            split_paragraph("  Hello there.  ", 300),
            vec!["Hello there."]
        );
    }

    #[test]
    fn long_paragraphs_split_on_sentence_ends() {
        let text = "He ran. \"Wait!\" she cried. Mr. Smith? No. It ended…";
        let pieces = split_paragraph(text, 12);
        assert_eq!(
            pieces,
            vec![
                "He ran.",
                "\"Wait!\"",
                "she cried.",
                "Mr. Smith?",
                "No.",
                "It ended…"
            ]
        );
        let pieces = split_paragraph(text, 30);
        assert_eq!(pieces.concat().replace(' ', ""), text.replace(' ', ""));
        assert!(pieces.iter().all(|p| p.chars().count() <= 30));
    }

    #[test]
    fn chinese_splits_without_spaces() {
        let text = "他抬头看向天空。“你准备好了吗？”老人问。她点了点头！";
        assert_eq!(
            sentences(text),
            vec![
                "他抬头看向天空。",
                "“你准备好了吗？”",
                "老人问。",
                "她点了点头！"
            ]
        );
        assert_eq!(split_paragraph(text, 12).concat(), text);
    }

    #[test]
    fn decimals_and_initials_inside_words_dont_split() {
        assert_eq!(
            sentences("It cost 3.50 today. Yes"),
            vec!["It cost 3.50 today. ", "Yes"]
        );
    }

    #[test]
    fn pieces_join_per_script() {
        let pieces = vec!["他来了。".to_string(), " 她走了。".to_string()];
        assert_eq!(join_pieces(&pieces, "zh"), "他来了。她走了。");
        let pieces = vec!["He came.".to_string(), "She left.".to_string()];
        assert_eq!(join_pieces(&pieces, "en"), "He came. She left.");
    }

    #[test]
    fn language_token_is_stripped() {
        assert_eq!(
            strip_language_token("fra_Latn Bonjour", "fra_Latn"),
            "Bonjour"
        );
        assert_eq!(strip_language_token(" Bonjour ", "fra_Latn"), "Bonjour");
    }

    #[test]
    fn catalog_is_pinned_and_sized() {
        for model in MODELS {
            assert_eq!(model.revision.len(), 40);
            assert!(model.size_bytes() > 600_000_000);
            assert!(model.url("model.bin").contains(model.revision));
            assert!(model.files.iter().any(|(f, _)| *f == SPM_FILE));
        }
    }
}
