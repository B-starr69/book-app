//! Reader translation: translates the open chapter with the reading
//! assistant's engine (on-device or cloud) or an offline NLLB model, shows it
//! in place of or beside the original, and caches it per chapter and language.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use book_core::nllb::{self, NllbModel};
use book_core::translate::{self, BatchSize, ChapterTranslation, GlossaryEntry};
use book_core::tts::{LANGUAGES, detect_language, format_size, language_name};
use iced::widget::{
    button, column, container, pick_list, progress_bar, row, text, text_editor, toggler,
};
use iced::{Alignment, Element, Length, Task};
use tokio::sync::mpsc::UnboundedSender;

use crate::helpers::{bold_text, space_fill_x};
use crate::html_parser::ReaderBlock;
use crate::theme;

use super::ai::{AiBackend, Engine, generate_text};
use super::listing::{primary_button, secondary_button};
use super::tts::tts_block_text;
use super::{Message, MyApp};

const SETTING_TARGET: &str = "translation.target";
const SETTING_MODE: &str = "translation.mode";
const SETTING_AUTO_BOOKS: &str = "translation.auto_books";
const SETTING_TRANSLATOR: &str = "translation.engine";
const GLOSSARY_PREFIX: &str = "translation.glossary:";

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

/// What translates: the reading assistant's LLM, or a dedicated NLLB model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Translator {
    #[default]
    Assistant,
    Nllb(&'static NllbModel),
}

impl Translator {
    fn setting(self) -> &'static str {
        match self {
            Translator::Assistant => "assistant",
            Translator::Nllb(model) => model.id,
        }
    }

    fn from_setting(value: &str) -> Option<Self> {
        match value {
            "assistant" => Some(Translator::Assistant),
            id if cfg!(feature = "local-mt") => nllb::model(id).map(Translator::Nllb),
            _ => None,
        }
    }

    /// The translators this build offers.
    fn all() -> Vec<Translator> {
        let mut all = vec![Translator::Assistant];
        if cfg!(feature = "local-mt") {
            all.extend(nllb::MODELS.iter().map(Translator::Nllb));
        }
        all
    }

    fn label(self) -> &'static str {
        match self {
            Translator::Assistant => "Reading assistant",
            Translator::Nllb(model) => model.name,
        }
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
    pub translator: Translator,
    pub nllb_download: Option<NllbDownload>,
    #[cfg(feature = "local-mt")]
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
        translator: Option<String>,
    },
    TogglePanel,
    ClosePanel,
    SetTarget(TargetLanguage),
    SetMode(ShowMode),
    Translate,
    Stop,
    Retranslate,
    Loaded(ChapterKey, Option<ChapterTranslation>),
    Progress(ChapterKey, Vec<(usize, String)>),
    Finished(ChapterKey, Result<(), String>),
    SetAuto(bool),
    GlossaryLoaded((String, String, String), Vec<GlossaryEntry>),
    EditGlossary(text_editor::Action),
    SaveGlossary,
    GlossarySaved,
    FillGlossary,
    GlossaryFilled((String, String, String), Result<usize, String>),
    SetTranslator(Translator),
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
                    translator: get(SETTING_TRANSLATOR).await,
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
        let (key, translation) = self.translation.current.as_ref()?;
        if Some(key) != self.chapter_key().as_ref() {
            return None;
        }
        translation.blocks.get(index)?.as_deref()
    }

    pub(super) fn showing_translation(&self) -> bool {
        self.translation.mode != ShowMode::Original
            && self
                .translation
                .current
                .as_ref()
                .is_some_and(|(_, t)| t.done_count() > 0)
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
        self.translation.error = None;
        self.translation.source_language = self.chapter_source_language();
        Task::batch([self.load_cached_translation(), self.load_glossary()])
    }

    /// Stops translating when the reader closes.
    pub(super) fn translation_on_reader_close(&mut self) {
        if let Some(job) = self.translation.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
        }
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
        let update = translate::glossary_update(
            &self.known_characters(),
            &self.translation.glossary_stored,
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

    /// What translates this chapter, and the id stored with its translation.
    fn translation_backend(&mut self) -> Result<(Backend, String), Task<Message>> {
        match self.translation.translator {
            Translator::Assistant => {
                let engine = self.translation_engine(AfterEngine::Translate)?;
                let size = match self.ai.backend {
                    AiBackend::Local => BatchSize::Local,
                    AiBackend::Cloud => BatchSize::Cloud,
                };
                let backend = Backend::Llm {
                    engine,
                    size,
                    glossary: self.glossary_entries(),
                };
                Ok((backend, self.engine_id()))
            }
            Translator::Nllb(model) => {
                if !nllb::is_downloaded(model) {
                    self.translation.error = Some(format!(
                        "Download {} first ({}), or pick the reading assistant.",
                        model.name,
                        format_size(model.size_bytes())
                    ));
                    return Err(Task::none());
                }
                #[cfg(feature = "local-mt")]
                {
                    let backend = Backend::Nllb {
                        engine: self.translation.nllb.clone(),
                        model,
                        glossary: self.glossary_entries(),
                    };
                    Ok((backend, model.engine_id()))
                }
                #[cfg(not(feature = "local-mt"))]
                {
                    self.translation.error =
                        Some("This build can't run NLLB; pick the reading assistant.".into());
                    Err(Task::none())
                }
            }
        }
    }

    fn start_translation(&mut self) -> Task<Message> {
        let Some(key) = self.chapter_key() else {
            return Task::none();
        };
        if self.translation.job.as_ref().is_some_and(|j| j.key == key) {
            return Task::none();
        }
        let (backend, engine_id) = match self.translation_backend() {
            Ok(backend) => backend,
            Err(task) => return task,
        };
        let Some((_, blocks)) = &self.active_chapter else {
            return Task::none();
        };
        let translation = match &self.translation.current {
            Some((k, t)) if *k == key && t.blocks.len() == blocks.len() => t.clone(),
            _ => ChapterTranslation::new(blocks.len(), &engine_id),
        };
        let paragraphs: Vec<(usize, String)> = blocks
            .iter()
            .enumerate()
            .filter(|(i, _)| translation.blocks[*i].is_none())
            .map(|(i, block)| (i, tts_block_text(block)))
            .filter(|(_, text)| !text.is_empty())
            .collect();
        self.translation.current = Some((key.clone(), translation.clone()));
        if self.translation.mode == ShowMode::Original {
            self.translation.mode = ShowMode::Translated;
        }
        if paragraphs.is_empty() {
            return Task::none();
        }

        let cancel = Arc::new(AtomicBool::new(false));
        self.translation.job = Some(Job {
            key: key.clone(),
            cancel: cancel.clone(),
        });
        self.translation.error = None;
        let job = TranslationJob {
            backend,
            db: self.database.clone(),
            from: self.translation.source_language.clone(),
            key: key.clone(),
            translation,
            paragraphs,
            cancel,
        };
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

    pub(super) fn update_translation(&mut self, message: TranslationMessage) -> Task<Message> {
        match message {
            TranslationMessage::SettingsLoaded {
                target,
                mode,
                auto_books,
                translator,
            } => {
                if let Some(translator) = translator.as_deref().and_then(Translator::from_setting) {
                    self.translation.translator = translator;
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
            TranslationMessage::TogglePanel => {
                self.translation.show_panel = !self.translation.show_panel;
                if self.translation.show_panel {
                    self.show_tts_panel = false;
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
                self.translation.waiting_for_engine = None;
                Task::none()
            }
            TranslationMessage::Retranslate => {
                if let Some(job) = self.translation.job.take() {
                    job.cancel.store(true, Ordering::Relaxed);
                }
                self.translation.current = None;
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
                if self.book_is_auto() && !complete {
                    return self.start_translation();
                }
                Task::none()
            }
            TranslationMessage::Progress(key, done) => {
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
            TranslationMessage::Finished(key, result) => {
                if self.translation.job.as_ref().is_some_and(|j| j.key == key) {
                    self.translation.job = None;
                }
                if let Err(e) = result
                    && !e.contains(&book_core::ai::Cancelled.to_string())
                    && Some(&key) == self.chapter_key().as_ref()
                {
                    self.translation.error = Some(e);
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
            TranslationMessage::GlossaryFilled(key, result) => {
                self.translation.glossary_filling = false;
                self.translation.glossary_status = Some(match result {
                    Ok(0) => "No names could be added this time.".to_string(),
                    Ok(1) => "Added or updated 1 name.".to_string(),
                    Ok(n) => format!("Added or updated {n} names."),
                    Err(e) => e,
                });
                if self.translation.glossary_book.as_ref() == Some(&key) {
                    self.translation.glossary_book = None;
                    return self.load_glossary();
                }
                Task::none()
            }
            TranslationMessage::SetTranslator(translator) => {
                self.translation.translator = translator;
                self.translation.error = None;
                self.save_setting(SETTING_TRANSLATOR, translator.setting().to_string())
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
                if self.translation.translator == Translator::Nllb(model)
                    && let Some(job) = self.translation.job.take()
                {
                    job.cancel.store(true, Ordering::Relaxed);
                }
                #[cfg(feature = "local-mt")]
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
                format!("🌐 {done}/{total}")
            }
            None => "🌐 Translate".to_string(),
        };
        button(bold_text(label).size(12).color(theme::TEXT_SLATE_50))
            .on_press(Message::Translation(TranslationMessage::TogglePanel))
            .padding([8, 12])
            .style(move |_, status| button::Style {
                background: Some(iced::Background::Color(if active {
                    theme::ACCENT_INDIGO_600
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
            bold_text("🌐 Translation")
                .size(14)
                .color(theme::TEXT_SLATE_50),
            space_fill_x(),
            button(bold_text("✕").size(13).color(theme::TEXT_SLATE_400))
                .on_press(Message::Translation(TranslationMessage::ClosePanel))
                .padding([4, 8])
                .style(|_, _| button::Style::default()),
        ]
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

        let translators = Translator::all()
            .into_iter()
            .fold(row![].spacing(6), |r, t| {
                r.push(choice_button(
                    t.label(),
                    state.translator == t,
                    Message::Translation(TranslationMessage::SetTranslator(t)),
                ))
            });
        let translator_row = column![
            text("Translate with").size(12).color(theme::TEXT_SLATE_400),
            translators,
        ]
        .spacing(4);

        let (done, total) = self.translation_progress();
        let status: Element<'_, Message> = if state.waiting_for_engine.is_some() {
            text("Loading the on-device model…")
                .size(12)
                .color(theme::TEXT_SLATE_400)
                .into()
        } else if state.job.is_some() {
            row![
                text(format!("Translating… {done} of {total} paragraphs"))
                    .size(12)
                    .color(theme::ACCENT_INDIGO_400),
                space_fill_x(),
                secondary_button("Stop", Message::Translation(TranslationMessage::Stop)),
            ]
            .align_y(Alignment::Center)
            .into()
        } else if total > 0 && done >= total {
            let engine = state
                .current
                .as_ref()
                .map(|(_, t)| t.engine_id.clone())
                .unwrap_or_default();
            row![
                text(format!("✓ Translated ({engine})"))
                    .size(12)
                    .color(theme::TEXT_SLATE_400),
                space_fill_x(),
                secondary_button(
                    "Translate again",
                    Message::Translation(TranslationMessage::Retranslate)
                ),
            ]
            .align_y(Alignment::Center)
            .into()
        } else {
            let label = if done > 0 {
                format!("Continue ({done} of {total} done)")
            } else {
                "Translate chapter".to_string()
            };
            primary_button_owned(label, Message::Translation(TranslationMessage::Translate))
        };

        let same_language = state.source_language.as_deref() == Some(state.target.as_str());
        let engine_note = match (state.translator, self.ai.backend) {
            (Translator::Nllb(model), _) => format!(
                "Translates offline with {}, keeping the glossary's names.",
                model.name
            ),
            (Translator::Assistant, AiBackend::Local) => format!(
                "Uses the reading assistant's on-device model ({}). Change it in Settings.",
                self.ai.model().name
            ),
            (Translator::Assistant, AiBackend::Cloud) => format!(
                "Uses the reading assistant's cloud model ({}). Change it in Settings.",
                self.ai.cloud.model
            ),
        };

        let auto = toggler(self.book_is_auto())
            .label("Translate this book automatically")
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

        let mut body = column![header, target_row, translator_row].spacing(10);
        if let Translator::Nllb(model) = state.translator {
            body = body.push(self.render_nllb_model(model));
        }
        body = body.push(modes).push(status);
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
            glossary_editor,
            glossary_actions,
        ]
        .spacing(4);
        if let Some(status) = &state.glossary_status {
            glossary = glossary.push(text(status).size(11).color(theme::TEXT_SLATE_400));
        }
        body = body.push(glossary);
        body = body.push(text(engine_note).size(11).color(theme::TEXT_SLATE_500));

        let card = container(body)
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

    /// The chosen NLLB model: download it, follow the download, or delete it.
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
            Some(d) => text(format!("Downloading {}…", d.model.name))
                .size(12)
                .color(theme::TEXT_SLATE_400)
                .into(),
            None if nllb::is_downloaded(model) => row![
                text(format!("✓ Downloaded ({size})"))
                    .size(12)
                    .color(theme::TEXT_SLATE_400),
                space_fill_x(),
                secondary_button(
                    "Delete",
                    Message::Translation(TranslationMessage::DeleteNllb(model))
                ),
            ]
            .align_y(Alignment::Center)
            .into(),
            None => primary_button_owned(
                format!("Download {} ({size})", model.name),
                Message::Translation(TranslationMessage::DownloadNllb(model)),
            ),
        };
        column![
            text(model.description)
                .size(11)
                .color(theme::TEXT_SLATE_400),
            action,
            text(nllb::LICENSE_NOTE)
                .size(10)
                .color(theme::TEXT_SLATE_500),
        ]
        .spacing(6)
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
        let (size, font) = match block {
            ReaderBlock::Heading(_, level) => (
                size + if *level <= 2 { 6.0 } else { 2.0 },
                iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..Default::default()
                },
            ),
            _ => (size, iced::Font::default()),
        };
        let translated_text = text(translated).size(size).color(color).font(font);
        if self.translation.mode != ShowMode::Bilingual {
            return translated_text.into();
        }
        column![
            translated_text,
            text(tts_block_text(block))
                .size(size - 3.0)
                .color(theme::TEXT_SLATE_500)
                .font(font),
        ]
        .spacing(4)
        .into()
    }
}

/// A small toggle-style button for one of several choices.
fn choice_button(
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

/// What a translation job runs on.
enum Backend {
    Llm {
        engine: Engine,
        size: BatchSize,
        glossary: Vec<GlossaryEntry>,
    },
    #[cfg(feature = "local-mt")]
    Nllb {
        engine: Arc<nllb::NllbEngine>,
        model: &'static NllbModel,
        glossary: Vec<GlossaryEntry>,
    },
}

/// Paragraphs NLLB translates between progress updates.
#[cfg(feature = "local-mt")]
const NLLB_BATCH: usize = 6;

/// One chapter's translation, run off the UI thread.
struct TranslationJob {
    backend: Backend,
    db: Option<Arc<book_core::Database>>,
    from: Option<String>,
    key: ChapterKey,
    translation: ChapterTranslation,
    paragraphs: Vec<(usize, String)>,
    cancel: Arc<AtomicBool>,
}

impl TranslationJob {
    /// Translates batch by batch, saving and reporting after each. Paragraphs a
    /// batch reply skipped or left untranslated are retried on their own, then
    /// through English; any still failing are left for later and reported.
    async fn run(self, tx: UnboundedSender<TranslationMessage>) -> Result<(), String> {
        match &self.backend {
            Backend::Llm { size, .. } => {
                let size = *size;
                self.run_llm(size, tx).await
            }
            #[cfg(feature = "local-mt")]
            Backend::Nllb { engine, model, .. } => {
                let (engine, model) = (engine.clone(), *model);
                self.run_nllb(engine, model, tx).await
            }
        }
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

    /// NLLB needs the source language: the chapter's, else detected per batch.
    #[cfg(feature = "local-mt")]
    async fn run_nllb(
        mut self,
        engine: Arc<nllb::NllbEngine>,
        model: &'static NllbModel,
        tx: UnboundedSender<TranslationMessage>,
    ) -> Result<(), String> {
        let to = self.key.3.clone();
        let paragraphs = std::mem::take(&mut self.paragraphs);
        for batch in paragraphs.chunks(NLLB_BATCH) {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(book_core::ai::Cancelled.to_string());
            }
            let texts: Vec<String> = batch.iter().map(|(_, text)| text.clone()).collect();
            let from = self
                .from
                .clone()
                .or_else(|| detect_language(&texts.join(" ")).map(str::to_string))
                .unwrap_or_else(|| "en".to_string());
            let glossary = match &self.backend {
                Backend::Nllb { glossary, .. } => glossary.clone(),
                _ => Vec::new(),
            };
            let (engine, cancel, to) = (engine.clone(), self.cancel.clone(), to.clone());
            let translated = tokio::task::spawn_blocking(move || {
                engine
                    .translate(model, &texts, &glossary, &from, &to, &cancel)
                    .map_err(|e| format!("{e:#}"))
            })
            .await
            .map_err(|e| e.to_string())??;
            // Names NLLB changed anyway are for the cleanup pass, once there is one.
            let done = batch
                .iter()
                .map(|(index, _)| *index)
                .zip(translated.into_iter().map(|p| p.text))
                .filter(|(_, text)| !text.is_empty())
                .collect();
            self.record(done, &tx).await?;
        }
        Ok(())
    }

    async fn run_llm(
        mut self,
        size: BatchSize,
        tx: UnboundedSender<TranslationMessage>,
    ) -> Result<(), String> {
        let to = self.key.3.clone();
        let mut failed = 0;
        for batch in translate::batches(&self.paragraphs, size) {
            let mut done = self.translate(&batch, self.from.as_deref(), &to).await?;
            let missed: Vec<(usize, String)> = batch
                .iter()
                .filter(|(i, _)| !done.contains_key(i))
                .cloned()
                .collect();
            for paragraph in missed {
                match self.translate_alone(&paragraph, &to).await? {
                    Some(text) => {
                        done.insert(paragraph.0, text);
                    }
                    None => failed += 1,
                }
            }
            self.record(done.into_iter().collect(), &tx).await?;
        }
        if failed > 0 {
            return Err(format!(
                "{failed} paragraph{} couldn't be translated into {} by this model; they're \
                 shown in the original. A larger or cloud model handles this language pair better.",
                if failed == 1 { "" } else { "s" },
                language_name(&to),
            ));
        }
        Ok(())
    }

    /// One paragraph on its own, then via English if that fails.
    async fn translate_alone(
        &self,
        paragraph: &(usize, String),
        to: &str,
    ) -> Result<Option<String>, String> {
        let single = std::slice::from_ref(paragraph);
        let index = paragraph.0;
        if let Some(text) = self
            .translate(single, self.from.as_deref(), to)
            .await?
            .remove(&index)
        {
            return Ok(Some(text));
        }
        if to == "en" || self.from.as_deref() == Some("en") {
            return Ok(None);
        }
        let Some(english) = self
            .translate(single, self.from.as_deref(), "en")
            .await?
            .remove(&index)
        else {
            return Ok(None);
        };
        let via_english = [(index, english)];
        Ok(self
            .translate(&via_english, Some("en"), to)
            .await?
            .remove(&index))
    }

    /// Translations from one request, keeping only paragraphs that really
    /// came back in the target language.
    async fn translate(
        &self,
        batch: &[(usize, String)],
        from: Option<&str>,
        to: &str,
    ) -> Result<HashMap<usize, String>, String> {
        // Only an LLM job gets here; the pattern is irrefutable without NLLB.
        #[allow(irrefutable_let_patterns)]
        let Backend::Llm {
            engine, glossary, ..
        } = &self.backend
        else {
            return Ok(HashMap::new());
        };
        let prompt = translate::translation_prompt(batch, from, to, glossary);
        let reply = generate_text(engine.clone(), prompt, self.cancel.clone()).await?;
        let mut parsed = translate::parse_translation(&reply, batch);
        parsed.retain(|index, text| {
            batch
                .iter()
                .find(|(i, _)| i == index)
                .is_some_and(|(_, original)| translate::looks_translated(original, text, to))
        });
        Ok(parsed)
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
    fn nllb_needs_its_model_and_keeps_the_choice_in_settings() {
        let mut app = reading_app();
        let model = NllbModel {
            id: "nllb-test",
            name: "NLLB Test",
            files: &[("model.bin", 1)],
            ..nllb::MODELS[0].clone()
        };
        let model: &'static NllbModel = Box::leak(Box::new(model));
        let _ = app.update_translation(TranslationMessage::SetTranslator(Translator::Nllb(model)));
        let _ = app.update_translation(TranslationMessage::Translate);
        assert!(app.translation.job.is_none());
        let error = app.translation.error.clone().unwrap_or_default();
        assert!(error.starts_with("Download NLLB Test first"), "{error}");

        assert_eq!(
            Translator::from_setting("assistant"),
            Some(Translator::Assistant)
        );
        assert_eq!(Translator::from_setting("nope"), None);
        if cfg!(feature = "local-mt") {
            let first = Translator::Nllb(&nllb::MODELS[0]);
            assert_eq!(Translator::from_setting(first.setting()), Some(first));
            assert!(Translator::all().contains(&first));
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
        let update = translate::glossary_update(&characters, &[], "en");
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
}
