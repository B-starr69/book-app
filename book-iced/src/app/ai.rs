//! Reading assistant: chapter summaries, story recap, characters and Q&A, generated
//! on-device or by a cloud provider. Results are stored per book so each chapter is
//! only processed once.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use book_core::SourceWithConfig;
use book_core::ai::cloud::{self, CloudConfig, CloudPreset};
use book_core::ai::local::LocalLlm;
use book_core::ai::prompts::{self, ChapterNotes, ChapterNotesEntry};
use book_core::ai::{self, ModelInfo};
use book_core::database::{BookNote, Database, EarlierVolumes};
use book_core::models::{Book, Chapter};
use book_core::secrets;
use iced::futures::SinkExt;
use iced::widget::{
    button, column, container, pick_list, progress_bar, row, scrollable, text, text_input, toggler,
};
use iced::{Alignment, Element, Length, Task};
use tokio::sync::mpsc::UnboundedSender;

use crate::helpers::{bold_text, space_fill_x, space_y};
use crate::html_parser::{ReaderBlock, ReaderSpan};
use crate::icons::{Icon, icon, icon_label};
use crate::theme;

use super::tts::tts_block_text;
use super::{Message, MyApp};

const SETTING_MODEL: &str = "ai.model";
const SETTING_GPU: &str = "ai.use_gpu";
const SETTING_BACKEND: &str = "ai.backend";
const SETTING_PRESET: &str = "ai.cloud.preset";
const SETTING_BASE_URL: &str = "ai.cloud.base_url";
const SETTING_CLOUD_MODEL: &str = "ai.cloud.model";
const SETTING_SPEECH_MODEL: &str = "ai.cloud.speech_model";
const KIND_STORY: &str = "story";
const KIND_CHARACTERS: &str = "characters";
/// Prefix of per-character profile notes, followed by the normalized name.
const KIND_PROFILE_PREFIX: &str = "character:";

/// `(source_id, book_id)`
type BookKey = (String, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiView {
    Chapter,
    Story,
    Characters,
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiBackend {
    Local,
    Cloud,
}

/// What a job runs on.
#[derive(Clone)]
pub(super) enum Engine {
    Local(Arc<LocalLlm>),
    Cloud(CloudConfig),
}

/// Cloud provider settings. The API key itself lives in the OS keyring.
pub struct CloudState {
    pub preset_id: String,
    pub custom_base_url: String,
    pub model: String,
    /// Model for read-aloud (`/audio/speech`), separate from the chat model.
    pub speech_model: String,
    /// Key for the current preset, loaded from the keyring (or kept for this session only).
    api_key: Option<String>,
    pub key_input: String,
    /// "Saved in system keyring", or why the key couldn't be stored.
    pub key_note: Option<String>,
    pub models: Vec<String>,
    pub loading_models: bool,
    pub testing: bool,
    pub test_result: Option<Result<String, String>>,
}

impl Default for CloudState {
    fn default() -> Self {
        Self {
            preset_id: cloud::PRESETS[0].id.to_string(),
            custom_base_url: String::new(),
            model: String::new(),
            speech_model: String::new(),
            api_key: None,
            key_input: String::new(),
            key_note: None,
            models: Vec::new(),
            loading_models: false,
            testing: false,
            test_result: None,
        }
    }
}

impl CloudState {
    fn preset(&self) -> &'static CloudPreset {
        cloud::preset(&self.preset_id).unwrap_or(&cloud::PRESETS[0])
    }

    fn is_custom(&self) -> bool {
        self.preset().id == cloud::CUSTOM_PRESET_ID
    }

    /// Keyring account the key is stored under: one key per provider.
    fn key_account(&self) -> String {
        format!("ai.{}", self.preset().id)
    }

    pub(super) fn config(&self) -> CloudConfig {
        let base_url = if self.is_custom() {
            self.custom_base_url.trim().to_string()
        } else {
            self.preset().base_url.to_string()
        };
        CloudConfig {
            base_url,
            model: self.model.trim().to_string(),
            api_key: self.api_key.clone(),
        }
    }

    /// Endpoint for cloud read-aloud, once a provider (and key, if needed) is set up.
    pub(super) fn speech_config(&self) -> Option<CloudConfig> {
        let mut config = self.config();
        if config.base_url.is_empty() || (!self.is_custom() && self.api_key.is_none()) {
            return None;
        }
        config.model = self.speech_model.trim().to_string();
        Some(config)
    }

    /// Why the provider can't be used yet, if it can't.
    pub(super) fn missing(&self) -> Option<&'static str> {
        if self.is_custom() && self.custom_base_url.trim().is_empty() {
            Some("Enter the provider's base URL in Settings.")
        } else if !self.is_custom() && self.api_key.is_none() {
            Some("Add your API key in Settings.")
        } else if self.model.trim().is_empty() {
            Some("Pick a model in Settings.")
        } else {
            None
        }
    }
}

/// Settings read from the database at startup.
#[derive(Clone, Default)]
pub struct SavedSettings {
    model_id: Option<String>,
    use_gpu: Option<bool>,
    backend: Option<String>,
    preset: Option<String>,
    base_url: Option<String>,
    cloud_model: Option<String>,
    speech_model: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiJob {
    Chapter,
    Story,
    Characters,
    /// A profile of one character, shown in their card.
    Profile,
    Ask,
    CatchUp,
}

pub struct AiState {
    pub backend: AiBackend,
    pub cloud: CloudState,
    pub model_id: String,
    pub use_gpu: bool,
    pub engine: Option<Arc<LocalLlm>>,
    pub loading_engine: bool,
    /// Request to replay once the engine finishes loading.
    pending: Option<AiMessage>,
    /// `(downloaded, total)` bytes while a model download runs.
    pub download: Option<(u64, u64)>,
    /// The model being downloaded (not always the selected one).
    pub downloading: Option<&'static ModelInfo>,
    download_cancel: Arc<AtomicBool>,
    pub show_panel: bool,
    pub view: AiView,
    pub job: Option<AiJob>,
    cancel: Arc<AtomicBool>,
    /// Text streamed from the running job, or the last answer.
    pub output: String,
    pub status: Option<String>,
    pub error: Option<String>,
    pub question: String,
    /// Stored notes for `notes_book`, keyed by chapter id.
    notes_book: Option<BookKey>,
    notes: HashMap<String, ChapterNotes>,
    /// Chapters in `notes` made by an older version of the notes prompt, to be redone, and the
    /// version each one came from.
    outdated: HashMap<String, i64>,
    /// Characters the reader hid, kept out of every list, link and prompt.
    pub ignored: Vec<String>,
    /// The user stopped a job or one failed: no more starting work unasked until one succeeds.
    auto_paused: bool,
    story: Option<BookNote>,
    characters: Option<BookNote>,
    /// Written profiles, by normalized character name.
    profiles: HashMap<String, BookNote>,
    /// Notes from the series' earlier volumes, which are always safe to use.
    earlier_entries: Vec<ChapterNotesEntry>,
    /// Latest profile written in an earlier volume, by normalized character name.
    earlier_profiles: HashMap<String, BookNote>,
    /// This book follows other volumes, whether or not they have notes.
    has_earlier_volumes: bool,
    /// The character whose card is open, as named by `merge_characters`.
    pub open_character: Option<String>,
    /// Normalized name of the character whose profile is being written.
    writing_profile: Option<String>,
    /// Character links per reader block, kept here so scrolling doesn't re-scan the chapter.
    pub linked_blocks: Vec<Vec<LinkedSpan>>,
}

/// The notes a chapter translation starts from; see `MyApp::translation_context`.
#[derive(Debug, Clone, Default)]
pub struct StoryContext {
    pub entries_before: Vec<ChapterNotesEntry>,
    pub ignored: Vec<String>,
    pub recap: Option<String>,
}

/// A piece of paragraph text and the character it names, if any.
#[derive(Debug, Clone)]
pub struct LinkedSpan {
    pub span: ReaderSpan,
    pub character: Option<String>,
}

impl Default for AiState {
    fn default() -> Self {
        Self {
            backend: AiBackend::Local,
            cloud: CloudState::default(),
            model_id: ai::DEFAULT_MODEL_ID.to_string(),
            use_gpu: true,
            engine: None,
            loading_engine: false,
            pending: None,
            download: None,
            downloading: None,
            download_cancel: Arc::new(AtomicBool::new(false)),
            show_panel: false,
            view: AiView::Chapter,
            job: None,
            cancel: Arc::new(AtomicBool::new(false)),
            output: String::new(),
            status: None,
            error: None,
            question: String::new(),
            notes_book: None,
            notes: HashMap::new(),
            outdated: HashMap::new(),
            ignored: Vec::new(),
            auto_paused: false,
            story: None,
            characters: None,
            profiles: HashMap::new(),
            earlier_entries: Vec::new(),
            earlier_profiles: HashMap::new(),
            has_earlier_volumes: false,
            open_character: None,
            writing_profile: None,
            linked_blocks: Vec::new(),
        }
    }
}

impl AiState {
    pub(super) fn model(&self) -> &'static ModelInfo {
        ai::model_info(&self.model_id).unwrap_or(&ai::MODELS[0])
    }
}

/// Everything stored for one book, loaded when the panel opens.
#[derive(Clone)]
pub struct LoadedNotes {
    book: BookKey,
    notes: HashMap<String, ChapterNotes>,
    outdated: HashMap<String, i64>,
    ignored: Vec<String>,
    story: Option<BookNote>,
    characters: Option<BookNote>,
    profiles: Vec<BookNote>,
    earlier: EarlierVolumes,
}

#[derive(Clone)]
pub enum AiMessage {
    SettingsLoaded(Box<SavedSettings>),
    SetBackend(AiBackend),
    SelectPreset(CloudPreset),
    BaseUrlChanged(String),
    CloudModelChanged(String),
    SpeechModelChanged(String),
    KeyInputChanged(String),
    SaveKey,
    ForgetKey,
    KeyLoaded {
        account: String,
        result: Result<Option<String>, String>,
    },
    KeySaved {
        account: String,
        key: String,
        result: Result<(), String>,
    },
    FetchModels,
    ModelsFetched(Result<Vec<String>, String>),
    TestCloud,
    CloudTested(Result<String, String>),
    SelectModel(ModelInfo),
    SetGpu(bool),
    Download,
    DownloadModel(&'static ModelInfo),
    DeleteModel(&'static ModelInfo),
    CancelDownload,
    DownloadProgress(u64, u64),
    DownloadFinished(Result<(), String>),
    EngineLoaded(Result<Arc<LocalLlm>, String>),
    TogglePanel,
    ClosePanel,
    SelectView(AiView),
    NotesLoaded(Box<LoadedNotes>),
    SummarizeChapter,
    BuildStory,
    BuildCharacters,
    /// Re-reads every chapter so far, replacing their notes.
    RescanChapters,
    OpenCharacter(String),
    CloseCharacter,
    WriteProfile(String),
    /// "Not a character": hides them everywhere, and can be undone from the Characters tab.
    IgnoreCharacter(String),
    RestoreCharacter(String),
    QuestionChanged(String),
    Ask,
    CatchUp,
    Cancel,
    // Progress from a running job.
    Token(String),
    Status(String),
    ChapterNotesSaved {
        book: BookKey,
        chapter_id: String,
        notes: ChapterNotes,
    },
    BookNoteSaved(BookNote),
    JobFinished(Result<(), String>),
}

impl MyApp {
    /// Loads the saved model and GPU choices; called once the database is open.
    pub(super) fn load_ai_settings(&self) -> Task<Message> {
        let Some(db) = self.database.clone() else {
            return Task::none();
        };
        Task::perform(
            async move {
                let get = async |key| db.get_setting(key).await.ok().flatten();
                AiMessage::SettingsLoaded(Box::new(SavedSettings {
                    model_id: get(SETTING_MODEL).await,
                    use_gpu: get(SETTING_GPU).await.map(|v| v == "true"),
                    backend: get(SETTING_BACKEND).await,
                    preset: get(SETTING_PRESET).await,
                    base_url: get(SETTING_BASE_URL).await,
                    cloud_model: get(SETTING_CLOUD_MODEL).await,
                    speech_model: get(SETTING_SPEECH_MODEL).await,
                }))
            },
            Message::Ai,
        )
    }

    pub(super) fn update_ai(&mut self, message: AiMessage) -> Task<Message> {
        match message {
            AiMessage::SettingsLoaded(saved) => {
                let saved = *saved;
                if let Some(id) = saved.model_id.filter(|id| ai::model_info(id).is_some()) {
                    self.ai.model_id = id;
                }
                if let Some(use_gpu) = saved.use_gpu {
                    self.ai.use_gpu = use_gpu;
                }
                if saved.backend.as_deref() == Some("cloud") {
                    self.ai.backend = AiBackend::Cloud;
                }
                if let Some(preset) = saved.preset.filter(|p| cloud::preset(p).is_some()) {
                    self.ai.cloud.preset_id = preset;
                }
                self.ai.cloud.custom_base_url = saved.base_url.unwrap_or_default();
                self.ai.cloud.model = saved.cloud_model.unwrap_or_default();
                self.ai.cloud.speech_model = saved.speech_model.unwrap_or_default();
                self.load_cloud_key()
            }
            AiMessage::SetBackend(backend) => {
                self.ai.backend = backend;
                self.ai.error = None;
                let value = match backend {
                    AiBackend::Local => "local",
                    AiBackend::Cloud => "cloud",
                };
                self.save_setting(SETTING_BACKEND, value.to_string())
            }
            AiMessage::SelectPreset(preset) => {
                if preset.id == self.ai.cloud.preset_id {
                    return Task::none();
                }
                let cloud = &mut self.ai.cloud;
                cloud.preset_id = preset.id.to_string();
                cloud.api_key = None;
                cloud.key_note = None;
                cloud.models.clear();
                cloud.model.clear();
                cloud.speech_model.clear();
                cloud.test_result = None;
                Task::batch([
                    self.save_setting(SETTING_PRESET, preset.id.to_string()),
                    self.save_setting(SETTING_CLOUD_MODEL, String::new()),
                    self.save_setting(SETTING_SPEECH_MODEL, String::new()),
                    self.load_cloud_key(),
                ])
            }
            AiMessage::BaseUrlChanged(url) => {
                self.ai.cloud.custom_base_url = url.clone();
                self.ai.cloud.models.clear();
                self.save_setting(SETTING_BASE_URL, url)
            }
            AiMessage::CloudModelChanged(model) => {
                self.ai.cloud.model = model.clone();
                self.ai.cloud.test_result = None;
                self.save_setting(SETTING_CLOUD_MODEL, model)
            }
            AiMessage::SpeechModelChanged(model) => {
                self.ai.cloud.speech_model = model.clone();
                self.save_setting(SETTING_SPEECH_MODEL, model)
            }
            AiMessage::KeyInputChanged(key) => {
                self.ai.cloud.key_input = key;
                Task::none()
            }
            AiMessage::SaveKey => {
                let key = self.ai.cloud.key_input.trim().to_string();
                if key.is_empty() {
                    return Task::none();
                }
                let account = self.ai.cloud.key_account();
                Task::perform(
                    async move {
                        let (account_for_store, key_for_store) = (account.clone(), key.clone());
                        let result = tokio::task::spawn_blocking(move || {
                            secrets::set(&account_for_store, &key_for_store)
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                        AiMessage::KeySaved {
                            account,
                            key,
                            result,
                        }
                    },
                    Message::Ai,
                )
            }
            AiMessage::KeySaved {
                account,
                key,
                result,
            } => {
                if account != self.ai.cloud.key_account() {
                    return Task::none();
                }
                let cloud = &mut self.ai.cloud;
                cloud.key_input.clear();
                cloud.api_key = Some(key);
                cloud.key_note = Some(match result {
                    Ok(()) => "Saved in your system keyring.".into(),
                    Err(e) => format!(
                        "Couldn't use the system keyring ({e}). The key is kept for this session only."
                    ),
                });
                Task::done(Message::Ai(AiMessage::FetchModels))
            }
            AiMessage::ForgetKey => {
                let account = self.ai.cloud.key_account();
                let cloud = &mut self.ai.cloud;
                cloud.api_key = None;
                cloud.models.clear();
                cloud.key_note = Some("Key removed.".into());
                Task::perform(
                    async move {
                        let _ =
                            tokio::task::spawn_blocking(move || secrets::delete(&account)).await;
                    },
                    |_| Message::DatabaseUpdated,
                )
            }
            AiMessage::KeyLoaded { account, result } => {
                if account != self.ai.cloud.key_account() {
                    return Task::none();
                }
                match result {
                    Ok(key) => {
                        let found = key.is_some();
                        self.ai.cloud.api_key = key;
                        if found && self.ai.cloud.models.is_empty() {
                            return Task::done(Message::Ai(AiMessage::FetchModels));
                        }
                    }
                    Err(e) => {
                        self.ai.cloud.key_note = Some(format!(
                            "System keyring unavailable ({e}). Keys you enter are kept for this session only."
                        ));
                    }
                }
                Task::none()
            }
            AiMessage::FetchModels => {
                let config = self.ai.cloud.config();
                if config.base_url.is_empty() {
                    return Task::none();
                }
                self.ai.cloud.loading_models = true;
                Task::perform(
                    async move {
                        cloud::list_models(&config)
                            .await
                            .map_err(|e| format!("{e:#}"))
                    },
                    |result| Message::Ai(AiMessage::ModelsFetched(result)),
                )
            }
            AiMessage::ModelsFetched(result) => {
                self.ai.cloud.loading_models = false;
                match result {
                    Ok(models) => {
                        self.ai.cloud.models = models;
                        // Suggest a speech model when the provider offers one and none is set.
                        if self.ai.cloud.speech_model.is_empty()
                            && let Some(tts) = speech_models(&self.ai.cloud.models).next()
                        {
                            let tts = tts.clone();
                            self.ai.cloud.speech_model = tts.clone();
                            return self.save_setting(SETTING_SPEECH_MODEL, tts);
                        }
                    }
                    Err(e) => self.ai.cloud.test_result = Some(Err(e)),
                }
                Task::none()
            }
            AiMessage::TestCloud => {
                if let Some(missing) = self.ai.cloud.missing() {
                    self.ai.cloud.test_result = Some(Err(missing.into()));
                    return Task::none();
                }
                let config = self.ai.cloud.config();
                self.ai.cloud.testing = true;
                self.ai.cloud.test_result = None;
                Task::perform(
                    async move {
                        let prompt = prompts::Prompt {
                            system: "You are a connection test.".into(),
                            user: "Reply with exactly: OK".into(),
                            max_tokens: 5,
                        };
                        cloud::generate(&config, &prompt, &AtomicBool::new(false), |_| {})
                            .await
                            .map(|reply| reply.trim().to_string())
                            .map_err(|e| format!("{e:#}"))
                    },
                    |result| Message::Ai(AiMessage::CloudTested(result)),
                )
            }
            AiMessage::CloudTested(result) => {
                self.ai.cloud.testing = false;
                self.ai.cloud.test_result = Some(result);
                Task::none()
            }
            AiMessage::SelectModel(model) => {
                // Switching mid-download would leave the download pointing at the wrong model.
                if model.id != self.ai.model_id && self.ai.download.is_none() {
                    self.ai.model_id = model.id.to_string();
                    self.ai.engine = None;
                    return self.save_setting(SETTING_MODEL, model.id.to_string());
                }
                Task::none()
            }
            AiMessage::SetGpu(use_gpu) => {
                self.ai.use_gpu = use_gpu;
                self.ai.engine = None;
                self.save_setting(SETTING_GPU, use_gpu.to_string())
            }
            AiMessage::Download => self.download_ai_model(self.ai.model()),
            AiMessage::DownloadModel(model) => self.download_ai_model(model),
            AiMessage::DeleteModel(model) => {
                if self.ai.downloading == Some(model) {
                    return Task::none();
                }
                if model.id == self.ai.model_id {
                    self.ai.engine = None;
                }
                if let Err(e) = ai::delete_model(model) {
                    self.ai.error = Some(format!("{e:#}"));
                }
                self.refresh_storage()
            }
            AiMessage::CancelDownload => {
                self.ai.download_cancel.store(true, Ordering::Relaxed);
                Task::none()
            }
            AiMessage::DownloadProgress(done, total) => {
                if self.ai.download.is_some() {
                    self.ai.download = Some((done, total));
                }
                Task::none()
            }
            AiMessage::DownloadFinished(result) => {
                self.ai.download = None;
                self.ai.downloading = None;
                // The model loads lazily on first use, so a download alone doesn't take 2 GB of RAM.
                if let Err(e) = result
                    && e != ai::Cancelled.to_string()
                {
                    self.ai.error = Some(e);
                }
                self.refresh_storage()
            }
            AiMessage::EngineLoaded(result) => {
                self.ai.loading_engine = false;
                match result {
                    Ok(engine) => {
                        self.ai.engine = Some(engine);
                        let translation = self.resume_translation_after_engine(None);
                        match self.ai.pending.take() {
                            Some(pending) => {
                                Task::batch([Task::done(Message::Ai(pending)), translation])
                            }
                            None => translation,
                        }
                    }
                    Err(e) => {
                        let _ = self.resume_translation_after_engine(Some(e.clone()));
                        self.ai.pending = None;
                        self.ai.auto_paused = true;
                        self.ai.error = Some(e);
                        Task::none()
                    }
                }
            }
            AiMessage::TogglePanel => {
                self.ai.show_panel = !self.ai.show_panel;
                if self.ai.show_panel {
                    self.show_tts_panel = false;
                    self.show_reader_settings = false;
                    self.translation.show_panel = false;
                    return Task::batch([self.load_book_notes(), self.auto_refresh()]);
                }
                Task::none()
            }
            AiMessage::ClosePanel => {
                self.ai.show_panel = false;
                Task::none()
            }
            AiMessage::SelectView(view) => {
                self.ai.view = view;
                if self.ai.job.is_none() {
                    self.ai.output.clear();
                    self.ai.error = None;
                }
                self.auto_refresh()
            }
            AiMessage::NotesLoaded(loaded) => {
                let LoadedNotes {
                    book,
                    notes,
                    outdated,
                    ignored,
                    story,
                    characters,
                    profiles,
                    earlier,
                } = *loaded;
                self.ai.ignored = ignored;
                self.ai.notes_book = Some(book);
                self.ai.notes = notes;
                self.ai.outdated = outdated;
                self.ai.auto_paused = false;
                self.ai.story = story;
                self.ai.characters = characters;
                self.ai.profiles = profiles_by_name(profiles);
                self.ai.earlier_profiles = profiles_by_name(earlier.profiles);
                self.ai.earlier_entries = earlier.entries;
                self.ai.has_earlier_volumes = earlier.exist;
                self.refresh_character_links();
                self.auto_refresh()
            }
            AiMessage::SummarizeChapter => self.summarize_chapter(),
            AiMessage::BuildStory => self.build_book_note(AiJob::Story),
            AiMessage::BuildCharacters => self.build_book_note(AiJob::Characters),
            AiMessage::RescanChapters => self.catch_up(true),
            AiMessage::OpenCharacter(name) => {
                self.ai.open_character = Some(name);
                self.ai.error = None;
                Task::none()
            }
            AiMessage::CloseCharacter => {
                self.ai.open_character = None;
                Task::none()
            }
            AiMessage::WriteProfile(name) => self.write_profile(name),
            AiMessage::IgnoreCharacter(name) => {
                self.ai.open_character = None;
                if !self.ai.ignored.contains(&name) {
                    self.ai.ignored.push(name.clone());
                }
                self.refresh_character_links();
                let (Some(db), Some((source_id, book_id))) =
                    (self.database.clone(), self.current_book_key())
                else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        if let Err(e) = db.ignore_character(&source_id, &book_id, &name).await {
                            eprintln!("Failed to hide character: {e}");
                        }
                    },
                    |_| Message::DatabaseUpdated,
                )
            }
            AiMessage::RestoreCharacter(name) => {
                self.ai.ignored.retain(|ignored| ignored != &name);
                self.refresh_character_links();
                let (Some(db), Some((source_id, book_id))) =
                    (self.database.clone(), self.current_book_key())
                else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        if let Err(e) = db.restore_character(&source_id, &book_id, &name).await {
                            eprintln!("Failed to restore character: {e}");
                        }
                    },
                    |_| Message::DatabaseUpdated,
                )
            }
            AiMessage::QuestionChanged(question) => {
                self.ai.question = question;
                Task::none()
            }
            AiMessage::Ask => self.ask(),
            AiMessage::CatchUp => self.catch_up(false),
            AiMessage::Cancel => {
                self.ai.cancel.store(true, Ordering::Relaxed);
                self.ai.pending = None;
                self.ai.auto_paused = true;
                Task::none()
            }
            AiMessage::Token(piece) => {
                self.ai.output.push_str(&piece);
                Task::none()
            }
            AiMessage::Status(status) => {
                self.ai.status = Some(status);
                self.ai.output.clear();
                Task::none()
            }
            AiMessage::ChapterNotesSaved {
                book,
                chapter_id,
                notes,
            } => {
                if self.ai.notes_book.as_ref() == Some(&book) {
                    self.ai.outdated.remove(&chapter_id);
                    self.ai.notes.insert(chapter_id, notes);
                    // Built from the old notes; `save_chapter_notes` dropped the stored copies.
                    self.ai.story = None;
                    self.ai.characters = None;
                    self.refresh_character_links();
                }
                Task::none()
            }
            AiMessage::BookNoteSaved(note) => {
                if self.ai.notes_book.as_ref()
                    == Some(&(note.source_id.clone(), note.book_id.clone()))
                {
                    match note.kind.as_str() {
                        KIND_STORY => self.ai.story = Some(note),
                        KIND_CHARACTERS => self.ai.characters = Some(note),
                        kind => {
                            if let Some(name) = kind.strip_prefix(KIND_PROFILE_PREFIX) {
                                self.ai.profiles.insert(name.to_string(), note);
                            }
                        }
                    }
                }
                Task::none()
            }
            AiMessage::JobFinished(result) => {
                let job = self.ai.job.take();
                self.ai.writing_profile = None;
                self.ai.status = None;
                self.ai.auto_paused = result.is_err();
                match result {
                    // Keep streamed text only where it is the result itself.
                    Ok(()) if job == Some(AiJob::Ask) => {}
                    Ok(()) => self.ai.output.clear(),
                    Err(e) if e == ai::Cancelled.to_string() => self.ai.output.clear(),
                    Err(e) => self.ai.error = Some(e),
                }
                Task::none()
            }
        }
    }

    pub(super) fn save_setting(&self, key: impl Into<String>, value: String) -> Task<Message> {
        let Some(db) = self.database.clone() else {
            return Task::none();
        };
        let key: String = key.into();
        Task::perform(
            async move {
                if let Err(e) = db.set_setting(&key, &value).await {
                    eprintln!("Failed to save setting {key}: {e}");
                }
            },
            |_| Message::DatabaseUpdated,
        )
    }

    fn load_cloud_key(&self) -> Task<Message> {
        let account = self.ai.cloud.key_account();
        Task::perform(
            async move {
                let lookup = account.clone();
                let result = tokio::task::spawn_blocking(move || secrets::get(&lookup))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()));
                AiMessage::KeyLoaded { account, result }
            },
            Message::Ai,
        )
    }

    /// Identifies what wrote a set of notes, stored alongside them.
    pub(super) fn engine_id(&self) -> String {
        match self.ai.backend {
            AiBackend::Local => self.ai.model_id.clone(),
            AiBackend::Cloud => format!("{}:{}", self.ai.cloud.preset().id, self.ai.cloud.model),
        }
    }

    pub(super) fn load_engine(&mut self) -> Task<Message> {
        if self.ai.loading_engine {
            return Task::none();
        }
        self.ai.loading_engine = true;
        self.ai.error = None;
        let path = ai::model_path(self.ai.model());
        let use_gpu = self.ai.use_gpu;
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || LocalLlm::load(&path, use_gpu))
                    .await
                    .map_err(|e| e.to_string())?
                    .map(Arc::new)
                    .map_err(|e| e.to_string())
            },
            |result| Message::Ai(AiMessage::EngineLoaded(result)),
        )
    }

    /// Returns the engine to run on. For the local model, starts loading it if needed and
    /// queues `retry` for afterwards.
    fn engine_or_load(&mut self, retry: AiMessage) -> Result<Engine, Task<Message>> {
        if self.ai.backend == AiBackend::Cloud {
            if let Some(missing) = self.ai.cloud.missing() {
                self.ai.error = Some(missing.into());
                return Err(Task::none());
            }
            return Ok(Engine::Cloud(self.ai.cloud.config()));
        }
        if let Some(engine) = &self.ai.engine {
            return Ok(Engine::Local(engine.clone()));
        }
        if !ai::is_model_downloaded(self.ai.model()) {
            self.ai.error = Some("Download the model first (button above).".into());
            return Err(Task::none());
        }
        self.ai.pending = Some(retry);
        Err(self.load_engine())
    }

    fn current_book_key(&self) -> Option<BookKey> {
        let book = self.viewed_book.as_ref()?;
        Some((book.source_id().to_string(), book.id().to_string()))
    }

    pub(super) fn load_book_notes(&self) -> Task<Message> {
        let (Some(db), Some(book)) = (self.database.clone(), self.current_book_key()) else {
            return Task::none();
        };
        if self.ai.notes_book.as_ref() == Some(&book) {
            return Task::none();
        }
        Task::perform(
            async move {
                let (source_id, book_id) = &book;
                let notes = db
                    .get_chapter_notes(source_id, book_id)
                    .await
                    .unwrap_or_default();
                let story = db
                    .get_book_note(source_id, book_id, KIND_STORY)
                    .await
                    .ok()
                    .flatten();
                let characters = db
                    .get_book_note(source_id, book_id, KIND_CHARACTERS)
                    .await
                    .ok()
                    .flatten();
                let profiles = db
                    .get_book_notes_with_prefix(source_id, book_id, KIND_PROFILE_PREFIX)
                    .await
                    .unwrap_or_default();
                let outdated = db
                    .get_outdated_note_chapters(
                        source_id,
                        book_id,
                        prompts::ASSISTANT_NOTES_VERSION,
                    )
                    .await
                    .unwrap_or_default();
                let ignored = db
                    .get_ignored_characters(source_id, book_id)
                    .await
                    .unwrap_or_default();
                let earlier = db
                    .get_earlier_volumes(source_id, book_id, KIND_PROFILE_PREFIX)
                    .await
                    .unwrap_or_default();
                AiMessage::NotesLoaded(Box::new(LoadedNotes {
                    book,
                    notes,
                    outdated,
                    ignored,
                    story,
                    characters,
                    profiles,
                    earlier,
                }))
            },
            Message::Ai,
        )
    }

    /// Chapters up to and including the one open in the reader: what's safe to use.
    fn read_chapters(&self) -> &[Chapter] {
        let (Some(book), Some((current, _))) = (&self.viewed_book, &self.active_chapter) else {
            return &[];
        };
        let chapters = book_chapters(book);
        match chapters.iter().position(|c| c.id == current.id) {
            Some(idx) => &chapters[..=idx],
            None => &[],
        }
    }

    fn read_entries(&self) -> Vec<ChapterNotesEntry> {
        self.read_chapters()
            .iter()
            .filter_map(|c| {
                Some(ChapterNotesEntry {
                    chapter_title: c.title.clone(),
                    notes: self.ai.notes.get(&c.id)?.clone(),
                })
            })
            .collect()
    }

    /// Chapters read so far that still need notes: none yet, or from an older prompt.
    fn chapters_needing_notes(&self) -> Vec<(String, String)> {
        self.read_chapters()
            .iter()
            .filter(|c| !self.ai.notes.contains_key(&c.id) || self.ai.outdated.contains_key(&c.id))
            .map(|c| (c.id.clone(), c.title.clone()))
            .collect()
    }

    /// Whether the recap misses anything read so far.
    fn story_is_stale(&self) -> bool {
        let Some(last) = self.read_chapters().last() else {
            return false;
        };
        let covers_last = self
            .spoiler_free(self.ai.story.as_ref())
            .is_some_and(|story| story.up_to_chapter_id == last.id);
        !covers_last || !self.chapters_needing_notes().is_empty()
    }

    /// What the open tab needs doing, if it can be done unasked. Only on the local model: on a
    /// cloud provider each chapter costs money, so there it waits for a click.
    fn auto_action(&self) -> Option<AiMessage> {
        let ready = self.ai.show_panel
            && self.ai.job.is_none()
            && !self.ai.auto_paused
            && !self.ai.loading_engine
            && self.ai.backend == AiBackend::Local
            && self.ai.notes_book.is_some()
            && self.ai.notes_book == self.current_book_key();
        if !ready {
            return None;
        }
        match self.ai.view {
            AiView::Characters => {
                (!self.chapters_needing_notes().is_empty()).then_some(AiMessage::CatchUp)
            }
            AiView::Story => self.story_is_stale().then_some(AiMessage::BuildStory),
            AiView::Chapter | AiView::Ask => None,
        }
    }

    /// Brings the open tab up to date, if that's wanted and possible.
    pub(super) fn auto_refresh(&self) -> Task<Message> {
        match self.auto_action() {
            Some(action) if ai::is_model_downloaded(self.ai.model()) => {
                Task::done(Message::Ai(action))
            }
            _ => Task::none(),
        }
    }

    /// The groundwork every book-level result needs: `todo` is what to read before starting.
    fn notes_plan(&self, engine: Engine, redo: bool) -> Option<NotesPlan> {
        let book = self.viewed_book.clone()?;
        let source = self
            .sources
            .iter()
            .find(|s| s.source.id == book.source_id())
            .cloned();
        let chapters: Vec<(String, String)> = self
            .read_chapters()
            .iter()
            .map(|c| (c.id.clone(), c.title.clone()))
            .collect();
        Some(NotesPlan {
            engine,
            db: self.database.clone()?,
            key: self.current_book_key()?,
            source,
            model_id: self.engine_id(),
            todo: if redo {
                chapters.clone()
            } else {
                self.chapters_needing_notes()
            },
            chapters,
            notes: self.ai.notes.clone(),
            // Asked to redo everything, nothing gets by on a refilter.
            refilter_from: if redo {
                HashMap::new()
            } else {
                self.ai.outdated.clone()
            },
            ignored: self.ai.ignored.clone(),
            earlier: self.ai.earlier_entries.clone(),
            book,
            #[cfg(test)]
            canned_text: HashMap::new(),
        })
    }

    /// Names of the characters noted so far, for seeding a translation glossary.
    /// Everyone noted up to the reader's position, earlier volumes included.
    pub(super) fn known_characters(&self) -> Vec<prompts::MergedCharacter> {
        let is_current =
            self.ai.notes_book.is_some() && self.ai.notes_book == self.current_book_key();
        if !is_current {
            return Vec::new();
        }
        prompts::merge_characters(&self.known_entries())
    }

    /// `read_entries` plus the series' earlier volumes: everything known about the characters.
    fn known_entries(&self) -> Vec<ChapterNotesEntry> {
        let mut entries = self.ai.earlier_entries.clone();
        entries.extend(self.read_entries());
        prompts::without_ignored(entries, &self.ai.ignored)
    }

    /// What translating the open chapter can use from the notes: everything known before it
    /// (earlier volumes included, hidden characters left out), who's hidden, and the recap when
    /// it doesn't run past the reader.
    pub(super) fn translation_context(&self) -> StoryContext {
        self.story_context(false)
    }

    /// The notes the chapter after the open one starts from, when it's translated ahead: the
    /// open chapter's notes count too.
    pub(super) fn translation_context_ahead(&self) -> StoryContext {
        self.story_context(true)
    }

    fn story_context(&self, with_open_chapter: bool) -> StoryContext {
        let is_current =
            self.ai.notes_book.is_some() && self.ai.notes_book == self.current_book_key();
        if !is_current {
            return StoryContext::default();
        }
        let read = self.read_chapters();
        let before = if with_open_chapter {
            read
        } else {
            &read[..read.len().saturating_sub(1)]
        };
        let mut entries = self.ai.earlier_entries.clone();
        entries.extend(before.iter().filter_map(|c| {
            Some(ChapterNotesEntry {
                chapter_title: c.title.clone(),
                notes: self.ai.notes.get(&c.id)?.clone(),
            })
        }));
        StoryContext {
            entries_before: prompts::without_ignored(entries, &self.ai.ignored),
            ignored: self.ai.ignored.clone(),
            recap: self
                .spoiler_free(self.ai.story.as_ref())
                .map(|note| note.content.clone()),
        }
    }

    /// Re-finds character names in the open chapter. Only chapters up to the reader's position
    /// count, so nobody is underlined before the story has introduced them.
    pub(super) fn refresh_character_links(&mut self) {
        let is_current =
            self.ai.notes_book.is_some() && self.ai.notes_book == self.current_book_key();
        let index = is_current
            .then(|| {
                prompts::CharacterIndex::new(&prompts::merge_characters(&self.known_entries()))
            })
            .flatten();
        self.ai.linked_blocks = match (index, &self.active_chapter) {
            (Some(index), Some((_, blocks))) => blocks
                .iter()
                .map(|block| match block {
                    ReaderBlock::Paragraph(spans) => link_spans(spans, &index),
                    _ => Vec::new(),
                })
                .collect(),
            _ => Vec::new(),
        };
    }

    /// A stored book note, unless it covers chapters past the reader's position.
    fn spoiler_free<'a>(&'a self, note: Option<&'a BookNote>) -> Option<&'a BookNote> {
        let note = note?;
        self.read_chapters()
            .iter()
            .any(|c| c.id == note.up_to_chapter_id)
            .then_some(note)
    }

    fn start_job<F, Fut>(&mut self, job: AiJob, work: F) -> Task<Message>
    where
        F: FnOnce(Arc<AtomicBool>, UnboundedSender<AiMessage>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), String>> + Send + 'static,
    {
        let cancel = Arc::new(AtomicBool::new(false));
        self.ai.cancel = cancel.clone();
        self.ai.job = Some(job);
        self.ai.output.clear();
        self.ai.status = None;
        self.ai.error = None;
        Task::run(
            iced::stream::channel(64, async move |mut out| {
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let work = tokio::spawn(work(cancel, tx));
                while let Some(message) = rx.recv().await {
                    let _ = out.send(message).await;
                }
                let result = work.await.unwrap_or_else(|e| Err(e.to_string()));
                let _ = out.send(AiMessage::JobFinished(result)).await;
            }),
            Message::Ai,
        )
    }

    fn summarize_chapter(&mut self) -> Task<Message> {
        if self.ai.job.is_some() {
            return Task::none();
        }
        let engine = match self.engine_or_load(AiMessage::SummarizeChapter) {
            Ok(engine) => engine,
            Err(task) => return task,
        };
        let (Some(db), Some(book), Some((chapter, blocks))) = (
            self.database.clone(),
            self.current_book_key(),
            self.active_chapter.as_ref(),
        ) else {
            return Task::none();
        };
        let chapter_id = chapter.id.clone();
        let title = chapter.title.clone();
        let chapter_text = blocks_text(blocks);
        let model_id = self.engine_id();
        self.start_job(AiJob::Chapter, async move |cancel, tx| {
            let label = format!("Reading {title}");
            let notes =
                read_chapter(engine, &title, &label, &chapter_text, cancel, tx.clone()).await?;
            save_chapter_notes(&db, &book, &chapter_id, &model_id, &notes).await?;
            let _ = tx.send(AiMessage::ChapterNotesSaved {
                book,
                chapter_id,
                notes,
            });
            Ok(())
        })
    }

    /// Reads whatever chapters still need notes, then writes the recap or who's who from them.
    fn build_book_note(&mut self, job: AiJob) -> Task<Message> {
        if self.ai.job.is_some() {
            return Task::none();
        }
        let retry = match job {
            AiJob::Story => AiMessage::BuildStory,
            _ => AiMessage::BuildCharacters,
        };
        let engine = match self.engine_or_load(retry) {
            Ok(engine) => engine,
            Err(task) => return task,
        };
        let Some(plan) = self.notes_plan(engine, false) else {
            return Task::none();
        };
        self.start_job(job, async move |cancel, tx| {
            let kind = match job {
                AiJob::Story => KIND_STORY,
                _ => KIND_CHARACTERS,
            };
            write_book_note(plan, kind, cancel, tx).await
        })
    }

    /// Reads whatever chapters still need notes, then answers from them.
    fn ask(&mut self) -> Task<Message> {
        let question = self.ai.question.trim().to_string();
        if self.ai.job.is_some() || question.is_empty() {
            return Task::none();
        }
        let engine = match self.engine_or_load(AiMessage::Ask) {
            Ok(engine) => engine,
            Err(task) => return task,
        };
        let Some(plan) = self.notes_plan(engine, false) else {
            return Task::none();
        };
        let recap = self
            .spoiler_free(self.ai.story.as_ref())
            .map(|note| note.content.clone());
        self.start_job(AiJob::Ask, async move |cancel, tx| {
            let read = plan.read_missing(&cancel, &tx).await?;
            let entries = plan.with_earlier(read);
            if entries.is_empty() {
                return Err(NOTHING_READ.to_string());
            }
            let _ = tx.send(AiMessage::Status("Writing…".to_string()));
            let prompt = prompts::ask(&question, recap.as_deref(), &entries);
            generate(plan.engine, prompt, cancel, tx).await.map(|_| ())
        })
    }

    /// Writes (or rewrites) the profile shown in a character's card.
    fn write_profile(&mut self, name: String) -> Task<Message> {
        if self.ai.job.is_some() {
            return Task::none();
        }
        let engine = match self.engine_or_load(AiMessage::WriteProfile(name.clone())) {
            Ok(engine) => engine,
            Err(task) => return task,
        };
        let entries = self.known_entries();
        let (Some(db), Some((source_id, book_id)), Some(last), Some(prompt)) = (
            self.database.clone(),
            self.current_book_key(),
            self.read_chapters().last(),
            prompts::character_profile(&name, &entries),
        ) else {
            return Task::none();
        };
        let up_to_chapter_id = last.id.clone();
        let chapters_used = entries.len();
        let key = prompts::normalize_name(&name);
        let kind = format!("{KIND_PROFILE_PREFIX}{key}");
        self.ai.writing_profile = Some(key);
        self.start_job(AiJob::Profile, async move |cancel, tx| {
            let reply = generate(engine, prompt, cancel, tx.clone()).await?;
            let note = BookNote {
                source_id,
                book_id,
                kind,
                up_to_chapter_id,
                chapters_used,
                content: reply.trim().to_string(),
            };
            db.save_book_note(&note).await.map_err(|e| e.to_string())?;
            let _ = tx.send(AiMessage::BookNoteSaved(note));
            Ok(())
        })
    }

    /// Reads chapters, oldest first: those that need notes, or with `redo` all of them.
    fn catch_up(&mut self, redo: bool) -> Task<Message> {
        if self.ai.job.is_some() {
            return Task::none();
        }
        let retry = if redo {
            AiMessage::RescanChapters
        } else {
            AiMessage::CatchUp
        };
        let engine = match self.engine_or_load(retry) {
            Ok(engine) => engine,
            Err(task) => return task,
        };
        let Some(plan) = self.notes_plan(engine, redo) else {
            return Task::none();
        };
        self.start_job(AiJob::CatchUp, async move |cancel, tx| {
            plan.read_missing(&cancel, &tx).await.map(|_| ())
        })
    }

    // ------------------------------------------------------------------
    // Views
    // ------------------------------------------------------------------

    pub(super) fn render_ai_toggle_button(&self) -> Element<'_, Message> {
        let busy = self.ai.job.is_some();
        let is_open = self.ai.show_panel;
        let label = if busy { "AI…" } else { "AI" };
        button(icon_label(
            Icon::Sparkles,
            label,
            12,
            if is_open || busy {
                theme::ACCENT_INDIGO_400
            } else {
                theme::TEXT_SLATE_50
            },
        ))
        .on_press(Message::Ai(AiMessage::TogglePanel))
        .padding([8, 12])
        .style(move |_, status| button::Style {
            background: Some(iced::Background::Color(
                if status == button::Status::Hovered || is_open {
                    theme::BG_SLATE_700
                } else {
                    theme::BG_SLATE_800
                },
            )),
            border: iced::Border {
                color: if is_open || busy {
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

    pub(super) fn render_ai_overlay(&self, is_mobile: bool) -> Element<'_, Message> {
        let header = row![
            icon(Icon::Sparkles, 17.0, theme::ACCENT_INDIGO_400),
            bold_text("Reading assistant")
                .size(14)
                .color(theme::TEXT_SLATE_50),
            space_fill_x(),
            close_button(AiMessage::ClosePanel),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let tabs = row![
            self.view_tab("Chapter", AiView::Chapter),
            self.view_tab("Story", AiView::Story),
            self.view_tab("Characters", AiView::Characters),
            self.view_tab("Ask", AiView::Ask),
        ]
        .spacing(6);

        let body = match self.model_gate() {
            Some(gate) => gate,
            None => self.render_ai_body(),
        };

        let engine = match self.ai.backend {
            AiBackend::Local => format!("On-device · {}", self.ai.model().name),
            AiBackend::Cloud => format!(
                "Cloud · {} · {}",
                self.ai.cloud.preset().name,
                if self.ai.cloud.model.is_empty() {
                    "no model"
                } else {
                    &self.ai.cloud.model
                }
            ),
        };
        let mut content = column![
            header,
            muted(engine),
            space_y(8.0),
            tabs,
            space_y(12.0),
            body
        ]
        .spacing(4);
        if let Some(error) = &self.ai.error {
            content = content.push(text(error).size(12).color(theme::ERROR_RED));
        }

        let card = container(content)
            .width(if is_mobile {
                Length::Fill
            } else {
                Length::Fixed(420.0)
            })
            .max_height(620.0)
            .padding(16)
            .style(panel_style);

        let inner: Element<'_, Message> = if is_mobile {
            container(card).width(Length::Fill).into()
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

    fn view_tab<'a>(&self, label: &'a str, view: AiView) -> Element<'a, Message> {
        let selected = self.ai.view == view;
        button(text(label).size(12).color(if selected {
            theme::TEXT_SLATE_50
        } else {
            theme::TEXT_SLATE_400
        }))
        .on_press(Message::Ai(AiMessage::SelectView(view)))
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
        .into()
    }

    /// Download / loading prompt shown instead of the panel body until the model is ready.
    fn model_gate(&self) -> Option<Element<'_, Message>> {
        if self.ai.backend == AiBackend::Cloud {
            return self.ai.cloud.missing().map(|missing| {
                muted(format!(
                    "Cloud AI isn't set up yet. {missing} You can also switch to the on-device model there."
                ))
            });
        }
        let model = self.ai.model();
        if let Some((done, total)) = self.ai.download {
            return Some(download_progress(
                self.ai.downloading.unwrap_or(model),
                done,
                total,
            ));
        }
        if !ai::is_model_downloaded(model) {
            return Some(
                column![
                    muted(format!(
                        "The assistant runs entirely on this computer. It needs a one-time \
                         download of {model}. You can pick a different model in Settings."
                    )),
                    space_y(8.0),
                    primary_button(
                        format!("Download {}", model.name),
                        Some(AiMessage::Download)
                    ),
                ]
                .spacing(4)
                .into(),
            );
        }
        if self.ai.loading_engine {
            return Some(muted(format!("Loading {} into memory…", model.name)));
        }
        None
    }

    fn render_ai_body(&self) -> Element<'_, Message> {
        let busy = self.ai.job.is_some();
        let running_here = matches!(
            (self.ai.view, self.ai.job),
            (AiView::Chapter, Some(AiJob::Chapter))
                | (AiView::Story, Some(AiJob::Story))
                | (AiView::Characters, Some(AiJob::Characters))
                | (AiView::Ask, Some(AiJob::Ask))
                | (_, Some(AiJob::CatchUp))
        );

        let main: Element<'_, Message> = if running_here {
            self.render_running()
        } else {
            match self.ai.view {
                AiView::Chapter => self.render_chapter_view(busy),
                AiView::Story => self.render_book_note_view(
                    self.spoiler_free(self.ai.story.as_ref()),
                    self.ai.story.is_some(),
                    "Story so far",
                    "A recap of everything up to this chapter, built from chapter summaries.",
                    AiMessage::BuildStory,
                    busy,
                ),
                AiView::Characters => self.render_characters_view(busy),
                AiView::Ask => self.render_ask_view(busy),
            }
        };

        let mut col = column![main].spacing(8);
        if self.ai.view != AiView::Chapter {
            col = col.push(self.render_coverage(busy));
        }
        col.into()
    }

    fn render_running(&self) -> Element<'_, Message> {
        let status = self.ai.status.clone().unwrap_or_else(|| {
            if self.ai.output.is_empty() {
                "Reading… (this can take a minute on CPU)".into()
            } else {
                "Writing…".into()
            }
        });
        column![
            row![
                muted(status),
                space_fill_x(),
                small_button("Stop", Some(AiMessage::Cancel))
            ]
            .align_y(Alignment::Center),
            output_box(&self.ai.output),
            muted("You can keep reading meanwhile. Each finished chapter is saved.".to_string()),
        ]
        .spacing(8)
        .into()
    }

    fn render_chapter_view(&self, busy: bool) -> Element<'_, Message> {
        let notes = self
            .active_chapter
            .as_ref()
            .and_then(|(chapter, _)| self.ai.notes.get(&chapter.id));
        let action = (!busy).then_some(AiMessage::SummarizeChapter);
        match notes {
            Some(notes) => {
                let mut col = column![output_box(&notes.summary)].spacing(8);
                if self
                    .active_chapter
                    .as_ref()
                    .is_some_and(|(chapter, _)| self.ai.outdated.contains_key(&chapter.id))
                {
                    col = col.push(muted(
                        "These notes are from an older version and may miss characters. \
                         Regenerate to update them."
                            .to_string(),
                    ));
                }
                if !notes.characters.is_empty() {
                    col = col.push(label("IN THIS CHAPTER"));
                    for c in &notes.characters {
                        col = col.push(character_line(&c.name, &c.note));
                    }
                }
                col.push(small_button("Regenerate", action)).into()
            }
            None => column![
                muted("Summarize this chapter and note the characters in it.".to_string()),
                space_y(4.0),
                primary_button("Summarize chapter".into(), action),
            ]
            .spacing(4)
            .into(),
        }
    }

    fn render_book_note_view<'a>(
        &'a self,
        note: Option<&'a BookNote>,
        has_hidden: bool,
        title: &'static str,
        description: &'static str,
        build: AiMessage,
        busy: bool,
    ) -> Element<'a, Message> {
        let action = (!busy).then_some(build);
        match note {
            Some(note) => {
                let up_to = self
                    .read_chapters()
                    .iter()
                    .find(|c| c.id == note.up_to_chapter_id)
                    .map_or_else(String::new, |c| c.title.clone());
                let body = output_box(&note.content);
                column![
                    body,
                    muted(format!(
                        "Up to {up_to}, from {} chapter summaries.",
                        note.chapters_used
                    )),
                    small_button("Update", action),
                ]
                .spacing(8)
                .into()
            }
            None => {
                let hint = if has_hidden {
                    format!(
                        "{description} Your saved {} covers later chapters, so it's hidden here.",
                        title.to_lowercase()
                    )
                } else {
                    description.to_string()
                };
                column![
                    muted(hint),
                    space_y(4.0),
                    primary_button(format!("Build {}", title.to_lowercase()), action),
                ]
                .spacing(4)
                .into()
            }
        }
    }

    /// One line about a character: the who's-who line if it has one, else their latest note.
    fn character_blurb(&self, character: &prompts::MergedCharacter) -> String {
        let key = prompts::normalize_name(&character.name);
        self.spoiler_free(self.ai.characters.as_ref())
            .map(|note| prompts::parse_character_lines(&note.content))
            .and_then(|lines| {
                lines
                    .into_iter()
                    .find(|line| prompts::normalize_name(&line.name) == key)
            })
            .map(|line| line.note)
            .or_else(|| character.notes.last().cloned())
            .unwrap_or_default()
    }

    /// Lists everyone noted so far directly, so nobody depends on the model's who's-who
    /// mentioning them. That text only improves the descriptions.
    fn render_characters_view(&self, busy: bool) -> Element<'_, Message> {
        let characters = prompts::merge_characters(&self.known_entries());
        let scanned = self.read_chapters().len();
        let rescan = small_button(
            &format!("Re-read all {scanned}"),
            (!busy).then_some(AiMessage::RescanChapters),
        );
        if characters.is_empty() {
            let hint = if self.ai.has_earlier_volumes {
                "No characters noted yet. Summarize chapters here, or in earlier volumes of the \
                 series, and they'll be listed here and underlined in the text."
            } else {
                "No characters noted yet. Summarize the chapters you've read and they'll be \
                 listed here and underlined in the text."
            };
            return column![muted(hint.to_string()), rescan].spacing(8).into();
        }
        let lines: Vec<Element<'_, Message>> = characters
            .iter()
            .map(|c| character_line(&c.name, &self.character_blurb(c)))
            .collect();
        let action_label = if self.spoiler_free(self.ai.characters.as_ref()).is_some() {
            "Update descriptions"
        } else {
            "Write descriptions"
        };
        let carried = if !self.ai.earlier_entries.is_empty() {
            " Includes earlier volumes."
        } else if self.ai.has_earlier_volumes {
            " Earlier volumes have no notes yet, so their characters aren't included."
        } else {
            ""
        };
        let mut hidden = column![].spacing(4);
        if !self.ai.ignored.is_empty() {
            hidden = hidden.push(label("HIDDEN"));
            for name in &self.ai.ignored {
                hidden = hidden.push(
                    row![
                        text(name.clone()).size(12).color(theme::TEXT_SLATE_400),
                        space_fill_x(),
                        small_button("Restore", Some(AiMessage::RestoreCharacter(name.clone()))),
                    ]
                    .align_y(Alignment::Center),
                );
            }
        }
        column![
            muted(format!(
                "{} characters so far. Click a name for their summary.{carried}",
                characters.len()
            )),
            scrollable(column![column(lines).spacing(6), hidden].spacing(10))
                .height(Length::Shrink),
            row![
                small_button(action_label, (!busy).then_some(AiMessage::BuildCharacters)),
                rescan,
            ]
            .spacing(8),
        ]
        .spacing(8)
        .into()
    }

    /// The card shown when a character's name is clicked. Everything in it stops at the
    /// reader's position, so it can't spoil later chapters.
    pub(super) fn render_character_card(&self, is_mobile: bool) -> Option<Element<'_, Message>> {
        let name = self.ai.open_character.as_deref()?;
        let key = prompts::normalize_name(name);
        let merged = prompts::merge_characters(&self.known_entries());
        let character = merged
            .into_iter()
            .find(|c| prompts::normalize_name(&c.name) == key)?;

        let busy = self.ai.job.is_some();
        let writing_this = self.ai.writing_profile.as_ref() == Some(&key);
        let profile = self
            .ai
            .profiles
            .get(&key)
            .and_then(|note| self.spoiler_free(Some(note)))
            .or_else(|| self.ai.earlier_profiles.get(&key));

        let summary: Element<'_, Message> = if writing_this {
            let shown = if self.ai.output.is_empty() {
                "Reading the notes…".to_string()
            } else {
                self.ai.output.clone()
            };
            text(shown).size(13).color(theme::TEXT_SLATE_200).into()
        } else {
            let content = match profile {
                Some(note) => note.content.clone(),
                None => self.character_blurb(&character),
            };
            text(content).size(13).color(theme::TEXT_SLATE_200).into()
        };

        let action: Element<'_, Message> = if writing_this {
            small_button("Stop", Some(AiMessage::Cancel))
        } else {
            let label = if profile.is_some() {
                "Update summary"
            } else {
                "Write full summary"
            };
            small_button(
                label,
                (!busy).then(|| AiMessage::WriteProfile(character.name.clone())),
            )
        };

        let mut history = column![label("BY CHAPTER")].spacing(6);
        for (chapter, note) in character.chapters.iter().zip(&character.notes) {
            history = history.push(
                column![
                    text(chapter.clone()).size(11).color(theme::TEXT_SLATE_500),
                    text(note.clone()).size(12).color(theme::TEXT_SLATE_300),
                ]
                .spacing(1),
            );
        }

        let hide = small_button(
            "Not a character",
            Some(AiMessage::IgnoreCharacter(character.name.clone())),
        );
        let mut body = column![summary, row![action, hide].spacing(8)].spacing(10);
        if let Some(error) = &self.ai.error {
            body = body.push(text(error.clone()).size(12).color(theme::ERROR_RED));
        }
        body = body.push(space_y(4.0)).push(history);

        let card = container(
            column![
                row![
                    bold_text(character.name.clone())
                        .size(16)
                        .color(theme::ACCENT_INDIGO_400),
                    space_fill_x(),
                    close_button(AiMessage::CloseCharacter),
                ]
                .align_y(Alignment::Center),
                scrollable(body).height(Length::Shrink),
            ]
            .spacing(10),
        )
        .padding(16)
        .width(if is_mobile {
            Length::Fill
        } else {
            Length::Fixed(420.0)
        })
        .max_height(520.0)
        .style(panel_style);

        Some(
            container(card)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .padding(14)
                .into(),
        )
    }

    fn render_ask_view(&self, busy: bool) -> Element<'_, Message> {
        let input = text_input("Who is…? What happened to…?", &self.ai.question)
            .on_input(|q| Message::Ai(AiMessage::QuestionChanged(q)))
            .on_submit(Message::Ai(AiMessage::Ask))
            .padding(8)
            .size(13);
        let mut col = column![
            row![
                input,
                small_button("Ask", (!busy).then_some(AiMessage::Ask))
            ]
            .spacing(8)
            .align_y(Alignment::Center)
        ]
        .spacing(8);
        if !self.ai.output.is_empty() {
            col = col.push(output_box(&self.ai.output));
        } else {
            col = col.push(muted(
                "Answers use only your chapter summaries, so nothing past this chapter.".into(),
            ));
        }
        col.into()
    }

    /// "12 of 80 chapters summarized" with a catch-up button.
    fn render_coverage(&self, busy: bool) -> Element<'_, Message> {
        let total = self.read_chapters().len();
        let missing = self.chapters_needing_notes().len();
        let mut r = row![muted(format!(
            "{} of {total} chapters read",
            total - missing
        ))]
        .spacing(8)
        .align_y(Alignment::Center);
        if missing > 0 {
            r = r.push(space_fill_x()).push(small_button(
                &format!("Read {missing} now"),
                (!busy).then_some(AiMessage::CatchUp),
            ));
        }
        r.into()
    }

    fn download_ai_model(&mut self, model: &'static ModelInfo) -> Task<Message> {
        if self.ai.download.is_some() || ai::is_model_downloaded(model) {
            return Task::none();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.ai.download_cancel = cancel.clone();
        self.ai.download = Some((0, model.size_bytes));
        self.ai.downloading = Some(model);
        self.ai.error = None;
        Task::run(
            iced::stream::channel(16, async move |mut out| {
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let work = tokio::spawn(async move {
                    let mut last_step = u64::MAX;
                    ai::download_model(model, &cancel, |done, total| {
                        // Report every 0.5% so the UI isn't flooded with updates.
                        let step = done * 200 / total.max(1);
                        if step != last_step {
                            last_step = step;
                            let _ = tx.send(AiMessage::DownloadProgress(done, total));
                        }
                    })
                    .await
                    .map(|_| ())
                    .map_err(|e| e.to_string())
                });
                while let Some(progress) = rx.recv().await {
                    let _ = out.send(progress).await;
                }
                let result = work.await.unwrap_or_else(|e| Err(e.to_string()));
                let _ = out.send(AiMessage::DownloadFinished(result)).await;
            }),
            Message::Ai,
        )
    }

    pub(super) fn render_ai_settings_card(&self) -> Element<'_, Message> {
        let backend = self.ai.backend;
        let switch = row![
            backend_button(
                Icon::Laptop,
                "On-device",
                backend == AiBackend::Local,
                AiBackend::Local
            ),
            backend_button(
                Icon::Cloud,
                "Cloud",
                backend == AiBackend::Cloud,
                AiBackend::Cloud
            ),
        ]
        .spacing(6);

        let section = match backend {
            AiBackend::Local => self.render_local_settings(),
            AiBackend::Cloud => self.render_cloud_settings(),
        };

        let mut content = column![
            bold_text("Reading assistant")
                .size(17)
                .color(theme::TEXT_SLATE_50),
            muted("Chapter summaries, story recap, characters, Q&A and translation.".into()),
            space_y(8.0),
            switch,
            space_y(8.0),
            section,
        ]
        .spacing(6);
        if let Some(error) = &self.ai.error {
            content = content.push(text(error).size(12).color(theme::ERROR_RED));
        }

        container(content)
            .width(Length::Fill)
            .padding(20)
            .style(theme::card)
            .into()
    }

    fn render_cloud_settings(&self) -> Element<'_, Message> {
        let cloud = &self.ai.cloud;
        let preset = cloud.preset();
        let preset_picker = pick_list(cloud::PRESETS, Some(preset.clone()), |p| {
            Message::Ai(AiMessage::SelectPreset(p))
        })
        .text_size(13)
        .width(Length::Fill);

        let mut col = column![
            muted(
                "Text is sent to the provider you choose: the chapter for summaries, \
                 saved notes for Story, Characters and Ask."
                    .into()
            ),
            label("PROVIDER"),
            preset_picker,
        ]
        .spacing(6);

        if cloud.is_custom() {
            col = col.push(
                text_input("https://your-server/v1", &cloud.custom_base_url)
                    .on_input(|url| Message::Ai(AiMessage::BaseUrlChanged(url)))
                    .padding(8)
                    .size(13),
            );
            col = col.push(muted(
                "Any OpenAI-compatible endpoint, e.g. LM Studio (http://localhost:1234/v1) \
                 or Ollama (http://localhost:11434/v1)."
                    .into(),
            ));
        }

        // API key: never shown once saved.
        col = col.push(label("API KEY"));
        let key_row: Element<'_, Message> = if cloud.api_key.is_some() {
            row![
                row![
                    icon(Icon::Key, 14.0, theme::SUCCESS_GREEN),
                    text("API key saved").size(12).color(theme::TEXT_SLATE_300),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                space_fill_x(),
                small_button("Forget key", Some(AiMessage::ForgetKey)),
            ]
            .align_y(Alignment::Center)
            .into()
        } else {
            let save = (!cloud.key_input.trim().is_empty()).then_some(AiMessage::SaveKey);
            row![
                text_input(
                    if cloud.is_custom() {
                        "Optional for local servers"
                    } else {
                        "Paste your API key"
                    },
                    &cloud.key_input
                )
                .secure(true)
                .on_input(|key| Message::Ai(AiMessage::KeyInputChanged(key)))
                .on_submit(Message::Ai(AiMessage::SaveKey))
                .padding(8)
                .size(13),
                small_button("Save", save),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        };
        col = col.push(key_row);
        if let Some(note) = &cloud.key_note {
            col = col.push(muted(note.clone()));
        } else if !preset.keys_url.is_empty() && cloud.api_key.is_none() {
            col = col.push(muted(format!("Get a key at {}", preset.keys_url)));
        }

        // Model: pick from the provider's list, or type any id.
        col = col.push(label("MODEL"));
        if !cloud.models.is_empty() {
            let selected = cloud.models.iter().find(|m| **m == cloud.model).cloned();
            col = col.push(
                pick_list(cloud.models.as_slice(), selected, |m| {
                    Message::Ai(AiMessage::CloudModelChanged(m))
                })
                .placeholder("Choose a model")
                .text_size(13)
                .width(Length::Fill),
            );
        }
        let fetch_label = if cloud.loading_models {
            "Loading…"
        } else {
            "Fetch models"
        };
        let can_fetch = !cloud.loading_models && !cloud.config().base_url.is_empty();
        col = col.push(
            row![
                text_input("Model id", &cloud.model)
                    .on_input(|m| Message::Ai(AiMessage::CloudModelChanged(m)))
                    .padding(8)
                    .size(13),
                small_button(fetch_label, can_fetch.then_some(AiMessage::FetchModels)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );

        // Speech model for cloud read-aloud (TTS → Cloud).
        col = col.push(label("SPEECH MODEL (READ-ALOUD)"));
        let speech: Vec<String> = speech_models(&cloud.models).cloned().collect();
        if !speech.is_empty() {
            let selected = speech.iter().find(|m| **m == cloud.speech_model).cloned();
            col = col.push(
                pick_list(speech, selected, |m| {
                    Message::Ai(AiMessage::SpeechModelChanged(m))
                })
                .placeholder("Choose a speech model")
                .text_size(13)
                .width(Length::Fill),
            );
        }
        col = col.push(
            text_input("Speech model id, e.g. tts-1", &cloud.speech_model)
                .on_input(|m| Message::Ai(AiMessage::SpeechModelChanged(m)))
                .padding(8)
                .size(13),
        );
        col = col.push(muted(
            "Used when TTS is set to Cloud. Leave empty if your provider has no speech API.".into(),
        ));

        let test_label = if cloud.testing {
            "Testing…"
        } else {
            "Test connection"
        };
        col = col.push(
            row![small_button(
                test_label,
                (!cloud.testing).then_some(AiMessage::TestCloud)
            )]
            .spacing(8),
        );
        match &cloud.test_result {
            Some(Ok(reply)) => {
                col = col.push(
                    text(format!("✓ Connected. The model replied: {reply}"))
                        .size(12)
                        .color(theme::SUCCESS_GREEN),
                )
            }
            Some(Err(e)) => col = col.push(text(e.clone()).size(12).color(theme::ERROR_RED)),
            None => {}
        }
        col.into()
    }

    fn render_local_settings(&self) -> Element<'_, Message> {
        let model = self.ai.model();
        let picker = pick_list(ai::MODELS, Some(model.clone()), |m| {
            Message::Ai(AiMessage::SelectModel(m))
        })
        .text_size(13)
        .width(Length::Fill);

        let status: Element<'_, Message> = if let Some((done, total)) = self.ai.download {
            download_progress(self.ai.downloading.unwrap_or(model), done, total)
        } else if ai::is_model_downloaded(model) {
            let state = match &self.ai.engine {
                Some(engine) => format!("Downloaded · running on {}", engine.acceleration()),
                None if self.ai.loading_engine => "Downloaded · loading…".into(),
                None => "Downloaded · loads when first used".into(),
            };
            muted(state)
        } else {
            row![
                muted("Not downloaded".into()),
                space_fill_x(),
                small_button("Download", Some(AiMessage::Download)),
            ]
            .align_y(Alignment::Center)
            .into()
        };

        let gpu_supported = ai::local::gpu_supported();
        let gpu_toggle = toggler(self.ai.use_gpu && gpu_supported)
            .label("Use GPU (Vulkan)")
            .text_size(13)
            .on_toggle_maybe(gpu_supported.then_some(|on| Message::Ai(AiMessage::SetGpu(on))));
        let gpu_note = if gpu_supported {
            "Picks the fastest mode for your GPU and falls back to CPU if it can't be used."
        } else {
            "This build is CPU-only. Build with `--features vulkan` to enable GPU."
        };

        column![
            muted("Runs entirely on this computer; nothing leaves it.".into()),
            label("MODEL"),
            picker,
            muted(model.description.into()),
            status,
            space_y(8.0),
            gpu_toggle,
            muted(gpu_note.into()),
        ]
        .spacing(6)
        .into()
    }
}

/// Model ids that look like speech (TTS) models.
fn speech_models(models: &[String]) -> impl Iterator<Item = &String> {
    models
        .iter()
        .filter(|m| m.contains("tts") || m.contains("speech"))
}

pub(super) fn book_chapters(book: &Book) -> &[Chapter] {
    match book {
        Book::WebNovel(webnovel) => &webnovel.chapters,
        Book::Novel(novel) => &novel.chapters,
    }
}

pub(super) fn blocks_text(blocks: &[crate::html_parser::ReaderBlock]) -> String {
    blocks
        .iter()
        .map(tts_block_text)
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

async fn load_chapter_text(
    db: &Database,
    book: &Book,
    source: Option<&SourceWithConfig>,
    chapter_id: &str,
) -> Result<String, String> {
    let html = if book.is_local() {
        book_core::api::get_local_novel_chapter_for_book(book, chapter_id)?
    } else {
        let source = source.ok_or("This book's source is no longer installed")?;
        book_core::api::get_chapter_content(db, source, book.id(), chapter_id, false).await?
    };
    Ok(blocks_text(&crate::html_parser::parse_html(&html)))
}

/// Saves a chapter's notes and drops what was built on the old ones, so nothing stale lingers.
pub(super) async fn save_chapter_notes(
    db: &Database,
    (source_id, book_id): &BookKey,
    chapter_id: &str,
    model_id: &str,
    notes: &ChapterNotes,
) -> Result<(), String> {
    db.save_chapter_notes(source_id, book_id, chapter_id, model_id, notes)
        .await
        .map_err(|e| e.to_string())?;
    for kind in [KIND_STORY, KIND_CHARACTERS] {
        db.delete_book_note(source_id, book_id, kind)
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

const NOTHING_READ: &str = "There's nothing to go on yet: this chapter has no text.";

/// Chapter notes are the foundation everything else is built from. This is what it takes to
/// bring them up to date as part of a job, on any thread and whatever the reader does meanwhile.
struct NotesPlan {
    engine: Engine,
    db: Arc<Database>,
    book: Book,
    key: BookKey,
    source: Option<SourceWithConfig>,
    model_id: String,
    /// `(id, title)` of the chapters to read.
    todo: Vec<(String, String)>,
    /// `(id, title)` of every chapter read so far, in order.
    chapters: Vec<(String, String)>,
    notes: HashMap<String, ChapterNotes>,
    /// Version of each outdated chapter's notes, which may be good enough to just refilter.
    refilter_from: HashMap<String, i64>,
    ignored: Vec<String>,
    earlier: Vec<ChapterNotesEntry>,
    #[cfg(test)]
    canned_text: HashMap<String, String>,
}

impl NotesPlan {
    async fn chapter_text(&self, chapter_id: &str) -> Result<String, String> {
        #[cfg(test)]
        if let Some(text) = self.canned_text.get(chapter_id) {
            return Ok(text.clone());
        }
        load_chapter_text(&self.db, &self.book, self.source.as_ref(), chapter_id).await
    }

    /// Reads `todo` and returns this book's notes so far, in chapter order, fresh ones included.
    async fn read_missing(
        &self,
        cancel: &Arc<AtomicBool>,
        tx: &UnboundedSender<AiMessage>,
    ) -> Result<Vec<ChapterNotesEntry>, String> {
        let mut notes = self.notes.clone();
        let total = self.todo.len();
        for (i, (chapter_id, title)) in self.todo.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(ai::Cancelled.to_string());
            }
            let label = format!("Reading {title} ({}/{total})", i + 1);
            let _ = tx.send(AiMessage::Status(label.clone()));
            let text = self.chapter_text(chapter_id).await?;
            let can_refilter = self
                .refilter_from
                .get(chapter_id)
                .is_some_and(|version| *version >= prompts::FIRST_WHOLE_CHAPTER_VERSION);
            // A chapter with no text gets empty notes, so it counts as done from now on.
            let fresh = if text.trim().is_empty() {
                ChapterNotes::default()
            } else if let (true, Some(existing)) = (can_refilter, self.notes.get(chapter_id)) {
                // Read whole already: minutes of reading saved by only redoing the filter.
                ChapterNotes {
                    summary: existing.summary.clone(),
                    characters: prompts::real_characters(existing.characters.clone(), title, &text),
                }
            } else {
                read_chapter(
                    self.engine.clone(),
                    title,
                    &label,
                    &text,
                    cancel.clone(),
                    tx.clone(),
                )
                .await?
            };
            save_chapter_notes(&self.db, &self.key, chapter_id, &self.model_id, &fresh).await?;
            let _ = tx.send(AiMessage::ChapterNotesSaved {
                book: self.key.clone(),
                chapter_id: chapter_id.clone(),
                notes: fresh.clone(),
            });
            notes.insert(chapter_id.clone(), fresh);
        }
        Ok(self
            .chapters
            .iter()
            .filter_map(|(id, title)| {
                let notes = notes.get(id)?;
                let has_content = !notes.summary.is_empty() || !notes.characters.is_empty();
                has_content.then(|| ChapterNotesEntry {
                    chapter_title: title.clone(),
                    notes: notes.clone(),
                })
            })
            .collect())
    }

    /// Adds the series' earlier volumes in front of this book's notes, minus anyone hidden.
    fn with_earlier(&self, read: Vec<ChapterNotesEntry>) -> Vec<ChapterNotesEntry> {
        let mut entries = self.earlier.clone();
        entries.extend(read);
        prompts::without_ignored(entries, &self.ignored)
    }
}

/// Brings chapter notes up to date, then builds a recap or who's who from them. A recap covers
/// this book; who's who follows people in from earlier volumes.
async fn write_book_note(
    plan: NotesPlan,
    kind: &'static str,
    cancel: Arc<AtomicBool>,
    tx: UnboundedSender<AiMessage>,
) -> Result<(), String> {
    let read = plan.read_missing(&cancel, &tx).await?;
    let (entries, prompt) = if kind == KIND_STORY {
        let prompt = prompts::story_so_far(&read);
        (read, prompt)
    } else {
        let entries = plan.with_earlier(read);
        let prompt = prompts::characters(&entries);
        (entries, prompt)
    };
    let last = plan.chapters.last();
    let (true, Some((up_to_chapter_id, _))) = (!entries.is_empty(), last) else {
        return Err(NOTHING_READ.to_string());
    };
    let _ = tx.send(AiMessage::Status("Writing…".to_string()));
    let reply = generate(plan.engine.clone(), prompt, cancel, tx.clone()).await?;
    let (source_id, book_id) = plan.key.clone();
    let note = BookNote {
        source_id,
        book_id,
        kind: kind.to_string(),
        up_to_chapter_id: up_to_chapter_id.clone(),
        chapters_used: entries.len(),
        content: reply.trim().to_string(),
    };
    plan.db
        .save_book_note(&note)
        .await
        .map_err(|e| e.to_string())?;
    let _ = tx.send(AiMessage::BookNoteSaved(note));
    Ok(())
}

fn profiles_by_name(notes: Vec<BookNote>) -> HashMap<String, BookNote> {
    notes
        .into_iter()
        .filter_map(|note| {
            let name = note.kind.strip_prefix(KIND_PROFILE_PREFIX)?.to_string();
            Some((name, note))
        })
        .collect()
}

/// Splits paragraph spans around character mentions. Empty when nobody is mentioned.
fn link_spans(spans: &[ReaderSpan], index: &prompts::CharacterIndex) -> Vec<LinkedSpan> {
    let mut linked = Vec::new();
    let mut any_mention = false;
    for span in spans {
        let (text, rebuild): (&str, fn(String) -> ReaderSpan) = match span {
            ReaderSpan::Text(t) => (t, ReaderSpan::Text),
            ReaderSpan::Bold(t) => (t, ReaderSpan::Bold),
            ReaderSpan::Italic(t) => (t, ReaderSpan::Italic),
            ReaderSpan::BoldItalic(t) => (t, ReaderSpan::BoldItalic),
        };
        let mut at = 0;
        for (range, name) in index.mentions(text) {
            any_mention = true;
            if range.start > at {
                linked.push(LinkedSpan {
                    span: rebuild(text[at..range.start].to_string()),
                    character: None,
                });
            }
            linked.push(LinkedSpan {
                span: rebuild(text[range.clone()].to_string()),
                character: Some(name.to_string()),
            });
            at = range.end;
        }
        if at < text.len() {
            linked.push(LinkedSpan {
                span: rebuild(text[at..].to_string()),
                character: None,
            });
        }
    }
    if any_mention { linked } else { Vec::new() }
}

/// Makes notes for a whole chapter, a part at a time if it's too long for one prompt.
pub(super) async fn read_chapter(
    engine: Engine,
    title: &str,
    label: &str,
    chapter_text: &str,
    cancel: Arc<AtomicBool>,
    tx: UnboundedSender<AiMessage>,
) -> Result<ChapterNotes, String> {
    let parts = prompts::split_chapter(chapter_text);
    let total = parts.len();
    let mut notes = Vec::with_capacity(total);
    for (i, part) in parts.into_iter().enumerate() {
        if total > 1 {
            let _ = tx.send(AiMessage::Status(format!(
                "{label}: part {} of {total}",
                i + 1
            )));
        }
        let prompt = prompts::chapter_notes(title, part);
        let reply = generate(engine.clone(), prompt, cancel.clone(), tx.clone()).await?;
        notes.push(prompts::parse_chapter_notes(&reply));
    }
    let mut combined = prompts::combine_chapter_parts(notes);
    combined.characters = prompts::real_characters(combined.characters, title, chapter_text);
    if total > 1 {
        let _ = tx.send(AiMessage::Status(format!("{label}: pulling it together")));
        let prompt = prompts::condense_summary(title, &combined.summary);
        let summary = generate(engine, prompt, cancel, tx).await?;
        combined.summary = summary.trim().to_string();
    }
    Ok(combined)
}

/// Runs one generation without streaming, for work outside the panel.
pub(super) async fn generate_text(
    engine: Engine,
    prompt: prompts::Prompt,
    cancel: Arc<AtomicBool>,
) -> Result<String, String> {
    match engine {
        Engine::Local(llm) => tokio::task::spawn_blocking(move || {
            llm.generate(
                &prompt.system,
                &prompt.user,
                prompt.max_tokens,
                &cancel,
                |_| {},
            )
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}")),
        Engine::Cloud(config) => cloud::generate(&config, &prompt, &cancel, |_| {})
            .await
            .map_err(|e| format!("{e:#}")),
    }
}

/// Runs one generation, streaming pieces as `AiMessage::Token`.
async fn generate(
    engine: Engine,
    prompt: prompts::Prompt,
    cancel: Arc<AtomicBool>,
    tx: UnboundedSender<AiMessage>,
) -> Result<String, String> {
    let emit = move |piece: &str| {
        let _ = tx.send(AiMessage::Token(piece.to_string()));
    };
    match engine {
        // llama.cpp blocks, so it gets its own thread.
        Engine::Local(llm) => tokio::task::spawn_blocking(move || {
            llm.generate(
                &prompt.system,
                &prompt.user,
                prompt.max_tokens,
                &cancel,
                emit,
            )
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string()),
        Engine::Cloud(config) => cloud::generate(&config, &prompt, &cancel, emit)
            .await
            .map_err(|e| format!("{e:#}")),
    }
}

// ----------------------------------------------------------------------
// Small view helpers
// ----------------------------------------------------------------------

fn panel_style(_: &iced::Theme) -> container::Style {
    container::Style {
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
    }
}

fn muted<'a>(content: String) -> Element<'a, Message> {
    text(content).size(12).color(theme::TEXT_SLATE_400).into()
}

fn label(content: &str) -> Element<'_, Message> {
    text(content)
        .size(10)
        .color(theme::TEXT_SLATE_400)
        .font(iced::Font {
            weight: iced::font::Weight::Bold,
            ..Default::default()
        })
        .into()
}

fn output_box(content: &str) -> Element<'_, Message> {
    container(
        scrollable(text(content).size(13).color(theme::TEXT_SLATE_200)).height(Length::Shrink),
    )
    .padding(10)
    .width(Length::Fill)
    .max_height(380.0)
    .style(|_| container::Style {
        background: Some(iced::Background::Color(theme::BG_SLATE_900)),
        border: iced::Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .into()
}

fn character_line<'a>(name: &str, note: &str) -> Element<'a, Message> {
    column![
        button(
            bold_text(name.to_string())
                .size(13)
                .color(theme::ACCENT_INDIGO_400)
        )
        .padding(0)
        .style(|_, _| button::Style::default())
        .on_press(Message::Ai(AiMessage::OpenCharacter(name.to_string()))),
        text(note.to_string()).size(12).color(theme::TEXT_SLATE_300),
    ]
    .spacing(2)
    .into()
}

fn download_progress<'a>(model: &ModelInfo, done: u64, total: u64) -> Element<'a, Message> {
    let gb = |bytes: u64| bytes as f64 / 1e9;
    column![
        muted(format!(
            "Downloading {}… {:.2} / {:.2} GB",
            model.name,
            gb(done),
            gb(total)
        )),
        row![
            progress_bar(0.0..=total.max(1) as f32, done as f32).girth(6),
            small_button("Cancel", Some(AiMessage::CancelDownload)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(6)
    .into()
}

fn backend_button<'a>(
    which: Icon,
    content: &'a str,
    selected: bool,
    backend: AiBackend,
) -> Element<'a, Message> {
    let color = if selected {
        theme::TEXT_SLATE_50
    } else {
        theme::TEXT_SLATE_400
    };
    button(icon_label(which, content, 13, color))
        .on_press(Message::Ai(AiMessage::SetBackend(backend)))
        .padding([7, 14])
        .style(move |_, status| button::Style {
            background: Some(iced::Background::Color(if selected {
                theme::ACCENT_INDIGO_MUTED
            } else if status == button::Status::Hovered {
                theme::BG_SLATE_800
            } else {
                iced::Color::TRANSPARENT
            })),
            border: iced::Border {
                color: if selected {
                    theme::ACCENT_INDIGO_500
                } else {
                    theme::BORDER_SLATE_700
                },
                width: 1.0,
                radius: theme::RADIUS.into(),
            },
            ..Default::default()
        })
        .into()
}

/// The × that closes a panel or card.
fn close_button<'a>(on_press: AiMessage) -> Element<'a, Message> {
    button(icon(Icon::Close, 15.0, theme::TEXT_SLATE_400))
        .on_press(Message::Ai(on_press))
        .padding(6)
        .style(theme::ghost_button)
        .into()
}

fn small_button<'a>(content: &str, on_press: Option<AiMessage>) -> Element<'a, Message> {
    let enabled = on_press.is_some();
    button(text(content.to_string()).size(12).color(if enabled {
        theme::TEXT_SLATE_200
    } else {
        theme::TEXT_SLATE_500
    }))
    .on_press_maybe(on_press.map(Message::Ai))
    .padding([5, 10])
    .style(|_, status| button::Style {
        background: Some(iced::Background::Color(
            if status == button::Status::Hovered {
                theme::BG_SLATE_700
            } else {
                theme::BG_SLATE_800
            },
        )),
        border: iced::Border {
            color: theme::BORDER_SLATE_700,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    })
    .into()
}

fn primary_button<'a>(content: String, on_press: Option<AiMessage>) -> Element<'a, Message> {
    button(bold_text(content).size(13).color(theme::TEXT_SLATE_50))
        .on_press_maybe(on_press.map(Message::Ai))
        .padding([8, 14])
        .style(|_, status| button::Style {
            background: Some(iced::Background::Color(match status {
                button::Status::Hovered => theme::ACCENT_INDIGO_500,
                button::Status::Disabled => theme::BG_SLATE_700,
                _ => theme::ACCENT_INDIGO_600,
            })),
            border: iced::Border {
                radius: 8.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

#[cfg(test)]
mod character_tests {
    use super::*;
    use book_core::ai::prompts::{CharacterNote, MergedCharacter};
    use book_core::models::{BaseBook, Novel};

    fn chapter(id: &str) -> Chapter {
        Chapter {
            id: id.to_string(),
            title: id.to_uppercase(),
            ..Chapter::default()
        }
    }

    fn notes(name: &str) -> ChapterNotes {
        ChapterNotes {
            summary: String::new(),
            characters: vec![CharacterNote {
                name: name.to_string(),
                note: format!("{name} note"),
                ..Default::default()
            }],
        }
    }

    /// Reading c1 of c1..c2, with Emilia noted in c1 and Felt only in the unread c2.
    fn app_with_notes() -> MyApp {
        let (mut app, _) = MyApp::new();
        let book = Book::Novel(Novel {
            base: BaseBook {
                id: "book".to_string(),
                source_id: "local".to_string(),
                ..BaseBook::default()
            },
            chapters: vec![chapter("c1"), chapter("c2")],
            ..Novel::default()
        });
        app.ai.notes_book = Some(("local".to_string(), "book".to_string()));
        app.ai.notes.insert("c1".to_string(), notes("Emilia"));
        app.ai.notes.insert("c2".to_string(), notes("Felt"));
        app.viewed_book = Some(book);
        let paragraph = ReaderBlock::Paragraph(vec![
            ReaderSpan::Text("Emilia saw ".to_string()),
            ReaderSpan::Bold("Felt run".to_string()),
        ]);
        app.active_chapter = Some((chapter("c1"), vec![paragraph]));
        app
    }

    #[test]
    fn links_names_without_changing_the_text() {
        let index = prompts::CharacterIndex::new(&[MergedCharacter {
            name: "Emilia".to_string(),
            notes: Vec::new(),
            chapters: Vec::new(),
            original: String::new(),
            gender: prompts::Gender::Unknown,
        }])
        .unwrap();
        let spans = [
            ReaderSpan::Text("Then Emilia, and ".to_string()),
            ReaderSpan::Italic("Emilia".to_string()),
        ];
        let linked = link_spans(&spans, &index);
        assert_eq!(linked.len(), 4);
        let joined: String = linked.iter().map(|l| tts_span_text(&l.span)).collect();
        assert_eq!(joined, "Then Emilia, and Emilia");
        assert_eq!(linked[1].character.as_deref(), Some("Emilia"));
        assert!(matches!(linked[3].span, ReaderSpan::Italic(_)));

        assert!(link_spans(&[ReaderSpan::Text("Nobody".to_string())], &index).is_empty());
    }

    fn tts_span_text(span: &ReaderSpan) -> &str {
        match span {
            ReaderSpan::Text(t)
            | ReaderSpan::Bold(t)
            | ReaderSpan::Italic(t)
            | ReaderSpan::BoldItalic(t) => t,
        }
    }

    #[test]
    fn only_characters_met_so_far_are_linked() {
        let mut app = app_with_notes();
        app.refresh_character_links();
        let linked: Vec<_> = app.ai.linked_blocks[0]
            .iter()
            .filter_map(|l| l.character.as_deref())
            .collect();
        assert_eq!(linked, ["Emilia"]);
    }

    #[test]
    fn card_opens_for_known_characters_and_not_for_future_ones() {
        let mut app = app_with_notes();
        app.ai.open_character = Some("Emilia".to_string());
        assert!(app.render_character_card(false).is_some());
        app.ai.open_character = Some("Felt".to_string());
        assert!(app.render_character_card(false).is_none());
    }

    fn earlier_volume_with(name: &str) -> EarlierVolumes {
        EarlierVolumes {
            exist: true,
            entries: vec![ChapterNotesEntry {
                chapter_title: "Vol. 1 · Chapter 9".to_string(),
                notes: notes(name),
            }],
            profiles: vec![BookNote {
                source_id: "local".to_string(),
                book_id: "vol-1".to_string(),
                kind: format!("{KIND_PROFILE_PREFIX}{}", name.to_lowercase()),
                up_to_chapter_id: "other-volume-chapter".to_string(),
                chapters_used: 1,
                content: "written in vol 1".to_string(),
            }],
        }
    }

    fn load_earlier(app: &mut MyApp, earlier: EarlierVolumes) {
        let _ = app.update_ai(AiMessage::NotesLoaded(Box::new(LoadedNotes {
            book: ("local".to_string(), "book".to_string()),
            notes: app.ai.notes.clone(),
            outdated: HashMap::new(),
            ignored: Vec::new(),
            story: None,
            characters: None,
            profiles: Vec::new(),
            earlier,
        })));
    }

    #[test]
    fn characters_from_earlier_volumes_are_linked_and_openable() {
        let mut app = app_with_notes();
        // "Felt" is only known from an earlier volume and from this book's unread chapter 2.
        load_earlier(&mut app, earlier_volume_with("Felt"));

        let linked: Vec<_> = app.ai.linked_blocks[0]
            .iter()
            .filter_map(|l| l.character.as_deref())
            .collect();
        assert_eq!(linked, ["Emilia", "Felt"]);

        app.ai.open_character = Some("Felt".to_string());
        assert!(app.render_character_card(false).is_some());
        // Their earlier profile counts, although it covers no chapter of this book.
        let earlier_profile = app.ai.earlier_profiles.get("felt").unwrap();
        assert_eq!(earlier_profile.content, "written in vol 1");
    }

    #[test]
    fn earlier_volumes_add_to_characters_but_not_to_this_books_recap() {
        let mut app = app_with_notes();
        load_earlier(&mut app, earlier_volume_with("Puck"));
        assert_eq!(app.known_entries().len(), 2);
        assert_eq!(app.read_entries().len(), 1);
        // Earlier first, so "latest note" and reading order stay right.
        assert_eq!(app.known_entries()[0].chapter_title, "Vol. 1 · Chapter 9");
    }

    /// An OpenAI-style server answering each request with the next reply, in order.
    async fn fake_ai(replies: &[&str]) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let responses: Vec<String> = replies
            .iter()
            .map(|reply| {
                let reply = reply.replace('\n', "\\n");
                let content = format!(r#"{{"choices":[{{"delta":{{"content":"{reply}"}}}}]}}"#);
                let body = format!("data: {content}\n\ndata: [DONE]\n\n");
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            })
            .collect();
        tokio::spawn(async move {
            for response in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0u8; 256 * 1024];
                let _ = socket.read(&mut request).await;
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.flush().await.unwrap();
            }
        });
        format!("http://{addr}/v1")
    }

    #[tokio::test]
    async fn everything_is_built_from_freshly_read_chapter_notes() {
        let path = "notes-pipeline-test.db";
        let _ = std::fs::remove_file(path);
        let db = Arc::new(
            Database::new(book_core::database::DatabaseMode::Local {
                path: path.to_string(),
            })
            .await
            .unwrap(),
        );
        let key = ("local".to_string(), "book".to_string());
        // A recap left over from the old notes.
        let stale = |content: &str| BookNote {
            source_id: key.0.clone(),
            book_id: key.1.clone(),
            kind: KIND_STORY.to_string(),
            up_to_chapter_id: "c2".to_string(),
            chapters_used: 2,
            content: content.to_string(),
        };
        db.save_book_note(&stale("old recap")).await.unwrap();

        let base_url = fake_ai(&[
            "SUMMARY:\nFelt stole a badge.\n\nCHARACTERS:\n- Felt: a thief.\n- Rom: her guardian.\n- If: a girl.",
            "The fresh recap.",
        ])
        .await;
        let plan = NotesPlan {
            engine: Engine::Cloud(CloudConfig {
                base_url,
                model: "test".to_string(),
                api_key: None,
            }),
            db: db.clone(),
            book: Book::Novel(Novel::default()),
            key: key.clone(),
            source: None,
            model_id: "test".to_string(),
            // c1's notes are current; c2's are the outdated ones with nobody in them.
            todo: vec![("c2".to_string(), "Chapter 2".to_string())],
            chapters: vec![
                ("c1".to_string(), "Chapter 1".to_string()),
                ("c2".to_string(), "Chapter 2".to_string()),
            ],
            notes: HashMap::from([
                ("c1".to_string(), notes("Emilia")),
                ("c2".to_string(), ChapterNotes::default()),
            ]),
            refilter_from: HashMap::new(),
            ignored: Vec::new(),
            earlier: Vec::new(),
            canned_text: HashMap::from([(
                "c2".to_string(),
                "If so, then Felt ran, and if asked, Felt told Rom and Rom agreed.".to_string(),
            )]),
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let cancel = Arc::new(AtomicBool::new(false));
        write_book_note(plan, KIND_STORY, cancel, tx).await.unwrap();

        // The re-read chapter's characters are stored, with no version left to redo.
        let stored = db.get_chapter_notes(&key.0, &key.1).await.unwrap();
        let names: Vec<_> = stored["c2"].characters.iter().map(|c| &c.name).collect();
        assert_eq!(names, ["Felt", "Rom"]);
        assert!(
            db.get_outdated_note_chapters(&key.0, &key.1, prompts::NOTES_VERSION)
                .await
                .unwrap()
                .is_empty()
        );

        // The recap was rebuilt on top of them, replacing the stale one.
        let recap = db
            .get_book_note(&key.0, &key.1, KIND_STORY)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(recap.content, "The fresh recap.");
        assert_eq!(recap.up_to_chapter_id, "c2");
        assert_eq!(recap.chapters_used, 2);

        // And the app is told in that order, so the UI stays in step.
        let mut order = Vec::new();
        while let Ok(message) = rx.try_recv() {
            match message {
                AiMessage::ChapterNotesSaved { .. } => order.push("notes"),
                AiMessage::BookNoteSaved(_) => order.push("recap"),
                _ => {}
            }
        }
        assert_eq!(order, ["notes", "recap"]);

        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn notes_read_whole_are_refiltered_without_asking_the_model() {
        let path = "notes-refilter-test.db";
        let _ = std::fs::remove_file(path);
        let db = Arc::new(
            Database::new(book_core::database::DatabaseMode::Local {
                path: path.to_string(),
            })
            .await
            .unwrap(),
        );
        let existing = ChapterNotes {
            summary: "Kept summary.".to_string(),
            characters: ["Felt", "If"]
                .map(|name| CharacterNote {
                    name: name.to_string(),
                    note: "x".to_string(),
                    ..Default::default()
                })
                .to_vec(),
        };
        let plan = NotesPlan {
            // Nothing listens here, so reaching the model at all would fail the job.
            engine: Engine::Cloud(CloudConfig {
                base_url: "http://127.0.0.1:9/v1".to_string(),
                model: "test".to_string(),
                api_key: None,
            }),
            db: db.clone(),
            book: Book::Novel(Novel::default()),
            key: ("local".to_string(), "book".to_string()),
            source: None,
            model_id: "test".to_string(),
            todo: vec![("c1".to_string(), "Chapter 1".to_string())],
            chapters: vec![("c1".to_string(), "Chapter 1".to_string())],
            notes: HashMap::from([("c1".to_string(), existing)]),
            refilter_from: HashMap::from([(
                "c1".to_string(),
                prompts::FIRST_WHOLE_CHAPTER_VERSION,
            )]),
            ignored: Vec::new(),
            earlier: Vec::new(),
            canned_text: HashMap::from([(
                "c1".to_string(),
                "If so, then Felt ran, and if asked, Felt agreed.".to_string(),
            )]),
        };
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let entries = plan
            .read_missing(&Arc::new(AtomicBool::new(false)), &tx)
            .await
            .unwrap();
        assert_eq!(entries[0].notes.summary, "Kept summary.");
        let names: Vec<_> = entries[0]
            .notes
            .characters
            .iter()
            .map(|c| &c.name)
            .collect();
        assert_eq!(names, ["Felt"]);

        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn hidden_characters_leave_every_list_until_restored() {
        let mut app = app_with_notes();
        app.refresh_character_links();
        assert!(!app.ai.linked_blocks.is_empty());

        app.ai.open_character = Some("Emilia".to_string());
        let _ = app.update_ai(AiMessage::IgnoreCharacter("Emilia".to_string()));
        assert!(app.ai.open_character.is_none());
        assert!(prompts::merge_characters(&app.known_entries()).is_empty());
        assert!(app.ai.linked_blocks.is_empty());
        // Hiding is about the list: the chapter's own notes stay.
        assert_eq!(app.read_entries()[0].notes.characters.len(), 1);

        let _ = app.update_ai(AiMessage::RestoreCharacter("Emilia".to_string()));
        assert_eq!(prompts::merge_characters(&app.known_entries()).len(), 1);
        assert!(!app.ai.linked_blocks.is_empty());
    }

    #[test]
    fn outdated_notes_need_reading_until_replaced() {
        let mut app = app_with_notes();
        assert!(app.chapters_needing_notes().is_empty());

        app.ai.outdated.insert("c1".to_string(), 0);
        assert_eq!(app.chapters_needing_notes().len(), 1);
        // Still shown meanwhile: old notes beat no notes.
        assert_eq!(app.read_entries().len(), 1);

        let _ = app.update_ai(AiMessage::ChapterNotesSaved {
            book: ("local".to_string(), "book".to_string()),
            chapter_id: "c1".to_string(),
            notes: notes("Puck"),
        });
        assert!(app.chapters_needing_notes().is_empty());
    }

    #[test]
    fn new_chapter_notes_discard_what_was_built_from_the_old_ones() {
        let mut app = app_with_notes();
        let built = |kind: &str| BookNote {
            source_id: "local".to_string(),
            book_id: "book".to_string(),
            kind: kind.to_string(),
            up_to_chapter_id: "c1".to_string(),
            chapters_used: 1,
            content: "text".to_string(),
        };
        app.ai.story = Some(built(KIND_STORY));
        app.ai.characters = Some(built(KIND_CHARACTERS));
        let _ = app.update_ai(AiMessage::ChapterNotesSaved {
            book: ("local".to_string(), "book".to_string()),
            chapter_id: "c1".to_string(),
            notes: notes("Puck"),
        });
        assert!(app.ai.story.is_none());
        assert!(app.ai.characters.is_none());
    }

    fn app_on_tab(view: AiView) -> MyApp {
        let mut app = app_with_notes();
        app.ai.show_panel = true;
        app.ai.view = view;
        app.ai.outdated.insert("c1".to_string(), 0);
        app
    }

    #[test]
    fn tabs_bring_themselves_up_to_date() {
        assert!(matches!(
            app_on_tab(AiView::Characters).auto_action(),
            Some(AiMessage::CatchUp)
        ));
        assert!(matches!(
            app_on_tab(AiView::Story).auto_action(),
            Some(AiMessage::BuildStory)
        ));
        // Summarizing a chapter or asking stays something you ask for.
        assert!(app_on_tab(AiView::Chapter).auto_action().is_none());
        assert!(app_on_tab(AiView::Ask).auto_action().is_none());
    }

    #[test]
    fn nothing_starts_unasked_after_stopping_or_on_a_paid_provider() {
        let mut stopped = app_on_tab(AiView::Characters);
        let _ = stopped.update_ai(AiMessage::Cancel);
        assert!(stopped.auto_action().is_none());

        let mut failed = app_on_tab(AiView::Characters);
        let _ = failed.update_ai(AiMessage::JobFinished(Err("offline".to_string())));
        assert!(failed.auto_action().is_none());

        let mut cloud = app_on_tab(AiView::Characters);
        cloud.ai.backend = AiBackend::Cloud;
        assert!(cloud.auto_action().is_none());

        let mut closed = app_on_tab(AiView::Characters);
        closed.ai.show_panel = false;
        assert!(closed.auto_action().is_none());
    }

    #[test]
    fn story_goes_stale_when_reading_moves_on() {
        let mut app = app_with_notes();
        assert!(app.story_is_stale());
        let story = |up_to: &str| BookNote {
            source_id: "local".to_string(),
            book_id: "book".to_string(),
            kind: KIND_STORY.to_string(),
            up_to_chapter_id: up_to.to_string(),
            chapters_used: 1,
            content: "recap".to_string(),
        };
        app.ai.story = Some(story("c1"));
        assert!(!app.story_is_stale());

        // Now on c2, with its notes ready: the recap ending at c1 is behind.
        app.active_chapter = Some((chapter("c2"), Vec::new()));
        assert!(app.story_is_stale());
    }

    #[test]
    fn finishing_a_profile_clears_the_writing_state() {
        let mut app = app_with_notes();
        app.ai.writing_profile = Some("emilia".to_string());
        app.ai.job = Some(AiJob::Profile);
        let _ = app.update_ai(AiMessage::JobFinished(Err("offline".to_string())));
        assert!(app.ai.writing_profile.is_none());
        assert_eq!(app.ai.error.as_deref(), Some("offline"));
    }

    #[test]
    fn saved_profiles_for_later_chapters_stay_hidden() {
        let mut app = app_with_notes();
        let profile = |up_to: &str| BookNote {
            source_id: "local".to_string(),
            book_id: "book".to_string(),
            kind: format!("{KIND_PROFILE_PREFIX}emilia"),
            up_to_chapter_id: up_to.to_string(),
            chapters_used: 1,
            content: "text".to_string(),
        };
        let _ = app.update_ai(AiMessage::BookNoteSaved(profile("c2")));
        let stored = app.ai.profiles.get("emilia");
        assert!(stored.is_some());
        assert!(app.spoiler_free(stored).is_none());
        let _ = app.update_ai(AiMessage::BookNoteSaved(profile("c1")));
        assert!(app.spoiler_free(app.ai.profiles.get("emilia")).is_some());
    }
}
