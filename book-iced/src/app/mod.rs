use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Element, Length, Task};
use std::sync::Arc;

use book_core::database::Database;
use book_core::models::Book;
use book_core::models::{Capability, FilterValue, FilterValues, ResultsPage};
use book_core::{HomeSection, SourceWithConfig};

use crate::helpers::{bold_text, space_y};
use crate::theme;

mod ai;
mod discover;
mod downloads;
mod library;
mod listing;
mod nav;
mod reader;
mod reader_style;
mod search;
mod settings;
mod translation;
mod tts;
mod tuning;
mod voices;

pub use reader::ReaderShortcut;
pub use reader_style::warm_up_fonts;
pub use settings::{SavedPreferences, SettingsSection};
pub use tts::{TtsPrefetch, TtsRequest};

/// Whether "Import EPUB" works here. rfd has no Android file picker; Android
/// will need its own document picker (Storage Access Framework).
pub const EPUB_IMPORT: bool = cfg!(not(target_os = "android"));

/// What startup loads before the first frame: the database, installed sources and library.
pub type InitialData = (Arc<Database>, Vec<SourceWithConfig>, Vec<Book>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Library,
    Discover,
    Search,
    Settings,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TtsState {
    Stopped,
    Playing {
        block_index: usize,
        total_blocks: usize,
    },
    Paused {
        block_index: usize,
        total_blocks: usize,
    },
}

/// Book ids are only unique within a source.
fn same_book(a: &Book, b: &Book) -> bool {
    a.id() == b.id() && a.source_id() == b.source_id()
}

#[derive(Clone)]
pub enum Message {
    DatabaseInitialized(Result<InitialData, String>),
    WindowCloseRequested(iced::window::Id),
    TabSelected(Tab),
    SettingsSectionSelected(SettingsSection),
    LoadLibrary,
    LibraryLoaded(Vec<Book>),
    LoadDiscoverData,
    /// `(source_id, sections)`
    DiscoverDataLoaded(String, Result<Vec<HomeSection>, String>),
    GithubUrlChanged(String),
    ImportSources,
    SourcesImported(Result<Vec<String>, String>),
    ImportEpub,
    EpubImported(Result<Book, String>),
    SourcesLoaded(Vec<SourceWithConfig>),
    /// "Clear cache" pressed for a source: ask before clearing.
    AskClearSourceCache(String),
    CancelClearSourceCache,
    ConfirmClearSourceCache,
    /// `(source_id, result)`
    SourceCacheCleared(String, Result<book_core::storage::ClearedCache, String>),
    SourceSelected(String),
    DiscoverSearchKeywordChanged(String),
    TriggerDiscoverSearch,
    /// Leave the search or browse listing and go back to the source's home page.
    ClearDiscoverSearch,
    /// Start (or restart, after changing filters) the selected source's browse listing.
    OpenBrowse,
    /// "See more" on a home section: browse with the section's own filters.
    BrowseSection(FilterValues),
    ToggleFilterPanel,
    /// `(listing, filter id, value)`
    SetFilter(Capability, String, FilterValue),
    /// Adds or removes one option of a multi-select filter: `(listing, filter id, option)`.
    ToggleFilterOption(Capability, String, String),
    ResetFilters(Capability),
    LoadMoreListing,
    /// `(listing generation, page, result)`
    ListingPageLoaded(u64, i32, Result<ResultsPage, String>),
    SearchKeywordChanged(String),
    TriggerSearch,
    SearchResultsLoaded(Result<Vec<book_core::SearchResult>, String>),
    BookFetched(Result<Book, String>),
    BookFetchedAndView(Result<Book, String>),
    /// A background refresh of a book already shown; dropped if it's been left since.
    BookRefreshed(Result<Book, String>),
    PreferencesLoaded(SavedPreferences),
    DismissLoadError,
    ReaderShortcut(ReaderShortcut),
    SetReaderFontSize(f32),
    LoadBookDetails(String, String),
    /// Open a volume from the series page being viewed; Back returns to it.
    OpenVolume(String),
    ViewBook(Option<Book>),
    ChaptersPageFetched(
        String,
        String,
        i32,
        Result<Vec<book_core::models::Chapter>, String>,
    ),
    /// Carries the chain's generation; stale chains stop when it no longer matches.
    FetchNextDiscoverBook(u64),
    /// `(generation, book_id, result)`
    DiscoverBookFetched(u64, String, Result<Book, String>),
    /// `(source_id, books)`
    FreshCachedBooksLoaded(String, Result<Vec<Book>, String>),
    /// Check every web novel in the library for new chapters.
    CheckForUpdates,
    /// `(check generation, book title, result)`
    BookChecked(u64, String, Result<book_core::api::ChapterUpdate, String>),
    ToggleLibraryStatus(String, String, bool),
    LibraryStatusUpdated(String, String, bool, Result<(), String>),
    LoadChapter(String, String, bool),
    ChapterLoaded(String, String, String, Result<String, String>),
    CloseReader,
    DatabaseUpdated,
    ForceSyncBook(String),
    ToggleBookMenu,
    ReaderScrolled(iced::widget::scrollable::Viewport),
    ImageDownloaded(Result<std::path::PathBuf, String>),
    SelectTtsProvider(crate::tts_manager::TtsProvider),
    SelectTtsVoice(crate::tts_manager::TtsVoiceOption),
    SelectTtsSpeed(f32),
    TestTtsVoice,
    StartTts,
    PauseTts,
    ResumeTts,
    StopTts,
    TtsGoBack,
    TtsGoForward,
    ToggleTtsPanel,
    CloseTtsPanel,
    SpeakNextBlock(usize, usize),
    Ai(ai::AiMessage),
    Voices(voices::VoiceMessage),
    Storage(downloads::StorageMessage),
    Translation(translation::TranslationMessage),
    ReaderStyle(reader_style::ReaderStyleMessage),
    TtsBlockFinished {
        generation: usize,
        block: usize,
        /// False when the clip was interrupted rather than played to the end.
        completed: bool,
        prefetch: Option<TtsPrefetch>,
    },
}

pub struct MyApp {
    pub active_tab: Tab,
    pub settings_section: SettingsSection,
    pub sources: Vec<SourceWithConfig>,
    pub discover_sections: Vec<HomeSection>,
    pub books: Vec<Book>,
    pub is_loading_library: bool,
    /// The library update check in progress, if any.
    pub update_check: Option<library::UpdateCheck>,
    /// Bumped per check so results from an earlier one are ignored.
    pub update_generation: u64,
    /// How the last update check went, shown under the library header.
    pub update_summary: Option<String>,
    pub is_loading_discover: bool,
    pub database: Option<Arc<Database>>,
    pub database_error: Option<String>,
    pub github_url: String,
    pub import_status: Option<Result<String, String>>,
    pub is_importing: bool,
    /// Source whose "Clear cache" awaits confirmation.
    pub clear_cache_confirm: Option<String>,
    /// Source whose cache is being cleared.
    pub clearing_cache: Option<String>,
    /// Outcome of the last cache clear, by source id.
    pub cache_status: Option<(String, Result<String, String>)>,
    pub selected_source_id: Option<String>,
    pub discover_keyword: String,
    /// The search or browse results replacing the home page, if any.
    pub discover_listing: Option<listing::Listing>,
    pub listing_generation: u64,
    /// The user's filter choices for the selected source, by filter id.
    pub search_filters: FilterValues,
    pub browse_filters: FilterValues,
    /// Discover shows the browse filter sheet instead of results.
    pub show_filter_panel: bool,
    pub search_keyword: String,
    pub search_results: Option<Vec<book_core::SearchResult>>,
    pub is_searching: bool,
    pub discover_error: Option<String>,
    pub search_error: Option<String>,
    pub viewed_book: Option<Book>,
    /// The series page a volume was opened from, restored by Back.
    pub parent_series: Option<Book>,
    pub discover_fetch_queue: Vec<String>,
    /// Source the queued ids belong to, captured when the queue was filled.
    pub discover_fetch_source: Option<SourceWithConfig>,
    /// Bumped whenever a new background chain starts, so only one runs at a time.
    pub discover_fetch_generation: u64,
    /// Extra delay after the source rate-limited us (429); 0 when not backing off.
    pub discover_backoff_ms: u64,
    pub active_chapter: Option<(
        book_core::models::Chapter,
        Vec<crate::html_parser::ReaderBlock>,
    )>,
    pub is_loading_chapter: bool,
    /// Why the last book or chapter failed to load, until dismissed.
    pub load_error: Option<String>,
    pub reader_font_size: f32,
    /// Font, page colours and layout of the reader.
    pub reader_style: reader_style::ReaderStyle,
    pub show_reader_settings: bool,
    /// Height of the reader's text area, for scrolling a page at a time.
    pub reader_viewport_height: f32,
    pub loading_text: Option<String>,
    pub show_book_menu: bool,
    pub tts_provider: crate::tts_manager::TtsProvider,
    pub tts_manager: Option<crate::tts_manager::TtsManager>,
    /// Audio for the upcoming block, synthesized while the current one plays.
    pub tts_prefetch: Option<TtsPrefetch>,
    pub tts_voices: Vec<crate::tts_manager::TtsVoiceOption>,
    pub selected_tts_voice: crate::tts_manager::TtsVoiceOption,
    pub selected_tts_speed: f32,
    /// Offline voice last chosen for each language (ISO 639-1 → voice id).
    pub tts_voices_by_language: std::collections::BTreeMap<String, String>,
    /// Language detected for the open chapter when read-aloud last started.
    pub tts_chapter_language: Option<String>,
    pub voice_library: voices::VoiceLibrary,
    pub storage: downloads::StorageState,
    pub translation: translation::TranslationState,
    pub tts_state: TtsState,
    pub active_tts_block: Option<usize>,
    pub show_tts_panel: bool,
    pub tts_generation: usize,
    pub ai: ai::AiState,
}

fn render_load_error(err: &str) -> Element<'_, Message> {
    container(
        row![
            text(format!("Couldn't load that: {err}"))
                .size(13)
                .color(theme::TEXT_SLATE_50)
                .width(Length::Fill),
            button(bold_text("Dismiss").size(12).color(theme::TEXT_SLATE_50))
                .on_press(Message::DismissLoadError)
                .style(|_, _| button::Style {
                    background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                    border: iced::Border {
                        radius: 8.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(10)
    .style(|_| container::Style {
        background: Some(iced::Background::Color(theme::ERROR_RED)),
        ..Default::default()
    })
    .into()
}

impl MyApp {
    pub fn new() -> (Self, Task<Message>) {
        let app = Self {
            database: None,
            database_error: None,
            sources: Vec::new(),
            active_tab: Tab::Library,
            settings_section: SettingsSection::default(),
            books: Vec::new(),
            is_loading_library: false,
            update_check: None,
            update_generation: 0,
            update_summary: None,
            is_loading_discover: false,
            discover_sections: Vec::new(),
            github_url: String::new(),
            import_status: None,
            is_importing: false,
            clear_cache_confirm: None,
            clearing_cache: None,
            cache_status: None,
            selected_source_id: None,
            discover_keyword: String::new(),
            discover_listing: None,
            listing_generation: 0,
            search_filters: FilterValues::new(),
            browse_filters: FilterValues::new(),
            show_filter_panel: false,
            search_keyword: String::new(),
            search_results: None,
            is_searching: false,
            discover_error: None,
            search_error: None,
            viewed_book: None,
            parent_series: None,
            discover_fetch_queue: Vec::new(),
            discover_fetch_source: None,
            discover_fetch_generation: 0,
            discover_backoff_ms: 0,
            active_chapter: None,
            is_loading_chapter: false,
            load_error: None,
            reader_font_size: reader::DEFAULT_FONT_SIZE,
            reader_style: Default::default(),
            show_reader_settings: false,
            reader_viewport_height: 600.0,
            loading_text: None,
            show_book_menu: false,
            tts_provider: crate::tts_manager::TtsProvider::OnDevice,
            tts_manager: None,
            tts_prefetch: None,
            tts_voices: Vec::new(),
            selected_tts_voice: crate::tts_manager::TtsVoiceOption {
                id: String::new(),
                name: "No voice installed".to_string(),
                language: None,
            },
            selected_tts_speed: 1.0,
            tts_voices_by_language: Default::default(),
            tts_chapter_language: None,
            voice_library: Default::default(),
            storage: Default::default(),
            translation: Default::default(),
            tts_state: TtsState::Stopped,
            active_tts_block: None,
            show_tts_panel: false,
            tts_generation: 0,
            ai: ai::AiState::default(),
        };

        let task = Task::perform(
            async {
                let db = Database::open_local()
                    .await
                    .map_err(|e| format!("Failed to open local database: {e}"))?;
                let sources = db.get_sources().await.unwrap_or_default();
                let library_books = db.get_library_books().await.unwrap_or_default();
                Ok((Arc::new(db), sources, library_books))
            },
            Message::DatabaseInitialized,
        );

        (app, task)
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::DatabaseInitialized(Err(err)) => {
                eprintln!("{err}");
                self.database_error = Some(err);
                Task::none()
            }
            Message::DatabaseInitialized(Ok((db, sources, books))) => {
                self.database = Some(db);
                self.sources = sources;
                self.books = books;
                // Discover only lists online sources, so start on the first of those.
                self.selected_source_id = self
                    .sources
                    .iter()
                    .find(|s| s.source.id != "local")
                    .or(self.sources.first())
                    .map(|s| s.source.id.clone());
                Task::batch([
                    self.load_ai_settings(),
                    self.load_preferences(),
                    self.load_translation_settings(),
                ])
            }
            Message::TabSelected(tab) => {
                self.active_tab = tab;
                self.viewed_book = None; // Reset detail page when switching tabs
                self.parent_series = None;
                self.load_error = None;
                match tab {
                    Tab::Library if self.books.is_empty() => Task::done(Message::LoadLibrary),
                    Tab::Discover if self.discover_sections.is_empty() => {
                        Task::done(Message::LoadDiscoverData)
                    }
                    Tab::Settings => {
                        Task::batch([self.open_voice_library(), self.refresh_storage()])
                    }
                    _ => Task::none(),
                }
            }
            Message::SettingsSectionSelected(section) => {
                self.settings_section = section;
                Task::none()
            }
            Message::Ai(message) => self.update_ai(message),
            Message::Voices(message) => self.update_voices(message),
            Message::Storage(message) => self.update_storage(message),
            Message::Translation(message) => self.update_translation(message),
            Message::ReaderStyle(message) => self.update_reader_style(message),
            Message::WindowCloseRequested(id) => {
                if let Some(manager) = &self.tts_manager {
                    manager.stop();
                }
                match self.save_reading_progress() {
                    Some(save) => {
                        Task::perform(save, |_| ()).then(move |_| iced::window::close(id))
                    }
                    None => iced::window::close(id),
                }
            }
            Message::DatabaseUpdated => Task::none(),
            Message::DismissLoadError => {
                self.load_error = None;
                Task::none()
            }
            m @ (Message::LoadLibrary
            | Message::LibraryLoaded(..)
            | Message::ToggleLibraryStatus(..)
            | Message::LibraryStatusUpdated(..)
            | Message::ImportEpub
            | Message::EpubImported(..)
            | Message::ViewBook(..)
            | Message::LoadBookDetails(..)
            | Message::OpenVolume(..)
            | Message::BookFetched(..)
            | Message::BookFetchedAndView(..)
            | Message::BookRefreshed(..)
            | Message::ChaptersPageFetched(..)
            | Message::ForceSyncBook(..)
            | Message::ToggleBookMenu
            | Message::CheckForUpdates
            | Message::BookChecked(..)) => self.update_library(m),
            m @ (Message::LoadDiscoverData
            | Message::DiscoverDataLoaded(..)
            | Message::FreshCachedBooksLoaded(..)
            | Message::FetchNextDiscoverBook(..)
            | Message::DiscoverBookFetched(..)
            | Message::SourceSelected(..)
            | Message::DiscoverSearchKeywordChanged(..)
            | Message::TriggerDiscoverSearch
            | Message::ClearDiscoverSearch) => self.update_discover(m),
            m @ (Message::OpenBrowse
            | Message::BrowseSection(..)
            | Message::ToggleFilterPanel
            | Message::SetFilter(..)
            | Message::ToggleFilterOption(..)
            | Message::ResetFilters(..)
            | Message::LoadMoreListing
            | Message::ListingPageLoaded(..)) => self.update_listing(m),
            m @ (Message::SearchKeywordChanged(..)
            | Message::TriggerSearch
            | Message::SearchResultsLoaded(..)) => self.update_search(m),
            m @ (Message::GithubUrlChanged(..)
            | Message::ImportSources
            | Message::SourcesImported(..)
            | Message::SourcesLoaded(..)
            | Message::AskClearSourceCache(..)
            | Message::CancelClearSourceCache
            | Message::ConfirmClearSourceCache
            | Message::SourceCacheCleared(..)
            | Message::PreferencesLoaded(..)) => self.update_settings(m),
            m @ (Message::LoadChapter(..)
            | Message::ChapterLoaded(..)
            | Message::ReaderScrolled(..)
            | Message::CloseReader
            | Message::ReaderShortcut(..)
            | Message::SetReaderFontSize(..)
            | Message::ImageDownloaded(..)) => self.update_reader(m),
            m @ (Message::SelectTtsProvider(..)
            | Message::SelectTtsVoice(..)
            | Message::SelectTtsSpeed(..)
            | Message::TestTtsVoice
            | Message::StartTts
            | Message::PauseTts
            | Message::ResumeTts
            | Message::StopTts
            | Message::TtsGoBack
            | Message::TtsGoForward
            | Message::ToggleTtsPanel
            | Message::CloseTtsPanel
            | Message::SpeakNextBlock(..)
            | Message::TtsBlockFinished { .. }) => self.update_tts(m),
        }
    }

    /// The source chosen in Discover, falling back to the first one installed.
    pub(super) fn selected_source(&self) -> Option<&SourceWithConfig> {
        self.sources
            .iter()
            .find(|s| Some(&s.source.id) == self.selected_source_id.as_ref())
            .or_else(|| self.sources.first())
    }

    pub fn subscription(&self) -> iced::Subscription<Message> {
        let close = iced::window::close_requests().map(Message::WindowCloseRequested);
        if self.active_chapter.is_some() && !self.is_loading_chapter {
            iced::Subscription::batch([
                close,
                iced::event::listen_with(reader::reader_shortcut_event),
            ])
        } else {
            close
        }
    }

    /// Persists the scroll position of the open chapter, if any.
    pub(super) fn save_reading_progress(
        &self,
    ) -> Option<impl std::future::Future<Output = ()> + use<>> {
        let (chapter, _) = self.active_chapter.as_ref()?;
        let book = self.viewed_book.as_ref()?;
        let db = Arc::clone(self.database.as_ref()?);
        let book_id = book.id().to_string();
        let source_id = book.source_id().to_string();
        let chapter_id = chapter.id.clone();
        let progress = chapter.progress;
        Some(async move {
            if let Err(e) = db
                .update_chapter_progress(&book_id, &source_id, &chapter_id, progress)
                .await
            {
                eprintln!("Failed to save reading progress: {e}");
            }
        })
    }

    pub fn view(&self) -> Element<'_, Message> {
        iced::widget::responsive(move |size| {
            let is_mobile = size.width < 768.0;
            // The banner goes below the page so showing it doesn't reset the page's scroll.
            let mut page = column![self.view_with_size(size, is_mobile)];
            if let Some(err) = self
                .load_error
                .as_ref()
                .filter(|_| !self.is_loading_chapter)
            {
                page = page.push(render_load_error(err));
            }
            page.into()
        })
        .into()
    }

    fn view_with_size(&self, size: iced::Size, is_mobile: bool) -> Element<'_, Message> {
        if let Some(err) = &self.database_error {
            container(
                column![
                    bold_text("Couldn't open your library")
                        .size(20)
                        .color(theme::TEXT_SLATE_50),
                    space_y(12.0),
                    text(err).size(14).color(theme::TEXT_SLATE_400),
                ]
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_950)),
                ..Default::default()
            })
            .into()
        } else if self.is_loading_chapter {
            let label = self.loading_text.as_deref().unwrap_or("Loading content...");
            container(
                column![
                    bold_text(label).size(20).color(theme::TEXT_SLATE_50),
                    space_y(12.0),
                    text("Fetching page from web novel source")
                        .size(14)
                        .color(theme::TEXT_SLATE_400),
                ]
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_950)),
                ..Default::default()
            })
            .into()
        } else if let Some((chapter, content)) = &self.active_chapter {
            self.render_reader(chapter, content, is_mobile, size)
        } else if let Some(book) = &self.viewed_book {
            self.render_book_detail(book, is_mobile)
        } else if is_mobile {
            // MOBILE SHELL: Top Header + Scrollable Main Content + Bottom Nav Bar
            let top_bar = self.render_mobile_header();
            let tab_content = match self.active_tab {
                Tab::Library => self.render_library(true),
                Tab::Discover => self.render_discover(true),
                Tab::Search => self.render_search(true),
                Tab::Settings => self.render_settings(true),
            };
            let main_content = container(tab_content)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(iced::Padding {
                    top: 12.0,
                    right: 12.0,
                    bottom: 8.0,
                    left: 12.0,
                })
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(theme::BG_SLATE_900)),
                    ..Default::default()
                });
            let bottom_bar = self.render_mobile_bottom_bar();

            column![top_bar, main_content, bottom_bar]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            // PC / DESKTOP SHELL: Left Sidebar + Main Content
            let sidebar = self.render_desktop_sidebar();
            let tab_content = match self.active_tab {
                Tab::Library => self.render_library(false),
                Tab::Discover => self.render_discover(false),
                Tab::Search => self.render_search(false),
                Tab::Settings => self.render_settings(false),
            };
            let main_content = container(tab_content)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(24)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(theme::BG_SLATE_900)),
                    ..Default::default()
                });

            row![sidebar, main_content].into()
        }
    }
}
