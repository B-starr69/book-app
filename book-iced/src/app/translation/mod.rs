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
use iced::widget::text_editor;
use iced::{Alignment, Element, Length, Task};
use tokio::sync::mpsc::UnboundedSender;

use crate::helpers::{bold_text, space_fill_x};
use crate::html_parser::ReaderBlock;
use crate::icons::{Icon, icon, icon_label};
use crate::theme;

mod job;

mod view;

pub(super) use job::draft_model;
use job::{Drafter, TranslationJob, run_job};
pub(super) use view::choice_button;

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

#[cfg(test)]
mod tests;
