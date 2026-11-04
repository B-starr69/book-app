pub mod ai;
pub mod api;
pub mod configurable_fetcher;
pub mod configurable_parser;
pub mod database;
pub mod defaults;
pub mod epub_reader;
pub mod fetcher;
pub mod importer;
pub mod models;
pub mod platform;
pub mod secrets;
pub mod storage;
pub use configurable_parser::ConfigurableParser;
pub use database::{BookNote, Database, DatabaseMode, TursoConfig};
pub use importer::{check_for_updates, import_from_github};
pub use models::{
    BaseBook, Book, BookFormat, Chapter, GenreInfo, HomeSection, Novel, ParsedBookDetails,
    ParsedChapter, ParsedChapterInfo, SearchResult, SectionLayout, Series, Source, SourceConfig,
    SourceWithConfig, Volume, WebNovel,
};
pub use storage::{import_local_file, load_webnovel_chapter_html, save_webnovel_chapter_html};
