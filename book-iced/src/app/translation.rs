//! Reader translation, in three steps: the reading assistant reads the open
//! chapter for its characters and summary and keeps the book's glossary of
//! names up to date; then it translates with that story context. A cloud
//! assistant translates directly. The small on-device one can't translate well
//! on its own, so an offline NLLB model drafts each paragraph with the names
//! locked in, and the assistant polishes the drafts (shown dimmed until then).
//! The result is cached per chapter and language.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use book_core::ai::prompts::{self, ChapterNotes, ChapterNotesEntry, MergedCharacter};
use book_core::nllb::{self, NllbModel};
use book_core::translate::{self, BatchSize, ChapterTranslation, GlossaryEntry};
use book_core::tts::{LANGUAGES, detect_language, format_size, language_name};
use iced::widget::{
    button, column, container, pick_list, progress_bar, row, scrollable, text, text_editor, toggler,
};
use iced::{Alignment, Element, Length, Task};
use tokio::sync::mpsc::UnboundedSender;

use crate::helpers::{bold_text, space_fill_x};
use crate::html_parser::ReaderBlock;
use crate::icons::{Icon, icon, icon_label};
use crate::theme;

use super::ai::{AiBackend, AiMessage, Engine, StoryContext, book_chapters, generate_text};
use super::listing::{primary_button, secondary_button};
use super::tts::tts_block_text;
use super::tuning::{SETTING_INSTRUCTIONS, SETTING_TUNING, TuneMessage, Tuning};
use super::{Message, MyApp};

const SETTING_TARGET: &str = "translation.target";
const SETTING_MODE: &str = "translation.mode";
const SETTING_AUTO_BOOKS: &str = "translation.auto_books";
const GLOSSARY_PREFIX: &str = "translation.glossary:";
/// Starts the engine id stored with translations from the pipeline, as
/// `pipeline:v1:<draft model>+<assistant>`. Earlier ones were translated without story context.
const PIPELINE_V1: &str = "pipeline:v1:";

/// The draft part of the engine id when the assistant translated without a draft.
const DIRECT: &str = "direct";

/// Whether a stored translation was made with story context.
fn has_context(engine_id: &str) -> bool {
    engine_id.starts_with("pipeline:")
}

/// What made a stored translation, for the panel.
fn engine_label(engine_id: &str) -> String {
    match engine_id
        .strip_prefix(PIPELINE_V1)
        .and_then(|rest| rest.split_once('+'))
    {
        Some((DIRECT, assistant)) => assistant.to_string(),
        Some((draft, assistant)) => format!(
            "{} + {assistant}",
            nllb::model(draft).map_or(draft, |model| model.name)
        ),
        None => engine_id.to_string(),
    }
}

/// (source id, book id, chapter id, target language)
pub type ChapterKey = (String, String, String, String);

/// How a translated chapter is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShowMode {
    #[default]
    Translated,
    Bilingual,
    Original,
}

impl ShowMode {
    fn setting(self) -> &'static str {
        match self {
            ShowMode::Translated => "translated",
            ShowMode::Bilingual => "bilingual",
            ShowMode::Original => "original",
        }
    }

    fn from_setting(value: &str) -> Option<Self> {
        Some(match value {
            "translated" => ShowMode::Translated,
            "bilingual" => ShowMode::Bilingual,
            "original" => ShowMode::Original,
            _ => return None,
        })
    }
}

/// An NLLB model being downloaded.
pub struct NllbDownload {
    pub model: &'static NllbModel,
    pub done: u64,
    pub total: u64,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct TranslationState {
    pub nllb_download: Option<NllbDownload>,
    nllb: Arc<nllb::NllbEngine>,
    /// Language to translate into (ISO 639-1).
    pub target: String,
    pub mode: ShowMode,
    pub show_panel: bool,
    /// The open chapter's translation, as far as it got.
    pub current: Option<(ChapterKey, ChapterTranslation)>,
    /// Language the open chapter is written in, when known.
    pub source_language: Option<String>,
    job: Option<Job>,
    /// Which step the running job is on.
    stage: Option<Stage>,
    /// Drafts shown, dimmed, until their polished translation arrives.
    drafts: Option<(ChapterKey, HashMap<usize, String>)>,
    /// Work queued until the on-device model finishes loading.
    waiting_for_engine: Option<AfterEngine>,
    pub error: Option<String>,
    /// Books translated as soon as a chapter opens, as `source\tbook`.
    pub auto_books: BTreeSet<String>,
    /// (source id, book id, target language) of the loaded glossary.
    glossary_book: Option<(String, String, String)>,
    /// The glossary as stored, removed terms included; the editor shows the rest.
    glossary_stored: Vec<GlossaryEntry>,
    pub glossary: text_editor::Content,
    glossary_dirty: bool,
    glossary_filling: bool,
    /// What the last fill from the character notes did, or why it failed.
    glossary_status: Option<String>,
    /// How the assistant translates; see `tuning`.
    pub tuning: Tuning,
    pub show_tuning: bool,
    /// The reader's instructions being edited, and as saved, which translations use.
    pub instructions: text_editor::Content,
    pub instructions_saved: String,
    /// The open book's own instructions, likewise, and the setting they're saved under.
    pub book_instructions: text_editor::Content,
    pub book_instructions_saved: String,
    pub book_instructions_key: Option<String>,
    /// The next chapter, translated in the background once the open one is done, in a book
    /// translated automatically.
    ahead: Option<Job>,
    /// When the shown job started translating, and how many paragraphs were done by then: the
    /// pace since gives the time left.
    translating_since: Option<(ChapterKey, std::time::Instant, usize)>,
}

/// The chapter after the open one, loaded to be translated ahead.
#[derive(Clone)]
pub struct AheadChapter {
    key: ChapterKey,
    title: String,
    blocks: Vec<ReaderBlock>,
    stored: Option<ChapterTranslation>,
}

/// What to do once the on-device model has loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterEngine {
    Translate,
    FillGlossary,
}

struct Job {
    key: ChapterKey,
    cancel: Arc<AtomicBool>,
}

/// The steps of a chapter translation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    /// The assistant reads the chapter for its characters and summary; carries its progress.
    Reading(String),
    /// New characters' names go into the glossary.
    Glossary,
    /// Drafting and polishing, batch by batch.
    Translating,
}

/// A language in the target picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetLanguage {
    pub code: &'static str,
    pub name: &'static str,
}

impl std::fmt::Display for TargetLanguage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

#[derive(Clone)]
pub enum TranslationMessage {
    SettingsLoaded {
        target: Option<String>,
        mode: Option<String>,
        auto_books: Option<String>,
        tuning: Option<String>,
        instructions: Option<String>,
    },
    Tune(TuneMessage),
    TogglePanel,
    ClosePanel,
    SetTarget(TargetLanguage),
    SetMode(ShowMode),
    Translate,
    Stop,
    Retranslate,
    Loaded(ChapterKey, Option<ChapterTranslation>),
    Stage(ChapterKey, Stage),
    /// Machine drafts, shown until polished.
    Drafted(ChapterKey, Vec<(usize, String)>),
    /// Polished translations, saved.
    Progress(ChapterKey, Vec<(usize, String)>),
    /// The assistant read the chapter for translating it.
    NotesSaved {
        book: (String, String),
        chapter_id: String,
        notes: ChapterNotes,
    },
    Finished(ChapterKey, Result<(), String>),
    SetAuto(bool),
    GlossaryLoaded((String, String, String), Vec<GlossaryEntry>),
    /// The next chapter, ready to be translated ahead; `None` if it couldn't be loaded.
    AheadLoaded(Option<Box<AheadChapter>>),
    /// A book's own instructions, by the setting they're saved under.
    BookInstructionsLoaded(String, String),
    EditGlossary(text_editor::Action),
    SaveGlossary,
    GlossarySaved,
    FillGlossary,
    GlossaryFilled((String, String, String), Result<usize, String>),
    /// The reader looked at entries the assistant added and they're right.
    CheckGlossary(Vec<String>),
    /// The reader removed an entry the assistant added; it isn't added again.
    RemoveGlossaryTerm(String),
    DownloadNllb(&'static NllbModel),
    NllbProgress(u64, u64),
    NllbDownloaded(Result<(), String>),
    CancelNllbDownload,
    DeleteNllb(&'static NllbModel),
}

/// The system language, as the first default target.
fn system_language() -> String {
    std::env::var("LANG")
        .ok()
        .and_then(|lang| lang.get(..2).map(str::to_ascii_lowercase))
        .filter(|code| LANGUAGES.iter().any(|(c, _)| c == code))
        .unwrap_or_else(|| "en".to_string())
}

fn book_setting_key(source_id: &str, book_id: &str) -> String {
    format!("{source_id}\t{book_id}")
}

impl MyApp {
    pub(super) fn load_translation_settings(&self) -> Task<Message> {
        let Some(db) = self.database.clone() else {
            return Task::none();
        };
        Task::perform(
            async move {
                let get = async |key| db.get_setting(key).await.ok().flatten();
                TranslationMessage::SettingsLoaded {
                    target: get(SETTING_TARGET).await,
                    mode: get(SETTING_MODE).await,
                    auto_books: get(SETTING_AUTO_BOOKS).await,
                    tuning: get(SETTING_TUNING).await,
                    instructions: get(SETTING_INSTRUCTIONS).await,
                }
            },
            Message::Translation,
        )
    }

    /// The open chapter's key for the current target language.
    fn chapter_key(&self) -> Option<ChapterKey> {
        let book = self.viewed_book.as_ref()?;
        let (chapter, _) = self.active_chapter.as_ref()?;
        Some((
            book.source_id().to_string(),
            book.id().to_string(),
            chapter.id.clone(),
            self.translation.target.clone(),
        ))
    }

    fn book_is_auto(&self) -> bool {
        self.viewed_book.as_ref().is_some_and(|book| {
            self.translation
                .auto_books
                .contains(&book_setting_key(book.source_id(), book.id()))
        })
    }

    /// Translated text for block `index`, when the translation is being shown.
    pub(super) fn translated_block(&self, index: usize) -> Option<&str> {
        if self.translation.mode == ShowMode::Original {
            return None;
        }
        let open = self.chapter_key()?;
        let finished = self
            .translation
            .current
            .as_ref()
            .filter(|(key, _)| *key == open)
            .and_then(|(_, translation)| translation.blocks.get(index)?.as_deref());
        finished.or_else(|| self.draft_block(&open, index))
    }

    fn draft_block(&self, open: &ChapterKey, index: usize) -> Option<&str> {
        let (key, drafts) = self.translation.drafts.as_ref()?;
        (key == open).then(|| drafts.get(&index).map(String::as_str))?
    }

    /// Whether block `index` shows a machine draft that hasn't been polished yet.
    pub(super) fn is_draft_block(&self, index: usize) -> bool {
        let Some(open) = self.chapter_key() else {
            return false;
        };
        let finished = self.translation.current.as_ref().is_some_and(|(key, t)| {
            *key == open && t.blocks.get(index).is_some_and(Option::is_some)
        });
        !finished && self.draft_block(&open, index).is_some()
    }

    pub(super) fn showing_translation(&self) -> bool {
        let has_drafts = self
            .translation
            .drafts
            .as_ref()
            .is_some_and(|(_, drafts)| !drafts.is_empty());
        self.translation.mode != ShowMode::Original
            && (has_drafts
                || self
                    .translation
                    .current
                    .as_ref()
                    .is_some_and(|(_, t)| t.done_count() > 0))
    }

    /// What read-aloud says for block `index`: the translation when it's shown.
    pub(super) fn spoken_block_text(&self, index: usize) -> String {
        if let Some(text) = self.translated_block(index) {
            return text.to_string();
        }
        self.active_chapter
            .as_ref()
            .and_then(|(_, blocks)| blocks.get(index))
            .map(tts_block_text)
            .unwrap_or_default()
    }

    /// Called whenever a chapter opens: drops the last chapter's translation,
    /// loads this one's from the cache, and the book's glossary.
    pub(super) fn translation_on_chapter_open(&mut self) -> Task<Message> {
        if let Some(job) = self.translation.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.translation.current = None;
        self.translation.drafts = None;
        self.translation.stage = None;
        self.translation.error = None;
        // The chapter being translated ahead is the one opened: it carries on as the shown job.
        let open = self.chapter_key();
        match self.translation.ahead.take() {
            Some(ahead) if Some(&ahead.key) == open.as_ref() => {
                let key = ahead.key.clone();
                if let Some((_, blocks)) = &self.active_chapter {
                    let translation = ChapterTranslation::new(blocks.len(), &self.pipeline_id());
                    self.translation.current = Some((key.clone(), translation));
                }
                self.translation.drafts = Some((key, HashMap::new()));
                self.translation.job = Some(ahead);
            }
            Some(ahead) => ahead.cancel.store(true, Ordering::Relaxed),
            None => {}
        }
        self.translation.source_language = self.chapter_source_language();
        Task::batch([
            self.load_cached_translation(),
            self.load_glossary(),
            self.load_book_instructions(),
        ])
    }

    /// Stops translating when the reader closes.
    pub(super) fn translation_on_reader_close(&mut self) {
        if let Some(job) = self.translation.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.cancel_ahead();
        self.translation.show_panel = false;
        self.translation.waiting_for_engine = None;
    }

    fn chapter_source_language(&self) -> Option<String> {
        let book = self.viewed_book.as_ref()?;
        let declared = self
            .sources
            .iter()
            .find(|s| s.source.id == book.source_id())
            .and_then(|s| s.config.language.clone());
        declared.or_else(|| {
            let (_, blocks) = self.active_chapter.as_ref()?;
            let mut sample = String::new();
            for block in blocks {
                sample.push_str(&tts_block_text(block));
                sample.push(' ');
                if sample.len() > 2000 {
                    break;
                }
            }
            detect_language(&sample).map(str::to_string)
        })
    }

    fn load_cached_translation(&self) -> Task<Message> {
        let (Some(key), Some(db)) = (self.chapter_key(), self.database.clone()) else {
            return Task::none();
        };
        Task::perform(
            async move {
                let (source, book, chapter, language) = &key;
                let stored = db
                    .get_translation(source, book, chapter, language)
                    .await
                    .ok()
                    .flatten();
                TranslationMessage::Loaded(key, stored)
            },
            Message::Translation,
        )
    }

    fn load_glossary(&mut self) -> Task<Message> {
        let Some(book) = self.viewed_book.as_ref() else {
            return Task::none();
        };
        let key = (
            book.source_id().to_string(),
            book.id().to_string(),
            self.translation.target.clone(),
        );
        if self.translation.glossary_book.as_ref() == Some(&key) {
            return Task::none();
        }
        let Some(db) = self.database.clone() else {
            return Task::none();
        };
        Task::perform(
            async move {
                let entries = load_glossary_entries(&db, &key).await;
                TranslationMessage::GlossaryLoaded(key, entries)
            },
            Message::Translation,
        )
    }

    /// Adds the characters noted so far to the glossary: names written in the target's letters
    /// right away, the rest through the reading assistant.
    fn fill_glossary(&mut self) -> Task<Message> {
        let (Some(key), Some(db)) = (
            self.translation.glossary_book.clone(),
            self.database.clone(),
        ) else {
            return Task::none();
        };
        if self.translation.glossary_filling {
            return Task::none();
        }
        let chapter_text = self
            .active_chapter
            .as_ref()
            .map(|(_, blocks)| super::ai::blocks_text(blocks))
            .unwrap_or_default();
        let update = translate::glossary_update(
            &self.known_characters(),
            &self.translation.glossary_stored,
            &chapter_text,
            &key.2,
        );
        if update.ready.is_empty() && update.to_translate.is_empty() {
            self.translation.glossary_status =
                Some("Every character noted so far is in the glossary.".into());
            return Task::none();
        }
        let engine = if update.to_translate.is_empty() {
            None
        } else {
            match self.translation_engine(AfterEngine::FillGlossary) {
                Ok(engine) => Some(engine),
                Err(task) => return task,
            }
        };
        self.translation.glossary_filling = true;
        self.translation.glossary_status = None;
        let cancel = Arc::new(AtomicBool::new(false));
        let done_key = key.clone();
        Task::perform(
            fill_glossary(db, engine, key, update, cancel),
            move |result| {
                Message::Translation(TranslationMessage::GlossaryFilled(done_key.clone(), result))
            },
        )
    }

    fn glossary_entries(&self) -> Vec<GlossaryEntry> {
        translate::parse_glossary(&self.translation.glossary.text())
    }

    /// After the on-device model loads (or fails to), start or report the
    /// translation that was waiting for it.
    pub(super) fn resume_translation_after_engine(
        &mut self,
        error: Option<String>,
    ) -> Task<Message> {
        let Some(after) = self.translation.waiting_for_engine.take() else {
            return Task::none();
        };
        match error {
            Some(e) => {
                self.translation.error = Some(e);
                Task::none()
            }
            None => Task::done(Message::Translation(match after {
                AfterEngine::Translate => TranslationMessage::Translate,
                AfterEngine::FillGlossary => TranslationMessage::FillGlossary,
            })),
        }
    }

    /// The reading assistant's engine, loading the on-device model if needed and doing `after`
    /// once it has.
    fn translation_engine(&mut self, after: AfterEngine) -> Result<Engine, Task<Message>> {
        if self.ai.backend == AiBackend::Cloud {
            if let Some(missing) = self.ai.cloud.missing() {
                self.translation.error = Some(format!("Cloud translation: {missing}"));
                return Err(Task::none());
            }
            return Ok(Engine::Cloud(self.ai.cloud.config()));
        }
        if let Some(engine) = &self.ai.engine {
            return Ok(Engine::Local(engine.clone()));
        }
        if !book_core::ai::is_model_downloaded(self.ai.model()) {
            self.translation.error = Some(
                "Translation uses the reading assistant. Download its model, or pick a cloud \
                 provider, in Settings → Reading assistant."
                    .into(),
            );
            return Err(Task::none());
        }
        self.translation.waiting_for_engine = Some(after);
        Err(self.load_engine())
    }

    /// Why the reading assistant can't run, found without loading anything. Translation needs
    /// it: it reads the story for context and does or finishes the translating.
    fn missing_assistant(&self) -> Option<String> {
        match self.ai.backend {
            AiBackend::Cloud => self
                .ai
                .cloud
                .missing()
                .map(|missing| format!("Cloud translation: {missing}")),
            AiBackend::Local
                if self.ai.engine.is_none()
                    && !book_core::ai::is_model_downloaded(self.ai.model()) =>
            {
                Some(
                    "Translation needs the reading assistant: it reads the story and \
                     translates. Download its model, or pick a cloud provider, in Settings → \
                     Reading assistant."
                        .into(),
                )
            }
            AiBackend::Local => None,
        }
    }

    fn start_translation(&mut self) -> Task<Message> {
        let Some(key) = self.chapter_key() else {
            return Task::none();
        };
        if self.translation.job.as_ref().is_some_and(|j| j.key == key) {
            return Task::none();
        }
        if let Some(missing) = self.translation_blocker() {
            self.translation.error = Some(missing);
            return Task::none();
        }
        self.start_pipeline(key)
    }

    /// Why a translation can't start: no reading assistant, or, for the on-device one, no draft
    /// model.
    fn translation_blocker(&self) -> Option<String> {
        self.missing_assistant().or_else(|| {
            (self.drafts_first() && draft_model(nllb::MODELS).is_none()).then(|| {
                format!(
                    "Download the offline draft model below first ({}).",
                    format_size(nllb::MODELS[0].size_bytes())
                )
            })
        })
    }

    /// Whether the assistant polishes an NLLB draft instead of translating directly: only the
    /// small on-device one, and only in builds with NLLB.
    fn drafts_first(&self) -> bool {
        self.ai.backend == AiBackend::Local && nllb::BUILT_IN
    }

    /// The offline draft model, when the assistant polishes drafts; `Err` when it's needed and
    /// not downloaded.
    fn drafter(&self) -> Result<Option<Drafter>, ()> {
        if !self.drafts_first() {
            return Ok(None);
        }
        let model = draft_model(nllb::MODELS).ok_or(())?;
        Ok(Some(Drafter {
            engine: self.translation.nllb.clone(),
            model,
        }))
    }

    /// Which pipeline and assistant a translation made now comes from.
    fn pipeline_id(&self) -> String {
        let draft_id = match self.drafter() {
            Ok(Some(drafter)) => drafter.model.id,
            _ => DIRECT,
        };
        format!("{PIPELINE_V1}{draft_id}+{}", self.engine_id())
    }

    fn start_pipeline(&mut self, key: ChapterKey) -> Task<Message> {
        let Ok(drafter) = self.drafter() else {
            return Task::none();
        };
        let engine = match self.translation_engine(AfterEngine::Translate) {
            Ok(engine) => engine,
            Err(task) => return task,
        };
        let story = self.translation_context();
        let Some((chapter, blocks)) = &self.active_chapter else {
            return Task::none();
        };
        let translation = match &self.translation.current {
            Some((k, t)) if *k == key && t.blocks.len() == blocks.len() => t.clone(),
            _ => ChapterTranslation::new(blocks.len(), &self.pipeline_id()),
        };
        self.translation.current = Some((key.clone(), translation.clone()));
        if self.translation.mode == ShowMode::Original {
            self.translation.mode = ShowMode::Translated;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let Some(job) = self.new_job(
            engine,
            drafter,
            key.clone(),
            chapter.title.clone(),
            blocks,
            translation,
            story,
            cancel.clone(),
        ) else {
            return Task::none();
        };
        self.translation.job = Some(Job {
            key: key.clone(),
            cancel,
        });
        self.translation.error = None;
        self.translation.stage = None;
        self.translation.drafts = Some((key.clone(), HashMap::new()));
        run_job(job, key)
    }

    /// The work of translating a chapter's untranslated paragraphs; `None` if there are none.
    #[allow(clippy::too_many_arguments)]
    fn new_job(
        &self,
        engine: Engine,
        drafter: Option<Drafter>,
        key: ChapterKey,
        chapter_title: String,
        blocks: &[ReaderBlock],
        translation: ChapterTranslation,
        story: StoryContext,
        cancel: Arc<AtomicBool>,
    ) -> Option<TranslationJob> {
        let paragraphs: Vec<(usize, String)> = blocks
            .iter()
            .enumerate()
            .filter(|(i, _)| translation.blocks[*i].is_none())
            .map(|(i, block)| (i, tts_block_text(block)))
            .filter(|(_, text)| !text.is_empty())
            .collect();
        if paragraphs.is_empty() {
            return None;
        }
        let tuned = self.translation.tuning.resolve(self.ai.backend);
        Some(TranslationJob {
            engine,
            size: tuned.size,
            learn_terms: tuned.learn_terms,
            checks: tuned.checks,
            instructions: self.translation_instructions(),
            drafter,
            db: self.database.clone(),
            from: self.translation.source_language.clone(),
            key,
            translation,
            paragraphs,
            cancel,
            chapter_title,
            chapter_text: super::ai::blocks_text(blocks),
            notes_model_id: self.engine_id(),
            story,
            glossary: self.glossary_entries(),
        })
    }

    /// Once the open chapter is translated, in a book translated automatically, loads the next
    /// one to translate it in the background, so it's ready when the reader gets there.
    fn translate_ahead(&mut self) -> Task<Message> {
        if !self.book_is_auto()
            || self.translation.ahead.is_some()
            || self.translation.job.is_some()
        {
            return Task::none();
        }
        let (Some(book), Some((chapter, _)), Some(db)) = (
            self.viewed_book.clone(),
            &self.active_chapter,
            self.database.clone(),
        ) else {
            return Task::none();
        };
        let chapters = book_chapters(&book);
        let Some(next) = chapters
            .iter()
            .position(|c| c.id == chapter.id)
            .and_then(|i| chapters.get(i + 1))
            .cloned()
        else {
            return Task::none();
        };
        let key = (
            book.source_id().to_string(),
            book.id().to_string(),
            next.id.clone(),
            self.translation.target.clone(),
        );
        let source = self
            .sources
            .iter()
            .find(|s| s.source.id == book.source_id())
            .cloned();
        Task::perform(
            async move {
                let html = if book.is_local() {
                    book_core::api::get_local_novel_chapter_for_book(&book, &next.id).ok()?
                } else {
                    book_core::api::get_chapter_content(&db, &source?, book.id(), &next.id, false)
                        .await
                        .ok()?
                };
                let (source, book, chapter, language) = &key;
                let stored = db
                    .get_translation(source, book, chapter, language)
                    .await
                    .ok()
                    .flatten();
                Some(Box::new(AheadChapter {
                    key,
                    title: next.title,
                    blocks: crate::html_parser::parse_html(&html),
                    stored,
                }))
            },
            |ahead| Message::Translation(TranslationMessage::AheadLoaded(ahead)),
        )
    }

    /// Starts translating the next chapter, unless the reader has moved on meanwhile or the
    /// assistant isn't ready without asking anything of them.
    fn start_ahead(&mut self, ahead: AheadChapter) -> Task<Message> {
        let open = self.chapter_key();
        let still_next = open.as_ref().is_some_and(|open| {
            open.0 == ahead.key.0 && open.1 == ahead.key.1 && open.3 == ahead.key.3
        });
        if !still_next
            || open.as_ref() == Some(&ahead.key)
            || self.translation.ahead.is_some()
            || self.translation.job.is_some()
        {
            return Task::none();
        }
        let engine = match self.ai.backend {
            AiBackend::Cloud if self.ai.cloud.missing().is_none() => {
                Engine::Cloud(self.ai.cloud.config())
            }
            AiBackend::Local => match &self.ai.engine {
                Some(engine) => Engine::Local(engine.clone()),
                None => return Task::none(),
            },
            AiBackend::Cloud => return Task::none(),
        };
        let Ok(drafter) = self.drafter() else {
            return Task::none();
        };
        let translation = ahead
            .stored
            .filter(|t| t.blocks.len() == ahead.blocks.len())
            .unwrap_or_else(|| ChapterTranslation::new(ahead.blocks.len(), &self.pipeline_id()));
        let cancel = Arc::new(AtomicBool::new(false));
        let Some(job) = self.new_job(
            engine,
            drafter,
            ahead.key.clone(),
            ahead.title,
            &ahead.blocks,
            translation,
            self.translation_context_ahead(),
            cancel.clone(),
        ) else {
            return Task::none();
        };
        self.translation.ahead = Some(Job {
            key: ahead.key.clone(),
            cancel,
        });
        run_job(job, ahead.key)
    }

    fn cancel_ahead(&mut self) {
        if let Some(ahead) = self.translation.ahead.take() {
            ahead.cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// "about 3 min left", from the pace of the `done` paragraphs finished in `elapsed`; nothing
/// until there's a pace to go on.
fn time_left(elapsed: std::time::Duration, done: usize, remaining: usize) -> Option<String> {
    if done == 0 || remaining == 0 {
        return None;
    }
    let seconds = elapsed.as_secs_f64() / done as f64 * remaining as f64;
    Some(if seconds < 60.0 {
        "less than a minute left".to_string()
    } else {
        format!("about {} min left", (seconds / 60.0).round() as u64)
    })
}

/// Runs `job` in the background, reporting as `TranslationMessage`s.
fn run_job(job: TranslationJob, key: ChapterKey) -> Task<Message> {
    Task::run(
        iced::stream::channel(32, async move |mut out| {
            use iced::futures::SinkExt;
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let work = tokio::spawn(job.run(tx));
            while let Some(message) = rx.recv().await {
                let _ = out.send(message).await;
            }
            let result = work.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = out.send(TranslationMessage::Finished(key, result)).await;
        }),
        Message::Translation,
    )
}

impl MyApp {
    /// Runs `change` on the open glossary's database rows, then reloads the glossary.
    fn change_glossary<F, Fut>(&mut self, change: F) -> Task<Message>
    where
        F: FnOnce(Arc<book_core::Database>, (String, String, String)) -> Fut,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let (Some(key), Some(db)) = (
            self.translation.glossary_book.clone(),
            self.database.clone(),
        ) else {
            return Task::none();
        };
        Task::perform(change(db, key), |_| {
            Message::Translation(TranslationMessage::GlossarySaved)
        })
    }

    /// Entries the assistant added that the reader hasn't checked yet.
    fn unchecked_glossary(&self) -> Vec<&GlossaryEntry> {
        self.translation
            .glossary_stored
            .iter()
            .filter(|e| e.unchecked && e.is_used())
            .collect()
    }

    /// The first few entries waiting to be checked, each with where it came from, and buttons to
    /// accept or remove it. Hidden while the reader edits the glossary text, so the two can't
    /// disagree.
    fn render_unchecked_glossary(&self) -> Option<Element<'_, Message>> {
        const SHOWN: usize = 3;
        let unchecked = self.unchecked_glossary();
        if unchecked.is_empty() || self.translation.glossary_dirty {
            return None;
        }
        let mut list = column![
            row![
                text(format!(
                    "New in the glossary: check these ({})",
                    unchecked.len()
                ))
                .size(12)
                .color(theme::STAR_AMBER),
                space_fill_x(),
                secondary_button(
                    "All look right",
                    Message::Translation(TranslationMessage::CheckGlossary(
                        unchecked.iter().map(|e| e.term.clone()).collect(),
                    )),
                ),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(6);
        for entry in unchecked.iter().take(SHOWN) {
            let mut item = column![
                text(format!("{} = {}", entry.term, entry.translation))
                    .size(12)
                    .color(theme::TEXT_SLATE_50),
            ]
            .spacing(2);
            if !entry.context.is_empty() {
                item = item.push(
                    text(format!("“{}”", entry.context))
                        .size(11)
                        .color(theme::TEXT_SLATE_500),
                );
            }
            list = list.push(
                row![
                    item.width(Length::Fill),
                    secondary_button(
                        "Looks right",
                        Message::Translation(TranslationMessage::CheckGlossary(vec![
                            entry.term.clone(),
                        ])),
                    ),
                    secondary_button(
                        "Remove",
                        Message::Translation(TranslationMessage::RemoveGlossaryTerm(
                            entry.term.clone(),
                        )),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            );
        }
        if unchecked.len() > SHOWN {
            list = list.push(
                text(format!(
                    "{} more after these. To change one, edit its line below.",
                    unchecked.len() - SHOWN
                ))
                .size(11)
                .color(theme::TEXT_SLATE_500),
            );
        } else {
            list = list.push(
                text("To change one, edit its line below.")
                    .size(11)
                    .color(theme::TEXT_SLATE_500),
            );
        }
        Some(list.into())
    }

    pub(super) fn update_translation(&mut self, message: TranslationMessage) -> Task<Message> {
        match message {
            TranslationMessage::SettingsLoaded {
                target,
                mode,
                auto_books,
                tuning,
                instructions,
            } => {
                if let Some(json) = tuning {
                    self.translation.tuning = Tuning::from_setting(&json);
                }
                if let Some(text) = instructions {
                    self.translation.instructions = text_editor::Content::with_text(&text);
                    self.translation.instructions_saved = text;
                }
                self.translation.target = target
                    .filter(|t| LANGUAGES.iter().any(|(c, _)| c == t))
                    .unwrap_or_else(system_language);
                if let Some(mode) = mode.as_deref().and_then(ShowMode::from_setting) {
                    self.translation.mode = mode;
                }
                if let Some(books) = auto_books.and_then(|json| serde_json::from_str(&json).ok()) {
                    self.translation.auto_books = books;
                }
                Task::none()
            }
            TranslationMessage::Tune(message) => self.update_tuning(message),
            TranslationMessage::TogglePanel => {
                self.translation.show_panel = !self.translation.show_panel;
                if self.translation.show_panel {
                    self.show_tts_panel = false;
                    self.show_reader_settings = false;
                    self.ai.show_panel = false;
                }
                Task::none()
            }
            TranslationMessage::ClosePanel => {
                self.translation.show_panel = false;
                Task::none()
            }
            TranslationMessage::SetTarget(language) => {
                self.translation.target = language.code.to_string();
                let save = self.save_setting(SETTING_TARGET, language.code.to_string());
                Task::batch([save, self.translation_on_chapter_open()])
            }
            TranslationMessage::SetMode(mode) => {
                self.translation.mode = mode;
                self.save_setting(SETTING_MODE, mode.setting().to_string())
            }
            TranslationMessage::Translate => self.start_translation(),
            TranslationMessage::Stop => {
                if let Some(job) = self.translation.job.take() {
                    job.cancel.store(true, Ordering::Relaxed);
                }
                self.cancel_ahead();
                self.translation.waiting_for_engine = None;
                Task::none()
            }
            TranslationMessage::Retranslate => {
                // Keep the old translation unless a new one can be made.
                if let Some(missing) = self.translation_blocker() {
                    self.translation.error = Some(missing);
                    return Task::none();
                }
                if let Some(job) = self.translation.job.take() {
                    job.cancel.store(true, Ordering::Relaxed);
                }
                self.translation.current = None;
                self.translation.drafts = None;
                let (Some(key), Some(db)) = (self.chapter_key(), self.database.clone()) else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        let (source, book, chapter, language) = &key;
                        let _ = db.delete_translation(source, book, chapter, language).await;
                    },
                    |_| Message::Translation(TranslationMessage::Translate),
                )
            }
            TranslationMessage::Loaded(key, stored) => {
                if Some(&key) != self.chapter_key().as_ref() {
                    return Task::none();
                }
                let complete = stored.as_ref().is_some_and(|t| self.is_complete(t));
                if let Some(stored) = stored {
                    self.translation.current = Some((key, stored));
                }
                if self.book_is_auto() {
                    return if complete {
                        self.translate_ahead()
                    } else {
                        self.start_translation()
                    };
                }
                Task::none()
            }
            TranslationMessage::Stage(key, stage) => {
                if self.translation.job.as_ref().is_some_and(|j| j.key == key) {
                    if stage == Stage::Translating {
                        let (done, _) = self.translation_progress();
                        self.translation.translating_since =
                            Some((key.clone(), std::time::Instant::now(), done));
                    }
                    self.translation.stage = Some(stage);
                }
                Task::none()
            }
            TranslationMessage::Drafted(key, drafts) => {
                if let Some((drafts_key, shown)) = &mut self.translation.drafts
                    && *drafts_key == key
                {
                    shown.extend(drafts);
                }
                Task::none()
            }
            TranslationMessage::Progress(key, done) => {
                if let Some((drafts_key, shown)) = &mut self.translation.drafts
                    && *drafts_key == key
                {
                    for (index, _) in &done {
                        shown.remove(index);
                    }
                }
                if let Some((current_key, translation)) = &mut self.translation.current
                    && *current_key == key
                {
                    for (index, text) in done {
                        if let Some(slot) = translation.blocks.get_mut(index) {
                            *slot = Some(text);
                        }
                    }
                }
                Task::none()
            }
            TranslationMessage::NotesSaved {
                book,
                chapter_id,
                notes,
            } => self.update_ai(AiMessage::ChapterNotesSaved {
                book,
                chapter_id,
                notes,
            }),
            TranslationMessage::AheadLoaded(ahead) => match ahead {
                Some(ahead) => self.start_ahead(*ahead),
                None => Task::none(),
            },
            TranslationMessage::Finished(key, result) => {
                if self
                    .translation
                    .ahead
                    .as_ref()
                    .is_some_and(|j| j.key == key)
                {
                    self.translation.ahead = None;
                    return Task::none();
                }
                let was_shown = self.translation.job.as_ref().is_some_and(|j| j.key == key);
                if was_shown {
                    self.translation.job = None;
                    self.translation.stage = None;
                }
                // Drafts left by a stopped job were never polished or saved.
                if self
                    .translation
                    .drafts
                    .as_ref()
                    .is_some_and(|(k, _)| *k == key)
                {
                    self.translation.drafts = None;
                }
                if let Err(e) = result
                    && !e.contains(&book_core::ai::Cancelled.to_string())
                    && Some(&key) == self.chapter_key().as_ref()
                {
                    self.translation.error = Some(e);
                    return Task::none();
                }
                if was_shown && Some(&key) == self.chapter_key().as_ref() {
                    return self.translate_ahead();
                }
                Task::none()
            }
            TranslationMessage::SetAuto(on) => {
                let Some(book) = &self.viewed_book else {
                    return Task::none();
                };
                let key = book_setting_key(book.source_id(), book.id());
                if on {
                    self.translation.auto_books.insert(key);
                } else {
                    self.translation.auto_books.remove(&key);
                }
                let json = serde_json::to_string(&self.translation.auto_books).unwrap_or_default();
                let save = self.save_setting(SETTING_AUTO_BOOKS, json);
                if on {
                    Task::batch([save, self.start_translation()])
                } else {
                    save
                }
            }
            TranslationMessage::BookInstructionsLoaded(key, text) => {
                if self.book_instructions_key().as_ref() == Some(&key) {
                    self.translation.book_instructions = text_editor::Content::with_text(&text);
                    self.translation.book_instructions_saved = text;
                    self.translation.book_instructions_key = Some(key);
                }
                Task::none()
            }
            TranslationMessage::GlossaryLoaded(key, entries) => {
                let current = self.viewed_book.as_ref().map(|b| {
                    (
                        b.source_id().to_string(),
                        b.id().to_string(),
                        self.translation.target.clone(),
                    )
                });
                if current.as_ref() == Some(&key) {
                    // Unsaved edits stay; saving compares them with what's stored now.
                    if !self.translation.glossary_dirty
                        || self.translation.glossary_book.as_ref() != Some(&key)
                    {
                        self.translation.glossary =
                            text_editor::Content::with_text(&translate::format_glossary(&entries));
                        self.translation.glossary_dirty = false;
                    }
                    self.translation.glossary_stored = entries;
                    self.translation.glossary_book = Some(key);
                }
                Task::none()
            }
            TranslationMessage::EditGlossary(action) => {
                if action.is_edit() {
                    self.translation.glossary_dirty = true;
                }
                self.translation.glossary.perform(action);
                Task::none()
            }
            TranslationMessage::SaveGlossary => {
                let (Some(key), Some(db)) = (
                    self.translation.glossary_book.clone(),
                    self.database.clone(),
                ) else {
                    return Task::none();
                };
                self.translation.glossary_dirty = false;
                let edits = translate::glossary_edits(
                    &self.translation.glossary_stored,
                    &self.translation.glossary.text(),
                );
                Task::perform(
                    async move {
                        let _ = db
                            .save_glossary_entries(&key.0, &key.1, &key.2, &edits)
                            .await;
                    },
                    |_| Message::Translation(TranslationMessage::GlossarySaved),
                )
            }
            TranslationMessage::GlossarySaved => {
                self.translation.glossary_book = None;
                self.load_glossary()
            }
            TranslationMessage::FillGlossary => self.fill_glossary(),
            TranslationMessage::CheckGlossary(terms) => {
                self.change_glossary(|db, (source, book, language)| async move {
                    let _ = db
                        .check_glossary_terms(&source, &book, &language, &terms)
                        .await;
                })
            }
            TranslationMessage::RemoveGlossaryTerm(term) => {
                // Like deleting its line in the editor: the reader's choice, kept for good.
                let removed = GlossaryEntry {
                    term,
                    edited: true,
                    ..GlossaryEntry::default()
                };
                self.change_glossary(|db, (source, book, language)| async move {
                    let _ = db
                        .save_glossary_entries(&source, &book, &language, &[removed])
                        .await;
                })
            }
            TranslationMessage::GlossaryFilled(key, result) => {
                self.translation.glossary_filling = false;
                self.translation.glossary_status = Some(match result {
                    Ok(0) => "Nothing could be added to the glossary this time.".to_string(),
                    Ok(1) => "Added or updated 1 glossary entry.".to_string(),
                    Ok(n) => format!("Added or updated {n} glossary entries."),
                    Err(e) => e,
                });
                if self.translation.glossary_book.as_ref() == Some(&key) {
                    self.translation.glossary_book = None;
                    return self.load_glossary();
                }
                Task::none()
            }
            TranslationMessage::DownloadNllb(model) => self.download_nllb(model),
            TranslationMessage::NllbProgress(done, total) => {
                if let Some(download) = &mut self.translation.nllb_download {
                    download.done = done;
                    download.total = total;
                }
                Task::none()
            }
            TranslationMessage::CancelNllbDownload => {
                if let Some(download) = &self.translation.nllb_download {
                    download.cancel.store(true, Ordering::Relaxed);
                }
                Task::none()
            }
            TranslationMessage::NllbDownloaded(result) => {
                self.translation.nllb_download = None;
                if let Err(e) = result
                    && e != book_core::ai::Cancelled.to_string()
                {
                    self.translation.error = Some(e);
                }
                self.refresh_storage()
            }
            TranslationMessage::DeleteNllb(model) => {
                if self
                    .translation
                    .nllb_download
                    .as_ref()
                    .is_some_and(|d| d.model == model)
                {
                    return Task::none();
                }
                if let Some(job) = self.translation.job.take() {
                    job.cancel.store(true, Ordering::Relaxed);
                }
                self.translation.nllb.unload();
                if let Err(e) = nllb::delete(model) {
                    self.translation.error = Some(format!("{e:#}"));
                }
                self.refresh_storage()
            }
        }
    }

    fn download_nllb(&mut self, model: &'static NllbModel) -> Task<Message> {
        if self.translation.nllb_download.is_some() {
            return Task::none();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.translation.nllb_download = Some(NllbDownload {
            model,
            done: 0,
            total: model.size_bytes(),
            cancel: cancel.clone(),
        });
        self.translation.error = None;
        Task::run(
            iced::stream::channel(16, async move |mut out| {
                use iced::futures::SinkExt;
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let work = tokio::spawn(async move {
                    let mut last_step = u64::MAX;
                    nllb::download(model, &cancel, |done, total| {
                        // Every 0.5%, so the UI isn't flooded with updates.
                        let step = done * 200 / total.max(1);
                        if step != last_step {
                            last_step = step;
                            let _ = tx.send(TranslationMessage::NllbProgress(done, total));
                        }
                    })
                    .await
                    .map_err(|e| format!("{e:#}"))
                });
                while let Some(progress) = rx.recv().await {
                    let _ = out.send(progress).await;
                }
                let result = work.await.unwrap_or_else(|e| Err(e.to_string()));
                let _ = out.send(TranslationMessage::NllbDownloaded(result)).await;
            }),
            Message::Translation,
        )
    }

    /// Every text block of the open chapter has a translation.
    fn is_complete(&self, translation: &ChapterTranslation) -> bool {
        let Some((_, blocks)) = &self.active_chapter else {
            return false;
        };
        translation.blocks.len() == blocks.len()
            && blocks.iter().enumerate().all(|(i, block)| {
                translation.blocks[i].is_some() || tts_block_text(block).is_empty()
            })
    }

    // ------------------------------------------------------------------
    // View
    // ------------------------------------------------------------------

    pub(super) fn render_translate_button(&self) -> Element<'_, Message> {
        let active = self.showing_translation() || self.translation.job.is_some();
        let open = self.translation.show_panel;
        let label = match &self.translation.job {
            Some(_) => {
                let (done, total) = self.translation_progress();
                format!("{done}/{total}")
            }
            None => "Translate".to_string(),
        };
        button(icon_label(
            Icon::Globe,
            label,
            12,
            if active {
                theme::ACCENT_INDIGO_400
            } else {
                theme::TEXT_SLATE_50
            },
        ))
        .on_press(Message::Translation(TranslationMessage::TogglePanel))
        .padding([8, 12])
        .style(move |_, status| button::Style {
            background: Some(iced::Background::Color(if active {
                theme::ACCENT_INDIGO_MUTED
            } else if open || status == button::Status::Hovered {
                theme::BG_SLATE_700
            } else {
                theme::BG_SLATE_800
            })),
            border: iced::Border {
                color: if open || active {
                    theme::ACCENT_INDIGO_500
                } else {
                    theme::BORDER_SLATE_700
                },
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        })
        .into()
    }

    /// (translated, translatable) blocks of the open chapter.
    fn translation_progress(&self) -> (usize, usize) {
        let Some((_, blocks)) = &self.active_chapter else {
            return (0, 0);
        };
        let total = blocks
            .iter()
            .filter(|b| !tts_block_text(b).is_empty())
            .count();
        let done = self
            .translation
            .current
            .as_ref()
            .filter(|(k, _)| Some(k) == self.chapter_key().as_ref())
            .map_or(0, |(_, t)| t.done_count());
        (done, total)
    }

    pub(super) fn render_translation_overlay(&self, is_mobile: bool) -> Element<'_, Message> {
        let state = &self.translation;
        let header = row![
            icon(Icon::Globe, 17.0, theme::ACCENT_INDIGO_400),
            bold_text("Translation")
                .size(14)
                .color(theme::TEXT_SLATE_50),
            space_fill_x(),
            button(icon(Icon::Close, 15.0, theme::TEXT_SLATE_400))
                .on_press(Message::Translation(TranslationMessage::ClosePanel))
                .padding(6)
                .style(theme::ghost_button),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let languages: Vec<TargetLanguage> = LANGUAGES
            .iter()
            .map(|(code, name)| TargetLanguage { code, name })
            .collect();
        let selected = languages.iter().find(|l| l.code == state.target).cloned();
        let target = pick_list(languages, selected, |l| {
            Message::Translation(TranslationMessage::SetTarget(l))
        })
        .padding(6);
        let from = match &state.source_language {
            Some(code) => format!("from {}", language_name(code)),
            None => "language not detected".to_string(),
        };
        let target_row = row![
            text("Into").size(12).color(theme::TEXT_SLATE_400),
            target,
            text(from).size(11).color(theme::TEXT_SLATE_500),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let mode_button = |label: &'static str, mode: ShowMode| {
            choice_button(
                label,
                state.mode == mode,
                Message::Translation(TranslationMessage::SetMode(mode)),
            )
        };
        let modes = row![
            mode_button("Translation", ShowMode::Translated),
            mode_button("Side by side", ShowMode::Bilingual),
            mode_button("Original", ShowMode::Original),
        ]
        .spacing(6);

        let (done, total) = self.translation_progress();
        let status: Element<'_, Message> = if state.waiting_for_engine.is_some() {
            text("Loading the on-device model…")
                .size(12)
                .color(theme::TEXT_SLATE_400)
                .into()
        } else if state.job.is_some() {
            let step = match &state.stage {
                None => "Getting the story so far…".to_string(),
                Some(Stage::Reading(progress)) if progress.is_empty() => {
                    "Step 1 of 3: reading the chapter for context…".to_string()
                }
                Some(Stage::Reading(progress)) => format!("Step 1 of 3: {progress}…"),
                Some(Stage::Glossary) => {
                    "Step 2 of 3: adding new names and terms to the glossary…".into()
                }
                Some(Stage::Translating) => {
                    let left = state
                        .translating_since
                        .as_ref()
                        .filter(|(key, ..)| state.job.as_ref().is_some_and(|j| j.key == *key))
                        .and_then(|(_, since, start)| {
                            time_left(
                                since.elapsed(),
                                done.saturating_sub(*start),
                                total.saturating_sub(done),
                            )
                        })
                        .map(|left| format!(", {left}"))
                        .unwrap_or_default();
                    format!("Step 3 of 3: translating… {done} of {total} paragraphs{left}")
                }
            };
            row![
                text(step).size(12).color(theme::ACCENT_INDIGO_400),
                space_fill_x(),
                secondary_button("Stop", Message::Translation(TranslationMessage::Stop)),
            ]
            .align_y(Alignment::Center)
            .into()
        } else {
            let engine = state
                .current
                .as_ref()
                .filter(|(_, t)| t.done_count() > 0)
                .map(|(_, t)| t.engine_id.clone());
            let retranslate = Message::Translation(TranslationMessage::Retranslate);
            let translate = Message::Translation(TranslationMessage::Translate);
            match engine {
                // Kept as it is until asked: the old translation still reads fine.
                Some(engine) if !has_context(&engine) => {
                    let mut actions = row![primary_button_owned(
                        "Retranslate with context".into(),
                        retranslate
                    )]
                    .spacing(6);
                    if done < total {
                        actions = actions.push(secondary_button("Continue", translate));
                    }
                    column![
                        text(format!(
                            "Translated before story context ({engine}): names and genders may \
                             not match from chapter to chapter."
                        ))
                        .size(12)
                        .color(theme::STAR_AMBER),
                        actions,
                    ]
                    .spacing(6)
                    .into()
                }
                Some(engine) if total > 0 && done >= total => row![
                    row![
                        icon(Icon::Check, 13.0, theme::SUCCESS_GREEN),
                        text(format!("Translated ({})", engine_label(&engine)))
                            .size(12)
                            .color(theme::TEXT_SLATE_400),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    space_fill_x(),
                    secondary_button("Translate again", retranslate),
                ]
                .align_y(Alignment::Center)
                .into(),
                _ => {
                    let label = if done > 0 {
                        format!("Continue ({done} of {total} done)")
                    } else {
                        "Translate chapter".to_string()
                    };
                    primary_button_owned(label, translate)
                }
            }
        };

        let same_language = state.source_language.as_deref() == Some(state.target.as_str());
        let assistant = match self.ai.backend {
            AiBackend::Local => format!("its on-device model, {}", self.ai.model().name),
            AiBackend::Cloud => format!("its cloud model, {}", self.ai.cloud.model),
        };
        let how = if self.drafts_first() {
            "then polishes a draft an offline model makes of every paragraph, with the story so \
             far"
        } else {
            "then translates with the story so far"
        };
        let engine_note = format!(
            "The reading assistant ({assistant}) reads each chapter, keeps names consistent, \
             {how}. Change the assistant in Settings."
        );

        let auto = toggler(self.book_is_auto())
            .label("Translate this book automatically, a chapter ahead")
            .text_size(12)
            .size(16)
            .on_toggle(|on| Message::Translation(TranslationMessage::SetAuto(on)));

        let glossary_editor = text_editor(&state.glossary)
            .placeholder("Name = Translation, one per line")
            .on_action(|a| Message::Translation(TranslationMessage::EditGlossary(a)))
            .height(110)
            .size(12);
        let mut glossary_actions = row![].spacing(6).align_y(Alignment::Center);
        if state.glossary_filling {
            glossary_actions = glossary_actions.push(
                text("Filling in names…")
                    .size(12)
                    .color(theme::TEXT_SLATE_400),
            );
        } else if !state.glossary_dirty && !self.known_characters().is_empty() {
            glossary_actions = glossary_actions.push(secondary_button(
                "Fill from characters",
                Message::Translation(TranslationMessage::FillGlossary),
            ));
        }
        if state.glossary_dirty {
            glossary_actions = glossary_actions.push(primary_button(
                "Save glossary",
                Message::Translation(TranslationMessage::SaveGlossary),
            ));
        }

        let mut body = column![header, target_row, modes, status].spacing(10);
        if same_language {
            body = body.push(
                text(format!(
                    "This chapter already looks {}.",
                    language_name(&state.target)
                ))
                .size(11)
                .color(theme::STAR_AMBER),
            );
        }
        if let Some(e) = &state.error {
            body = body.push(text(e).size(12).color(theme::ERROR_RED));
        }
        body = body.push(auto);
        let mut glossary = column![
            bold_text("Glossary").size(12).color(theme::TEXT_SLATE_300),
            text("Names and terms to translate the same way in every chapter of this book.")
                .size(11)
                .color(theme::TEXT_SLATE_500),
        ]
        .spacing(4);
        if let Some(unchecked) = self.render_unchecked_glossary() {
            glossary = glossary.push(unchecked);
        }
        glossary = glossary.push(glossary_editor).push(glossary_actions);
        if let Some(status) = &state.glossary_status {
            glossary = glossary.push(text(status).size(11).color(theme::TEXT_SLATE_400));
        }
        body = body.push(glossary);
        // Drafts are only made for the on-device assistant, in builds with NLLB.
        if self.drafts_first() {
            body = body.push(self.render_nllb_models());
        }
        body = body.push(self.render_tuning());
        body = body.push(text(engine_note).size(11).color(theme::TEXT_SLATE_500));

        let card = container(scrollable(body))
            .width(if is_mobile {
                Length::Fill
            } else {
                Length::Fixed(400.0)
            })
            .padding(16)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_850)),
                border: iced::Border {
                    color: theme::ACCENT_INDIGO_500,
                    width: 1.5,
                    radius: 12.0.into(),
                },
                shadow: iced::Shadow {
                    color: iced::Color::from_rgba(0.0, 0.0, 0.0, 0.5),
                    offset: iced::Vector::new(0.0, 8.0),
                    blur_radius: 20.0,
                },
                ..Default::default()
            });
        let inner: Element<'_, Message> = if is_mobile {
            card.into()
        } else {
            row![space_fill_x(), card].into()
        };
        container(inner)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(iced::Padding {
                top: if is_mobile { 45.0 } else { 55.0 },
                right: 14.0,
                bottom: 14.0,
                left: 14.0,
            })
            .into()
    }

    /// The offline draft models: download, follow the download, or delete each.
    fn render_nllb_models(&self) -> Element<'_, Message> {
        let mut models = column![
            bold_text("Offline draft model")
                .size(12)
                .color(theme::TEXT_SLATE_300),
            text("Drafts every paragraph on this device. The largest one downloaded is used.")
                .size(11)
                .color(theme::TEXT_SLATE_500),
        ]
        .spacing(6);
        for model in nllb::MODELS {
            models = models.push(self.render_nllb_model(model));
        }
        models
            .push(
                text(nllb::LICENSE_NOTE)
                    .size(10)
                    .color(theme::TEXT_SLATE_500),
            )
            .into()
    }

    fn render_nllb_model(&self, model: &'static NllbModel) -> Element<'_, Message> {
        let size = format_size(model.size_bytes());
        let action: Element<'_, Message> = match &self.translation.nllb_download {
            Some(d) if d.model == model => row![
                progress_bar(0.0..=d.total.max(1) as f32, d.done as f32)
                    .length(Length::Fill)
                    .girth(6),
                text(format!("{} / {size}", format_size(d.done)))
                    .size(11)
                    .color(theme::TEXT_SLATE_400),
                secondary_button(
                    "Cancel",
                    Message::Translation(TranslationMessage::CancelNllbDownload)
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
            Some(_) => text("Waiting for the other download…")
                .size(12)
                .color(theme::TEXT_SLATE_400)
                .into(),
            None if nllb::is_downloaded(model) => row![
                row![
                    icon(Icon::Check, 13.0, theme::SUCCESS_GREEN),
                    text(format!("Downloaded ({size})"))
                        .size(12)
                        .color(theme::TEXT_SLATE_400),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                space_fill_x(),
                secondary_button(
                    "Delete",
                    Message::Translation(TranslationMessage::DeleteNllb(model))
                ),
            ]
            .align_y(Alignment::Center)
            .into(),
            None => primary_button_owned(
                format!("Download ({size})"),
                Message::Translation(TranslationMessage::DownloadNllb(model)),
            ),
        };
        column![
            text(format!("{}: {}", model.name, model.description))
                .size(11)
                .color(theme::TEXT_SLATE_400),
            action,
        ]
        .spacing(4)
        .into()
    }

    /// A reader block with its translation: in place of the original, or
    /// above it with the original muted underneath.
    pub(super) fn render_translated_block<'a>(
        &'a self,
        block: &'a ReaderBlock,
        translated: &'a str,
        size: f32,
        color: iced::Color,
    ) -> Element<'a, Message> {
        let style = &self.reader_style;
        let (size, font, line_height) = match block {
            ReaderBlock::Heading(_, level) => (
                size + if *level <= 2 { 6.0 } else { 2.0 },
                style.font.bold(),
                1.3,
            ),
            _ => (size, style.font.font(), style.spacing.line_height()),
        };
        let translated_text = text(translated)
            .size(size)
            .color(color)
            .font(font)
            .line_height(line_height)
            .align_x(style.alignment())
            .width(Length::Fill);
        if self.translation.mode != ShowMode::Bilingual {
            return translated_text.into();
        }
        column![
            translated_text,
            text(tts_block_text(block))
                .size(size - 3.0)
                .color(style.palette().muted)
                .font(font)
                .line_height(line_height),
        ]
        .spacing(4)
        .into()
    }
}

/// A small toggle-style button for one of several choices.
pub(super) fn choice_button(
    label: &'static str,
    selected: bool,
    on_press: Message,
) -> button::Button<'static, Message> {
    button(text(label).size(11).color(if selected {
        theme::TEXT_SLATE_50
    } else {
        theme::TEXT_SLATE_400
    }))
    .on_press(on_press)
    .padding([5, 10])
    .style(move |_, status| button::Style {
        background: Some(iced::Background::Color(if selected {
            theme::ACCENT_INDIGO_600
        } else if status == button::Status::Hovered {
            theme::BG_SLATE_700
        } else {
            theme::BG_SLATE_800
        })),
        border: iced::Border {
            radius: 6.0.into(),
            ..Default::default()
        },
        ..Default::default()
    })
}

fn primary_button_owned(label: String, on_press: Message) -> Element<'static, Message> {
    button(bold_text(label).size(12).color(theme::TEXT_SLATE_50))
        .on_press(on_press)
        .padding([7, 14])
        .style(|_, status| button::Style {
            background: Some(iced::Background::Color(
                if status == button::Status::Hovered {
                    theme::ACCENT_INDIGO_600
                } else {
                    theme::ACCENT_INDIGO_500
                },
            )),
            border: iced::Border {
                radius: 6.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

/// A book's glossary for one language. A glossary saved before glossaries had a language
/// moves into this one, as the reader's own entries.
async fn load_glossary_entries(
    db: &book_core::Database,
    (source, book, language): &(String, String, String),
) -> Vec<GlossaryEntry> {
    let old_key = format!("{GLOSSARY_PREFIX}{}", book_setting_key(source, book));
    if let Some(text) = db.get_setting(&old_key).await.ok().flatten() {
        let entries: Vec<GlossaryEntry> = translate::parse_glossary(&text)
            .into_iter()
            .map(|entry| GlossaryEntry {
                edited: true,
                ..entry
            })
            .collect();
        if db
            .save_glossary_entries(source, book, language, &entries)
            .await
            .is_ok()
        {
            let _ = db.delete_setting(&old_key).await;
        }
    }
    db.get_glossary(source, book, language)
        .await
        .unwrap_or_default()
}

/// Saves the names `update` has ready and asks `engine` for the rest, a batch at a time.
/// Returns how many entries were saved.
async fn fill_glossary(
    db: Arc<book_core::Database>,
    engine: Option<Engine>,
    (source, book, language): (String, String, String),
    update: translate::GlossaryUpdate,
    cancel: Arc<AtomicBool>,
) -> Result<usize, String> {
    let mut saved = update.ready.len();
    db.save_glossary_entries(&source, &book, &language, &update.ready)
        .await
        .map_err(|e| e.to_string())?;
    let Some(engine) = engine else {
        return Ok(saved);
    };
    for names in update.to_translate.chunks(translate::NAMES_PER_PROMPT) {
        let prompt = translate::name_translation_prompt(names, &language);
        let reply = generate_text(engine.clone(), prompt, cancel.clone()).await?;
        let entries = translate::parse_name_translations(&reply, names, &language);
        db.save_glossary_entries(&source, &book, &language, &entries)
            .await
            .map_err(|e| e.to_string())?;
        saved += entries.len();
    }
    Ok(saved)
}

/// The offline model that drafts paragraphs for the on-device assistant.
#[derive(Clone)]
struct Drafter {
    engine: Arc<nllb::NllbEngine>,
    model: &'static NllbModel,
}

/// The draft model: the largest of `models` that's downloaded.
pub(super) fn draft_model(models: &'static [NllbModel]) -> Option<&'static NllbModel> {
    models
        .iter()
        .filter(|model| nllb::is_downloaded(model))
        .max_by_key(|model| model.size_bytes())
}

/// How many polished paragraphs before a batch the assistant sees.
const PREVIOUS_PARAGRAPHS: usize = 3;

/// What the assistant knows about the story when it polishes this chapter.
struct ChapterStory {
    /// The recap so far, then this chapter's summary.
    summary: String,
    characters: Vec<MergedCharacter>,
}

/// One chapter's translation, run off the UI thread.
struct TranslationJob {
    /// The reading assistant, which reads the chapter and polishes the drafts.
    engine: Engine,
    size: BatchSize,
    /// Whether the assistant adds the chapter's world terms to the glossary.
    learn_terms: bool,
    /// Whether each translated paragraph is checked and asked again when it fails.
    checks: bool,
    /// The reader's own instructions, added to every translation prompt.
    instructions: String,
    /// Makes the drafts the on-device assistant polishes; a cloud one translates directly.
    drafter: Option<Drafter>,
    db: Option<Arc<book_core::Database>>,
    from: Option<String>,
    key: ChapterKey,
    translation: ChapterTranslation,
    paragraphs: Vec<(usize, String)>,
    cancel: Arc<AtomicBool>,
    chapter_title: String,
    chapter_text: String,
    /// Stored with chapter notes the job writes.
    notes_model_id: String,
    story: StoryContext,
    /// The glossary to use when there's no database to keep one in.
    glossary: Vec<GlossaryEntry>,
}

impl TranslationJob {
    /// Gets the story so far, brings the glossary up to date, then drafts and polishes batch by
    /// batch, saving and reporting after each.
    async fn run(mut self, tx: UnboundedSender<TranslationMessage>) -> Result<(), String> {
        let story = self.chapter_story(&tx).await?;
        let glossary = self.update_glossary(&story.characters, &tx).await?;
        let glossary = self.learn_terms(&story.characters, glossary, &tx).await?;
        self.draft_and_polish(&story, &glossary, &tx).await
    }

    fn stage(&self, tx: &UnboundedSender<TranslationMessage>, stage: Stage) {
        let _ = tx.send(TranslationMessage::Stage(self.key.clone(), stage));
    }

    /// The characters and summary to translate with. The open chapter's notes are read first
    /// when it has none, or only ones from before notes recorded gender and spelling.
    async fn chapter_story(
        &self,
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<ChapterStory, String> {
        let (source, book, chapter_id, _) = &self.key;
        let mut stored = None;
        if let Some(db) = &self.db {
            let outdated = db
                .get_outdated_note_chapters(source, book, prompts::NOTES_VERSION)
                .await
                .map_err(|e| e.to_string())?;
            if !outdated.contains_key(chapter_id) {
                stored = db
                    .get_chapter_notes(source, book)
                    .await
                    .map_err(|e| e.to_string())?
                    .remove(chapter_id);
            }
        }
        let notes = match stored {
            Some(notes) => notes,
            None if self.chapter_text.trim().is_empty() => ChapterNotes::default(),
            None => self.read_chapter(tx).await?,
        };

        let mut entries = self.story.entries_before.clone();
        entries.push(ChapterNotesEntry {
            chapter_title: self.chapter_title.clone(),
            notes: notes.clone(),
        });
        let entries = prompts::without_ignored(entries, &self.story.ignored);
        let summary = [
            self.story.recap.clone().unwrap_or_default(),
            notes.summary.trim().to_string(),
        ]
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
        Ok(ChapterStory {
            summary,
            characters: prompts::merge_characters(&entries),
        })
    }

    /// Has the assistant read the open chapter, and saves its notes as the assistant's own.
    async fn read_chapter(
        &self,
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<ChapterNotes, String> {
        self.stage(tx, Stage::Reading(String::new()));
        let (ai_tx, mut ai_rx) = tokio::sync::mpsc::unbounded_channel();
        let forward = {
            let (tx, key) = (tx.clone(), self.key.clone());
            tokio::spawn(async move {
                while let Some(message) = ai_rx.recv().await {
                    if let AiMessage::Status(progress) = message {
                        let _ = tx.send(TranslationMessage::Stage(
                            key.clone(),
                            Stage::Reading(progress),
                        ));
                    }
                }
            })
        };
        let label = format!("Reading {}", self.chapter_title);
        let notes = super::ai::read_chapter(
            self.engine.clone(),
            &self.chapter_title,
            &label,
            &self.chapter_text,
            self.cancel.clone(),
            ai_tx,
        )
        .await;
        let _ = forward.await;
        let notes = notes?;
        if let Some(db) = &self.db {
            let (source, book, chapter_id, _) = &self.key;
            let book = (source.clone(), book.clone());
            super::ai::save_chapter_notes(db, &book, chapter_id, &self.notes_model_id, &notes)
                .await?;
            let _ = tx.send(TranslationMessage::NotesSaved {
                book,
                chapter_id: chapter_id.clone(),
                notes: notes.clone(),
            });
        }
        Ok(notes)
    }

    /// Adds the characters' names the glossary lacks, and returns the glossary to use.
    async fn update_glossary(
        &self,
        characters: &[MergedCharacter],
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<Vec<GlossaryEntry>, String> {
        let Some(db) = &self.db else {
            return Ok(self.glossary.clone());
        };
        let (source, book, _, to) = &self.key;
        let stored = db
            .get_glossary(source, book, to)
            .await
            .map_err(|e| e.to_string())?;
        let update = translate::glossary_update(characters, &stored, &self.chapter_text, to);
        if update.ready.is_empty() && update.to_translate.is_empty() {
            return Ok(stored);
        }
        self.stage(tx, Stage::Glossary);
        let glossary_key = (source.clone(), book.clone(), to.clone());
        let saved = fill_glossary(
            db.clone(),
            Some(self.engine.clone()),
            glossary_key.clone(),
            update,
            self.cancel.clone(),
        )
        .await?;
        if saved > 0 {
            let _ = tx.send(TranslationMessage::GlossaryFilled(glossary_key, Ok(saved)));
        }
        db.get_glossary(source, book, to)
            .await
            .map_err(|e| e.to_string())
    }

    /// Adds the chapter's recurring terms that aren't names (places, ranks, invented words) to
    /// the glossary, so they read the same in every chapter. Only with a cloud assistant: the
    /// small on-device one is too slow and unreliable for it. A failure here only means no new
    /// terms; translation goes on.
    async fn learn_terms(
        &self,
        characters: &[MergedCharacter],
        glossary: Vec<GlossaryEntry>,
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<Vec<GlossaryEntry>, String> {
        let Some(db) = &self.db else {
            return Ok(glossary);
        };
        if !self.learn_terms || self.chapter_text.trim().is_empty() {
            return Ok(glossary);
        }
        self.stage(tx, Stage::Glossary);
        let (source, book, _, to) = &self.key;
        // Long chapters go part by part; each part knows the terms the ones before it found.
        let mut known = glossary.clone();
        let mut terms: Vec<GlossaryEntry> = Vec::new();
        for part in book_core::ai::prompts::split_chapter(&self.chapter_text) {
            if terms.len() >= translate::TERMS_PER_CHAPTER {
                break;
            }
            let prompt = translate::terms_prompt(part, &known, characters, to);
            let reply = match generate_text(self.engine.clone(), prompt, self.cancel.clone()).await
            {
                Ok(reply) => reply,
                Err(error) if error.contains(&book_core::ai::Cancelled.to_string()) => {
                    return Err(error);
                }
                Err(_) => break,
            };
            let found = translate::parse_terms(&reply, part, &known, characters, to);
            known.extend(found.iter().cloned());
            terms.extend(found);
        }
        terms.truncate(translate::TERMS_PER_CHAPTER);
        if terms.is_empty() {
            return Ok(glossary);
        }
        db.save_glossary_entries(source, book, to, &terms)
            .await
            .map_err(|e| e.to_string())?;
        let glossary_key = (source.clone(), book.clone(), to.clone());
        let _ = tx.send(TranslationMessage::GlossaryFilled(
            glossary_key,
            Ok(terms.len()),
        ));
        db.get_glossary(source, book, to)
            .await
            .map_err(|e| e.to_string())
    }

    /// Drafts each batch with NLLB, shows the drafts, and replaces them with the assistant's
    /// polished version. A paragraph the assistant didn't return usably keeps its draft.
    async fn draft_and_polish(
        &mut self,
        story: &ChapterStory,
        glossary: &[GlossaryEntry],
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<(), String> {
        let Some(drafter) = self.drafter.clone() else {
            return self.translate_directly(story, glossary, tx).await;
        };
        self.stage(tx, Stage::Translating);
        let to = self.key.3.clone();
        let paragraphs = std::mem::take(&mut self.paragraphs);
        let mut unpolished = 0;
        for batch in translate::batches(&paragraphs, self.size) {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(book_core::ai::Cancelled.to_string());
            }
            let texts: Vec<String> = batch.iter().map(|(_, text)| text.clone()).collect();
            let from = self
                .from
                .clone()
                .or_else(|| detect_language(&texts.join(" ")).map(str::to_string))
                .unwrap_or_else(|| "en".to_string());
            let translated = {
                let (nllb, model) = (drafter.engine.clone(), drafter.model);
                let cancel = self.cancel.clone();
                let (glossary, from, to) = (glossary.to_vec(), from.clone(), to.clone());
                tokio::task::spawn_blocking(move || {
                    nllb.translate(model, &texts, &glossary, &from, &to, &cancel)
                        .map_err(|e| format!("{e:#}"))
                })
                .await
                .map_err(|e| e.to_string())??
            };
            let drafts: Vec<translate::DraftParagraph> = batch
                .iter()
                .zip(translated)
                .map(|((index, source), draft)| translate::DraftParagraph {
                    index: *index,
                    source: source.clone(),
                    draft: draft.text,
                    missing_names: draft.missing_names,
                })
                .collect();
            let shown = drafts
                .iter()
                .filter(|d| !d.draft.is_empty())
                .map(|d| (d.index, d.draft.clone()))
                .collect();
            let _ = tx.send(TranslationMessage::Drafted(self.key.clone(), shown));

            let mut finished = self.polish(&drafts, story, glossary, &from).await?;
            // A small model may lose its place in a batch; what it got wrong gets a second go
            // on its own.
            if drafts.len() > 1 {
                for slot in finished.iter_mut().filter(|p| !p.cleaned) {
                    let alone: Vec<translate::DraftParagraph> = drafts
                        .iter()
                        .filter(|d| d.index == slot.index)
                        .cloned()
                        .collect();
                    if let Some(again) = self.polish(&alone, story, glossary, &from).await?.pop()
                        && again.cleaned
                    {
                        *slot = again;
                    }
                }
            }
            unpolished += finished.iter().filter(|p| !p.cleaned).count();
            let done = finished
                .into_iter()
                .filter(|p| !p.text.is_empty())
                .map(|p| (p.index, p.text))
                .collect();
            self.record(done, tx).await?;
        }
        if unpolished > 0 {
            return Err(format!(
                "{unpolished} paragraph{} couldn't be polished and show the offline draft. \
                 Translate again to retry.",
                if unpolished == 1 { "" } else { "s" },
            ));
        }
        Ok(())
    }

    /// The assistant translates each batch itself, with the story context. A paragraph a batch
    /// reply skipped or left in the original is asked again on its own.
    async fn translate_directly(
        &mut self,
        story: &ChapterStory,
        glossary: &[GlossaryEntry],
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<(), String> {
        self.stage(tx, Stage::Translating);
        let paragraphs = std::mem::take(&mut self.paragraphs);
        let mut failed = 0;
        for batch in translate::batches(&paragraphs, self.size) {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(book_core::ai::Cancelled.to_string());
            }
            let texts: Vec<&str> = batch.iter().map(|(_, text)| text.as_str()).collect();
            let from = self
                .from
                .clone()
                .or_else(|| detect_language(&texts.join(" ")).map(str::to_string))
                .unwrap_or_else(|| "en".to_string());
            let mut done = self
                .translate_batch(&batch, story, glossary, &from, &[])
                .await?;
            if batch.len() > 1 {
                for paragraph in &batch {
                    if let std::collections::hash_map::Entry::Vacant(slot) = done.entry(paragraph.0)
                    {
                        // A paragraph that fails again on its own only counts as failed;
                        // stopping is the only error that ends the chapter here.
                        let alone = std::slice::from_ref(paragraph);
                        match self
                            .translate_batch(alone, story, glossary, &from, &[])
                            .await
                        {
                            Ok(mut retried) => {
                                if let Some(text) = retried.remove(&paragraph.0) {
                                    slot.insert(text);
                                }
                            }
                            Err(error) if error.contains(&book_core::ai::Cancelled.to_string()) => {
                                return Err(error);
                            }
                            Err(_) => {}
                        }
                    }
                }
            }
            // Checks, and one more try on its own for each paragraph that fails them, kept
            // only if it does better.
            let problems = if self.checks {
                translate::translation_problems(&batch, &done, glossary)
            } else {
                HashMap::new()
            };
            for (index, notes) in problems {
                let alone: Vec<(usize, String)> =
                    batch.iter().filter(|(i, _)| *i == index).cloned().collect();
                match self
                    .translate_batch(&alone, story, glossary, &from, &notes)
                    .await
                {
                    Ok(mut retried) => {
                        let better = retried.remove(&index).filter(|text| {
                            translate::retry_is_better(&batch, &done, glossary, index, text)
                        });
                        if let Some(text) = better {
                            done.insert(index, text);
                        }
                    }
                    Err(error) if error.contains(&book_core::ai::Cancelled.to_string()) => {
                        return Err(error);
                    }
                    Err(_) => {}
                }
            }
            failed += batch.len() - done.len();
            self.record(done.into_iter().collect(), tx).await?;
        }
        if failed > 0 {
            return Err(format!(
                "{failed} paragraph{} couldn't be translated and show the original. Translate \
                 again to retry.",
                if failed == 1 { "" } else { "s" },
            ));
        }
        Ok(())
    }

    /// One request to the assistant to translate `batch` with the story context, told about
    /// `problems` an earlier attempt had.
    async fn translate_batch(
        &self,
        batch: &[(usize, String)],
        story: &ChapterStory,
        glossary: &[GlossaryEntry],
        from: &str,
        problems: &[String],
    ) -> Result<HashMap<usize, String>, String> {
        let to = &self.key.3;
        let previous = self.polished_before(batch[0].0);
        let context = translate::CleanupContext {
            summary: &story.summary,
            previous: &previous,
            characters: &story.characters,
            glossary,
            instructions: &self.instructions,
        };
        let prompt = translate::with_problems(
            translate::context_translation_prompt(batch, Some(from), to, &context, self.size),
            problems,
        );
        let reply = generate_text(self.engine.clone(), prompt, self.cancel.clone()).await?;
        Ok(translate::parse_direct(&reply, batch, to))
    }

    /// One request to the assistant to polish `drafts`.
    async fn polish(
        &self,
        drafts: &[translate::DraftParagraph],
        story: &ChapterStory,
        glossary: &[GlossaryEntry],
        from: &str,
    ) -> Result<Vec<translate::FinishedParagraph>, String> {
        let to = &self.key.3;
        let previous = self.polished_before(drafts[0].index);
        let context = translate::CleanupContext {
            summary: &story.summary,
            previous: &previous,
            characters: &story.characters,
            glossary,
            instructions: &self.instructions,
        };
        let prompt = translate::cleanup_prompt(drafts, Some(from), to, &context, self.size);
        let reply = generate_text(self.engine.clone(), prompt, self.cancel.clone()).await?;
        Ok(translate::parse_cleanup(&reply, drafts, to))
    }

    /// The last few translated paragraphs before block `index`, oldest first.
    fn polished_before(&self, index: usize) -> Vec<String> {
        let mut previous: Vec<String> = self.translation.blocks
            [..index.min(self.translation.blocks.len())]
            .iter()
            .rev()
            .flatten()
            .take(PREVIOUS_PARAGRAPHS)
            .cloned()
            .collect();
        previous.reverse();
        previous
    }

    /// Saves the translation so far and reports the newly translated blocks.
    async fn record(
        &mut self,
        done: Vec<(usize, String)>,
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<(), String> {
        let (source, book, chapter, to) = &self.key;
        for (index, text) in &done {
            if let Some(slot) = self.translation.blocks.get_mut(*index) {
                *slot = Some(text.clone());
            }
        }
        if let Some(db) = &self.db {
            db.save_translation(source, book, chapter, to, &self.translation)
                .await
                .map_err(|e| e.to_string())?;
        }
        let _ = tx.send(TranslationMessage::Progress(self.key.clone(), done));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_parser::ReaderSpan;
    use book_core::models::{BaseBook, Book, Chapter, Novel};

    fn reading_app() -> MyApp {
        let (mut app, _) = MyApp::new();
        let chapter = Chapter {
            id: "c1".to_string(),
            ..Chapter::default()
        };
        app.viewed_book = Some(Book::Novel(Novel {
            base: BaseBook {
                id: "book".to_string(),
                source_id: "local".to_string(),
                ..BaseBook::default()
            },
            chapters: vec![chapter.clone()],
            ..Novel::default()
        }));
        app.active_chapter = Some((
            chapter,
            vec![
                ReaderBlock::Heading("第一章".to_string(), 1),
                ReaderBlock::Image("map.png".to_string()),
                ReaderBlock::Paragraph(vec![ReaderSpan::Text("林雷举起木剑。".to_string())]),
            ],
        ));
        app.translation.target = "en".to_string();
        app
    }

    fn key() -> ChapterKey {
        (
            "local".to_string(),
            "book".to_string(),
            "c1".to_string(),
            "en".to_string(),
        )
    }

    #[test]
    fn progress_fills_in_blocks_and_read_aloud_follows_the_mode() {
        let mut app = reading_app();
        let _ = app.update_translation(TranslationMessage::Loaded(
            key(),
            Some(ChapterTranslation::new(3, "qwen")),
        ));
        assert_eq!(app.translation_progress(), (0, 2));
        assert!(!app.showing_translation());

        let _ = app.update_translation(TranslationMessage::Progress(
            key(),
            vec![(2, "Linley raised the wooden sword.".to_string())],
        ));
        assert_eq!(app.translation_progress(), (1, 2));
        assert!(app.showing_translation());
        assert_eq!(
            app.translated_block(2),
            Some("Linley raised the wooden sword.")
        );
        assert_eq!(app.spoken_block_text(2), "Linley raised the wooden sword.");
        // Not translated yet: read in the original.
        assert_eq!(app.spoken_block_text(0), "第一章");

        let _ = app.update_translation(TranslationMessage::SetMode(ShowMode::Original));
        assert_eq!(app.translated_block(2), None);
        assert_eq!(app.spoken_block_text(2), "林雷举起木剑。");
    }

    #[test]
    fn results_for_another_chapter_or_language_are_ignored() {
        let mut app = reading_app();
        let mut other = key();
        other.3 = "fr".to_string();
        let _ = app.update_translation(TranslationMessage::Loaded(
            other.clone(),
            Some(ChapterTranslation {
                blocks: vec![None, None, Some("Linley leva l'épée.".into())],
                engine_id: "qwen".into(),
            }),
        ));
        assert!(app.translation.current.is_none());
        let _ = app.update_translation(TranslationMessage::Progress(
            other,
            vec![(2, "Linley leva l'épée.".to_string())],
        ));
        assert_eq!(app.translated_block(2), None);
    }

    #[test]
    fn a_finished_cache_shows_without_translating_again() {
        let mut app = reading_app();
        app.translation
            .auto_books
            .insert(book_setting_key("local", "book"));
        let complete = ChapterTranslation {
            blocks: vec![
                Some("Chapter One".into()),
                None,
                Some("Linley raised it.".into()),
            ],
            engine_id: "qwen".into(),
        };
        assert!(app.is_complete(&complete));
        let _ = app.update_translation(TranslationMessage::Loaded(key(), Some(complete)));
        assert!(app.translation.job.is_none());
        assert!(app.translation.error.is_none());
        assert_eq!(app.translated_block(0), Some("Chapter One"));
    }

    #[test]
    fn an_unset_cloud_provider_explains_what_to_set_up() {
        let mut app = reading_app();
        app.ai.backend = AiBackend::Cloud;
        let _ = app.update_translation(TranslationMessage::Translate);
        assert!(app.translation.job.is_none());
        let error = app.translation.error.clone().unwrap_or_default();
        assert!(error.starts_with("Cloud translation: "), "{error}");
    }

    #[test]
    fn drafts_show_dimmed_until_polished_and_go_when_stopped() {
        let mut app = reading_app();
        let _ = app.update_translation(TranslationMessage::Loaded(
            key(),
            Some(ChapterTranslation::new(3, "pipeline")),
        ));
        app.translation.drafts = Some((key(), HashMap::new()));
        let _ = app.update_translation(TranslationMessage::Drafted(
            key(),
            vec![
                (0, "Chapter one".to_string()),
                (2, "Linley lifted the sword.".to_string()),
            ],
        ));
        assert!(app.showing_translation());
        assert_eq!(app.translated_block(2), Some("Linley lifted the sword."));
        assert!(app.is_draft_block(2));
        // Drafts aren't finished translation.
        assert_eq!(app.translation_progress(), (0, 2));

        let _ = app.update_translation(TranslationMessage::Progress(
            key(),
            vec![(2, "Linley raised the wooden sword.".to_string())],
        ));
        assert_eq!(
            app.translated_block(2),
            Some("Linley raised the wooden sword.")
        );
        assert!(!app.is_draft_block(2));
        assert!(app.is_draft_block(0));

        let _ = app.update_translation(TranslationMessage::Finished(
            key(),
            Err(book_core::ai::Cancelled.to_string()),
        ));
        assert_eq!(app.translated_block(0), None, "an unpolished draft goes");
        assert_eq!(
            app.translated_block(2),
            Some("Linley raised the wooden sword.")
        );
        assert!(app.translation.error.is_none());
    }

    #[test]
    fn only_a_downloaded_model_drafts() {
        let model = NllbModel {
            id: "nllb-test",
            name: "NLLB Test",
            files: &[("model.bin", 1)],
            ..nllb::MODELS[0].clone()
        };
        let models: &'static [NllbModel] = Box::leak(Box::new([model]));
        assert_eq!(draft_model(models), None);
        if let Some(model) = draft_model(nllb::MODELS) {
            assert!(nllb::is_downloaded(model));
        }
    }

    async fn temp_db(path: &str) -> Arc<book_core::Database> {
        let _ = std::fs::remove_file(path);
        Arc::new(
            book_core::Database::new(book_core::DatabaseMode::Local {
                path: path.to_string(),
            })
            .await
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn a_glossary_from_before_languages_moves_into_the_current_one() {
        let path = "glossary-migrate-test.db";
        let db = temp_db(path).await;
        let old_key = format!("{GLOSSARY_PREFIX}{}", book_setting_key("src", "book"));
        db.set_setting(&old_key, "林雷 = Linley\n德林 = Doehring")
            .await
            .unwrap();
        let key = ("src".to_string(), "book".to_string(), "en".to_string());
        let entries = load_glossary_entries(&db, &key).await;
        let terms: Vec<_> = entries
            .iter()
            .map(|e| (e.term.as_str(), e.edited))
            .collect();
        assert_eq!(terms, [("林雷", true), ("德林", true)]);
        // Moved, not copied: another language starts empty.
        assert_eq!(db.get_setting(&old_key).await.unwrap(), None);
        let french = ("src".to_string(), "book".to_string(), "fr".to_string());
        assert!(load_glossary_entries(&db, &french).await.is_empty());
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn names_already_in_the_targets_letters_fill_without_the_assistant() {
        use book_core::ai::prompts::{Gender, MergedCharacter};
        let path = "glossary-fill-test.db";
        let db = temp_db(path).await;
        let characters = [MergedCharacter {
            name: "Lin Lei".into(),
            notes: vec!["a boy".into()],
            chapters: Vec::new(),
            original: "林雷".into(),
            gender: Gender::Male,
        }];
        let key = ("src".to_string(), "book".to_string(), "en".to_string());
        let update = translate::glossary_update(&characters, &[], "", "en");
        let saved = fill_glossary(
            db.clone(),
            None,
            key.clone(),
            update,
            Arc::new(AtomicBool::new(false)),
        )
        .await
        .unwrap();
        assert_eq!(saved, 1);
        let entries = load_glossary_entries(&db, &key).await;
        assert_eq!(translate::format_glossary(&entries), "林雷 = Lin Lei (he)");
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn time_left_follows_the_pace_so_far() {
        use std::time::Duration;
        assert_eq!(time_left(Duration::from_secs(30), 0, 10), None);
        assert_eq!(time_left(Duration::from_secs(30), 10, 0), None);
        assert_eq!(
            time_left(Duration::from_secs(10), 10, 20).as_deref(),
            Some("less than a minute left")
        );
        assert_eq!(
            time_left(Duration::from_secs(60), 5, 15).as_deref(),
            Some("about 3 min left")
        );
    }

    #[test]
    fn the_chapter_translated_ahead_carries_on_when_opened() {
        let mut app = reading_app();
        let open = app.chapter_key().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        app.translation.ahead = Some(Job {
            key: open.clone(),
            cancel: cancel.clone(),
        });
        let _ = app.translation_on_chapter_open();
        assert!(app.translation.ahead.is_none());
        assert_eq!(app.translation.job.as_ref().map(|j| &j.key), Some(&open));
        assert!(!cancel.load(Ordering::Relaxed));
        // Progress from it now shows.
        let _ = app.update_translation(TranslationMessage::Progress(
            open.clone(),
            vec![(0, "Bonjour.".into())],
        ));
        assert_eq!(app.translated_block(0), Some("Bonjour."));

        // Opening any other chapter stops it.
        let other = Arc::new(AtomicBool::new(false));
        let mut elsewhere = open;
        elsewhere.2 = "some-other-chapter".into();
        app.translation.ahead = Some(Job {
            key: elsewhere,
            cancel: other.clone(),
        });
        let _ = app.translation_on_chapter_open();
        assert!(app.translation.ahead.is_none());
        assert!(other.load(Ordering::Relaxed));
    }

    #[test]
    fn a_finished_job_translated_ahead_leaves_the_shown_one_alone() {
        let mut app = reading_app();
        let open = app.chapter_key().unwrap();
        let mut next = open.clone();
        next.2 = "next".into();
        app.translation.job = Some(Job {
            key: open.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        app.translation.ahead = Some(Job {
            key: next.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        let _ = app.update_translation(TranslationMessage::Finished(next, Err("boom".into())));
        assert!(app.translation.ahead.is_none());
        assert!(app.translation.job.is_some());
        // Its failure isn't the open chapter's.
        assert!(app.translation.error.is_none());
    }

    #[test]
    fn a_books_instructions_go_with_its_translations_only() {
        let mut app = reading_app();
        app.translation.instructions_saved = "Formal.".into();
        let key = app.book_instructions_key().unwrap();
        // Another book's, arriving late, are ignored.
        let _ = app.update_translation(TranslationMessage::BookInstructionsLoaded(
            "translation.book_instructions:local\tother".into(),
            "Casual.".into(),
        ));
        assert_eq!(app.translation_instructions(), "Formal.");
        let _ = app.update_translation(TranslationMessage::BookInstructionsLoaded(
            key,
            "Keep -san.".into(),
        ));
        assert_eq!(
            app.translation_instructions(),
            "Formal.\nFor this book in particular:\nKeep -san."
        );
        // Opening another book drops them until its own arrive.
        app.viewed_book = None;
        assert_eq!(app.translation_instructions(), "Formal.");
    }

    #[test]
    fn saving_the_glossary_editor_keeps_unsaved_text_until_saved() {
        let mut app = reading_app();
        let key = (
            "local".to_string(),
            "book".to_string(),
            app.translation.target.clone(),
        );
        let stored = translate::parse_glossary("林雷 = Linley");
        let _ = app.update_translation(TranslationMessage::GlossaryLoaded(
            key.clone(),
            stored.clone(),
        ));
        assert_eq!(app.translation.glossary.text().trim(), "林雷 = Linley");
        app.translation.glossary = text_editor::Content::with_text("林雷 = Lin Lei");
        app.translation.glossary_dirty = true;
        // A fill finishing in the background doesn't wipe what's being typed.
        let _ = app.update_translation(TranslationMessage::GlossaryLoaded(key, stored));
        assert_eq!(app.translation.glossary.text().trim(), "林雷 = Lin Lei");
    }

    #[test]
    fn glossary_seeds_and_saves_as_clean_lines() {
        let mut app = reading_app();
        app.translation.glossary = text_editor::Content::with_text("林雷=Linley\n\n# note");
        assert_eq!(
            app.glossary_entries(),
            [GlossaryEntry {
                term: "林雷".into(),
                translation: "Linley".into(),
                ..Default::default()
            }]
        );
    }

    #[test]
    fn old_translations_are_told_apart_from_ones_with_context() {
        assert!(!has_context("qwen2.5-3b-instruct"));
        assert!(!has_context("nllb-600m"));
        let id = format!("{PIPELINE_V1}nllb-600m+openai:gpt-5");
        assert!(has_context(&id));
        assert_eq!(engine_label(&id), "NLLB 600M + openai:gpt-5");
        assert_eq!(engine_label("qwen2.5-3b-instruct"), "qwen2.5-3b-instruct");
        let direct = format!("{PIPELINE_V1}{DIRECT}+cloudflare:@cf/google/gemma-4-26b-a4b-it");
        assert!(has_context(&direct));
        assert_eq!(
            engine_label(&direct),
            "cloudflare:@cf/google/gemma-4-26b-a4b-it"
        );
    }

    #[test]
    fn retranslating_without_an_assistant_keeps_the_old_translation() {
        let mut app = reading_app();
        app.ai.backend = AiBackend::Cloud;
        let old = ChapterTranslation {
            blocks: vec![
                Some("Chapter One".into()),
                None,
                Some("Linley raised it.".into()),
            ],
            engine_id: "qwen".into(),
        };
        let _ = app.update_translation(TranslationMessage::Loaded(key(), Some(old)));
        let _ = app.update_translation(TranslationMessage::Retranslate);
        assert_eq!(app.translated_block(2), Some("Linley raised it."));
        let error = app.translation.error.clone().unwrap_or_default();
        assert!(error.starts_with("Cloud translation: "), "{error}");
    }

    #[test]
    fn a_cloud_assistant_translates_without_a_draft_model() {
        let mut app = reading_app();
        app.ai.backend = AiBackend::Cloud;
        app.ai.cloud.preset_id = book_core::ai::cloud::PRESETS
            .iter()
            .find(|p| p.base_url.is_empty())
            .unwrap()
            .id
            .to_string();
        app.ai.cloud.custom_base_url = "http://127.0.0.1:9/v1".into();
        app.ai.cloud.model = "some-model".into();
        // Whether or not an NLLB model is downloaded here, a cloud assistant doesn't need one.
        assert_eq!(app.translation_blocker(), None);
    }

    #[test]
    fn entries_the_assistant_added_wait_to_be_checked_unless_the_reader_is_editing() {
        let mut app = reading_app();
        let added = |term: &str, translation: &str| GlossaryEntry {
            term: term.into(),
            translation: translation.into(),
            unchecked: true,
            context: format!("A line with {term}."),
            ..GlossaryEntry::default()
        };
        app.translation.glossary_stored = vec![
            added("od", "الأود"),
            // Removed by the reader: nothing to check.
            GlossaryEntry {
                term: "slum".into(),
                edited: true,
                unchecked: true,
                ..GlossaryEntry::default()
            },
            GlossaryEntry {
                term: "Felt".into(),
                translation: "فيلت".into(),
                ..GlossaryEntry::default()
            },
        ];
        let terms: Vec<&str> = app
            .unchecked_glossary()
            .iter()
            .map(|e| e.term.as_str())
            .collect();
        assert_eq!(terms, ["od"]);
        assert!(app.render_unchecked_glossary().is_some());

        app.translation.glossary_dirty = true;
        assert!(app.render_unchecked_glossary().is_none());

        app.translation.glossary_dirty = false;
        app.translation.glossary_stored[0].unchecked = false;
        assert!(app.render_unchecked_glossary().is_none());
    }

    #[test]
    fn the_on_device_assistant_drafts_first_only_with_nllb_built_in() {
        let mut app = reading_app();
        app.ai.backend = AiBackend::Local;
        assert_eq!(app.drafts_first(), nllb::BUILT_IN);
        app.ai.backend = AiBackend::Cloud;
        assert!(!app.drafts_first());
    }

    /// The whole pipeline on the real models: the reading assistant reads the chapter, fills
    /// the glossary, and polishes NLLB's drafts. Needs the default assistant model and an NLLB
    /// model downloaded; run with `--ignored --nocapture`.
    #[cfg(feature = "local-mt")]
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_pipeline_translates_a_chapter() {
        let path = "pipeline-live-test.db";
        let db = temp_db(path).await;
        let llm_path = book_core::ai::model_path(&book_core::ai::MODELS[0]);
        let llm = tokio::task::spawn_blocking(move || {
            book_core::ai::local::LocalLlm::load(&llm_path, true)
        })
        .await
        .unwrap()
        .unwrap();
        let paragraphs: Vec<(usize, String)> = [
            "林雷走进房间，德林看着他说：“你来了。”",
            "林雷点点头，把剑递给了德林。",
            "德林笑了，他告诉林雷明天再来。",
        ]
        .iter()
        .enumerate()
        .map(|(i, t)| (i, t.to_string()))
        .collect();
        let mut chapter_key = key();
        chapter_key.3 = "fr".to_string();
        let job = TranslationJob {
            engine: Engine::Local(Arc::new(llm)),
            size: BatchSize::LOCAL,
            learn_terms: false,
            checks: true,
            instructions: String::new(),
            drafter: Some(Drafter {
                engine: Arc::new(nllb::NllbEngine::new()),
                model: draft_model(nllb::MODELS).expect("an NLLB model"),
            }),
            db: Some(db.clone()),
            from: Some("zh".into()),
            key: chapter_key.clone(),
            translation: ChapterTranslation::new(3, "pipeline:test"),
            paragraphs: paragraphs.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            chapter_title: "第一章".into(),
            chapter_text: paragraphs
                .iter()
                .map(|(_, t)| t.as_str())
                .collect::<Vec<_>>()
                .join("\n\n"),
            notes_model_id: "test".into(),
            story: StoryContext::default(),
            glossary: Vec::new(),
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let result = job.run(tx).await;
        while let Ok(message) = rx.try_recv() {
            match message {
                TranslationMessage::Stage(_, stage) => eprintln!("stage: {stage:?}"),
                TranslationMessage::NotesSaved { notes, .. } => {
                    eprintln!("notes: {notes:?}")
                }
                TranslationMessage::Drafted(_, d) => eprintln!("drafts: {d:?}"),
                TranslationMessage::Progress(_, d) => eprintln!("polished: {d:?}"),
                _ => {}
            }
        }
        let glossary = db.get_glossary("local", "book", "fr").await.unwrap();
        eprintln!("glossary: {}", translate::format_glossary(&glossary));
        let glossary = glossary.clone();
        let stored = db
            .get_translation("local", "book", "c1", "fr")
            .await
            .unwrap()
            .unwrap();
        drop(db);
        let _ = std::fs::remove_file(path);
        eprintln!("result: {result:?}");
        // A paragraph the small model didn't polish usably keeps its draft and is reported.
        if let Err(e) = &result {
            assert!(e.contains("couldn't be polished"), "{e}");
        }
        assert_eq!(stored.done_count(), 3, "{stored:?}");
        assert!(glossary.iter().all(|e| !e.translation.contains('=')));
    }

    /// The cloud path on a real Workers AI model: the assistant reads the chapter, fills the
    /// glossary and translates directly, with no draft. Needs `CF_ACCOUNT_ID` and `CF_API_TOKEN`;
    /// run with `--ignored --nocapture`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_cloud_translates_a_chapter_directly() {
        let account = std::env::var("CF_ACCOUNT_ID").expect("CF_ACCOUNT_ID");
        let config = book_core::ai::cloud::CloudConfig {
            base_url: format!("https://api.cloudflare.com/client/v4/accounts/{account}/ai/v1"),
            model: "@cf/google/gemma-4-26b-a4b-it".into(),
            api_key: Some(std::env::var("CF_API_TOKEN").expect("CF_API_TOKEN")),
        };
        let path = "cloud-live-test.db";
        let db = temp_db(path).await;
        let paragraphs: Vec<(usize, String)> = [
            "Felt fixed on the bag with her eyes like a curious cat, as Rom wordlessly \
             reprimanded her. Elsa placed her white fingers on top of the bag.",
            "“I didn’t say anything. If you want to celebrate, then celebrate. As long as I get \
             my money, I’m happy,” said Felt.",
            "Rom took his giant callused hand and roughly patted Subaru on the head.",
        ]
        .iter()
        .enumerate()
        .map(|(i, t)| (i, t.to_string()))
        .collect();
        let mut chapter_key = key();
        chapter_key.3 = "ar".to_string();
        let job = TranslationJob {
            engine: Engine::Cloud(config),
            size: BatchSize::CLOUD,
            learn_terms: true,
            checks: true,
            instructions: String::new(),
            drafter: None,
            db: Some(db.clone()),
            from: Some("en".into()),
            key: chapter_key,
            translation: ChapterTranslation::new(3, "pipeline:test"),
            paragraphs: paragraphs.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            chapter_title: "Chapter 2".into(),
            chapter_text: paragraphs
                .iter()
                .map(|(_, t)| t.as_str())
                .collect::<Vec<_>>()
                .join("\n\n"),
            notes_model_id: "test".into(),
            story: StoryContext::default(),
            glossary: Vec::new(),
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let result = job.run(tx).await;
        let mut drafted = false;
        while let Ok(message) = rx.try_recv() {
            match message {
                TranslationMessage::NotesSaved { notes, .. } => eprintln!("notes: {notes:?}"),
                TranslationMessage::Drafted(..) => drafted = true,
                TranslationMessage::Progress(_, done) => eprintln!("translated: {done:?}"),
                _ => {}
            }
        }
        let glossary = db.get_glossary("local", "book", "ar").await.unwrap();
        eprintln!("glossary: {}", translate::format_glossary(&glossary));
        let stored = db
            .get_translation("local", "book", "c1", "ar")
            .await
            .unwrap()
            .unwrap();
        drop(db);
        let _ = std::fs::remove_file(path);
        result.unwrap();
        assert!(!drafted, "a cloud assistant translates without drafts");
        assert_eq!(stored.done_count(), 3, "{stored:?}");
        for text in stored.blocks.iter().flatten() {
            assert!(!text.contains("(she)") && !text.contains("(he)"), "{text}");
        }
    }
}
