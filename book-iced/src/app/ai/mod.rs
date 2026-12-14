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
use iced::{Alignment, Element, Length, Task};

mod view;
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
            // Builds without an on-device model start on Cloud.
            backend: if ai::local::AVAILABLE {
                AiBackend::Local
            } else {
                AiBackend::Cloud
            },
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
        ai::model_info(&self.model_id)
            .or_else(|| ai::model_info(ai::DEFAULT_MODEL_ID))
            .unwrap_or(&ai::MODELS[0])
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
                match saved.model_id.filter(|id| ai::model_info(id).is_some()) {
                    Some(id) => self.ai.model_id = id,
                    // Never picked one: the default, unless a model is already downloaded and
                    // the default isn't (it changed since), so nothing new has to be fetched.
                    None => {
                        if let Some(default) = ai::model_info(ai::DEFAULT_MODEL_ID)
                            && !ai::is_model_downloaded(default)
                            && let Some(have) =
                                ai::MODELS.iter().find(|m| ai::is_model_downloaded(m))
                        {
                            self.ai.model_id = have.id.to_string();
                        }
                    }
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

#[cfg(test)]
mod tests;
