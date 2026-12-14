use crate::ai::prompts::{ChapterNotes, ChapterNotesEntry, NOTES_VERSION};
use crate::models::{
    BaseBook, Book, BookFormat, Chapter, Novel, Repository, Series, Source, SourceType,
    SourceWithConfig, Volume, WebNovel,
};
use crate::platform;
use crate::storage;
use chrono::Utc;
use libsql::{params, Builder, Connection, Database as LibsqlDatabase};
use std::collections::HashMap;

/// A stored book-level assistant result ("story" recap or "characters" list).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookNote {
    pub source_id: String,
    pub book_id: String,
    pub kind: String,
    /// The last chapter the note covers.
    pub up_to_chapter_id: String,
    /// How many chapter notes went into it.
    pub chapters_used: usize,
    pub content: String,
}

/// What the assistant knows from the volumes before one in its series, oldest first.
#[derive(Debug, Clone, Default)]
pub struct EarlierVolumes {
    /// Whether any come before it, noted or not.
    pub exist: bool,
    pub entries: Vec<ChapterNotesEntry>,
    pub profiles: Vec<BookNote>,
}

// =========================================================================
// Connection helpers
// =========================================================================
pub struct TursoConfig {
    pub url: String,
    pub auth_token: String,
}

pub enum DatabaseMode {
    Local {
        path: String,
    },
    Remote(TursoConfig),
    RemoteReplica {
        local_path: String,
        remote: TursoConfig,
    },
}

// =========================================================================
// Database
// =========================================================================
pub struct Database {
    _db: LibsqlDatabase,
    conn: Connection,
    /// Held for the whole of a `BEGIN … COMMIT`. Every task shares `conn`, so without
    /// it two concurrent saves interleave and SQLite rejects the nested `BEGIN`.
    tx_lock: tokio::sync::Mutex<()>,
}

impl Database {
    pub async fn open_local() -> Result<Self, libsql::Error> {
        let path = platform::get_db_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        Self::new(DatabaseMode::Local {
            path: path.to_string_lossy().into_owned(),
        })
        .await
    }

    pub async fn new(mode: DatabaseMode) -> Result<Self, libsql::Error> {
        let db = match mode {
            DatabaseMode::Local { path } => Builder::new_local(path).build().await?,
            DatabaseMode::Remote(cfg) => {
                Builder::new_remote(cfg.url, cfg.auth_token).build().await?
            }
            DatabaseMode::RemoteReplica { local_path, remote } => {
                Builder::new_remote_replica(local_path, remote.url, remote.auth_token)
                    .build()
                    .await?
            }
        };

        let conn = db.connect()?;
        conn.execute_batch("PRAGMA foreign_keys = ON;").await?;

        let instance = Database {
            _db: db,
            conn,
            tx_lock: tokio::sync::Mutex::new(()),
        };
        instance.init_schema().await?;
        instance.seed_local_source().await?;
        Ok(instance)
    }

    // ------------------------------------------------------------------
    // Schema
    // ------------------------------------------------------------------
    async fn init_schema(&self) -> Result<(), libsql::Error> {
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS repositories (
                id TEXT PRIMARY KEY, url TEXT NOT NULL UNIQUE, display_name TEXT NOT NULL,
                last_synced_commit TEXT, last_checked_timestamp INTEGER NOT NULL);",
            )
            .await?;

        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS sources (
                id TEXT PRIMARY KEY, repo_id TEXT, url TEXT NOT NULL, icon_url TEXT,
                cover_url_pattern TEXT, name TEXT NOT NULL, description TEXT, config TEXT,
                default_format TEXT NOT NULL DEFAULT 'web_novel',
                FOREIGN KEY (repo_id) REFERENCES repositories (id) ON DELETE SET NULL);",
            )
            .await?;

        // FIX: Removed `genres TEXT` column to enforce proper normalization
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS books (
                id TEXT, source_id TEXT NOT NULL,
                in_library BOOLEAN NOT NULL DEFAULT 0, title TEXT, author TEXT, cover_url TEXT,
                rating REAL, status TEXT, summary TEXT, last_synced INTEGER,
                last_read_timestamp INTEGER DEFAULT 0,
                PRIMARY KEY (source_id, id),
                FOREIGN KEY (source_id) REFERENCES sources (id) ON DELETE CASCADE);",
            )
            .await?;

        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS novels (
                book_id TEXT NOT NULL, source_id TEXT NOT NULL, format TEXT NOT NULL,
                file_path TEXT, download_url TEXT,
                progress REAL NOT NULL DEFAULT 0.0,
                PRIMARY KEY (source_id, book_id),
                FOREIGN KEY (source_id, book_id) REFERENCES books (source_id, id) ON DELETE CASCADE);",
        ).await?;

        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS webnovels (
                book_id TEXT NOT NULL, source_id TEXT NOT NULL, chapters_count INTEGER NOT NULL DEFAULT 0,
                chapters_path TEXT NOT NULL,
                PRIMARY KEY (source_id, book_id),
                FOREIGN KEY (source_id, book_id) REFERENCES books (source_id, id) ON DELETE CASCADE);",
        ).await?;

        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS series (
                id TEXT NOT NULL, source_id TEXT NOT NULL, title TEXT NOT NULL,
                author TEXT NOT NULL DEFAULT '', description TEXT, cover_url TEXT,
                PRIMARY KEY (source_id, id),
                FOREIGN KEY (source_id) REFERENCES sources (id) ON DELETE CASCADE);

                CREATE TABLE IF NOT EXISTS volumes (
                id TEXT NOT NULL, source_id TEXT NOT NULL, book_id TEXT NOT NULL,
                series_id TEXT, title TEXT NOT NULL DEFAULT '', number INTEGER,
                PRIMARY KEY (source_id, id),
                UNIQUE (source_id, book_id),
                FOREIGN KEY (source_id, book_id) REFERENCES books (source_id, id) ON DELETE CASCADE,
                FOREIGN KEY (source_id, series_id) REFERENCES series (source_id, id) ON DELETE SET NULL);",
            )
            .await?;

        self.migrate_domain_schema().await?;
        if !self.column_exists("novels", "download_url").await? {
            self.conn
                .execute_batch("ALTER TABLE novels ADD COLUMN download_url TEXT;")
                .await?;
        }
        if !self.column_exists("webnovels", "new_chapters").await? {
            self.conn
                .execute_batch(
                    "ALTER TABLE webnovels ADD COLUMN new_chapters INTEGER NOT NULL DEFAULT 0;",
                )
                .await?;
        }
        if !self.column_exists("books", "extra").await? {
            self.conn
                .execute_batch("ALTER TABLE books ADD COLUMN extra TEXT;")
                .await?;
        }
        if !self.column_exists("webnovels", "is_series").await? {
            self.conn
                .execute_batch(
                    "ALTER TABLE webnovels ADD COLUMN is_series BOOLEAN NOT NULL DEFAULT 0;",
                )
                .await?;
        }

        // FIX: Restored proper normalized tables for Genres
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS genres (
                id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE);",
            )
            .await?;

        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS book_genres (
                book_id TEXT NOT NULL, source_id TEXT NOT NULL, genre_id TEXT NOT NULL,
                PRIMARY KEY (source_id, book_id, genre_id),
                FOREIGN KEY (source_id, book_id) REFERENCES books (source_id, id) ON DELETE CASCADE,
                FOREIGN KEY (genre_id) REFERENCES genres (id) ON DELETE CASCADE);",
            )
            .await?;

        self.conn
            .execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_books_library ON books(in_library);
             CREATE INDEX IF NOT EXISTS idx_novels_format ON novels(format);
                CREATE INDEX IF NOT EXISTS idx_chapters_volume ON chapters(source_id, volume_id, chapter_order);
                CREATE INDEX IF NOT EXISTS idx_volumes_series ON volumes(source_id, series_id);
                CREATE INDEX IF NOT EXISTS idx_sources_repo ON sources(repo_id);",
            )
            .await?;

        // Reading-assistant output and simple key/value app settings.
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS ai_chapter_notes (
                source_id TEXT NOT NULL, book_id TEXT NOT NULL, chapter_id TEXT NOT NULL,
                model_id TEXT NOT NULL, summary TEXT NOT NULL, characters TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (source_id, book_id, chapter_id));
             CREATE TABLE IF NOT EXISTS ai_book_notes (
                source_id TEXT NOT NULL, book_id TEXT NOT NULL, kind TEXT NOT NULL,
                up_to_chapter_id TEXT NOT NULL, chapters_used INTEGER NOT NULL,
                content TEXT NOT NULL, created_at INTEGER NOT NULL,
                PRIMARY KEY (source_id, book_id, kind));
             CREATE TABLE IF NOT EXISTS app_settings (
                key TEXT PRIMARY KEY, value TEXT NOT NULL);",
            )
            .await?;
        self.conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS ai_ignored_characters (
                source_id TEXT NOT NULL, book_id TEXT NOT NULL, name TEXT NOT NULL,
                PRIMARY KEY (source_id, book_id, name));
             CREATE TABLE IF NOT EXISTS translations (
                source_id TEXT NOT NULL, book_id TEXT NOT NULL, chapter_id TEXT NOT NULL,
                language TEXT NOT NULL, engine_id TEXT NOT NULL, blocks TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                PRIMARY KEY (source_id, book_id, chapter_id, language));
             CREATE TABLE IF NOT EXISTS translation_glossary (
                source_id TEXT NOT NULL, book_id TEXT NOT NULL, language TEXT NOT NULL,
                term TEXT NOT NULL, translation TEXT NOT NULL,
                gender TEXT NOT NULL DEFAULT 'unknown', edited INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (source_id, book_id, language, term));",
            )
            .await?;
        // Entries from before the reader was asked to check new ones count as checked.
        if !self
            .column_exists("translation_glossary", "unchecked")
            .await?
        {
            self.conn
                .execute_batch(
                    "ALTER TABLE translation_glossary
                     ADD COLUMN unchecked INTEGER NOT NULL DEFAULT 0;
                     ALTER TABLE translation_glossary
                     ADD COLUMN context TEXT NOT NULL DEFAULT '';",
                )
                .await?;
        }
        // Notes from before versioning stay readable and simply count as version 0.
        if !self
            .column_exists("ai_chapter_notes", "notes_version")
            .await?
        {
            self.conn
                .execute_batch(
                    "ALTER TABLE ai_chapter_notes
                     ADD COLUMN notes_version INTEGER NOT NULL DEFAULT 0;",
                )
                .await?;
        }

        Ok(())
    }

    async fn table_exists(&self, table: &str) -> Result<bool, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![table.to_string()],
            )
            .await?;
        Ok(rows.next().await?.is_some())
    }

    async fn column_exists(&self, table: &str, column: &str) -> Result<bool, libsql::Error> {
        let mut rows = self
            .conn
            .query(&format!("PRAGMA table_info({})", table), ())
            .await?;
        while let Some(row) = rows.next().await? {
            if row.get::<String>(1)? == column {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn volume_id_for_book(
        &self,
        book_id: &str,
        source_id: &str,
    ) -> Result<String, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT id FROM volumes WHERE source_id = ?1 AND book_id = ?2",
                params![source_id.to_string(), book_id.to_string()],
            )
            .await?;
        if let Some(row) = rows.next().await? {
            return row.get(0);
        }
        Ok(book_id.to_string())
    }

    /// Upgrade the pre-series schema without dropping any user data.
    async fn migrate_domain_schema(&self) -> Result<(), libsql::Error> {
        // Every existing book is a volume until the user/source supplies
        // explicit series metadata.  This is lossless and keeps old IDs.
        self.conn
            .execute(
                "INSERT OR IGNORE INTO volumes (id, source_id, book_id, title)
                 SELECT id, source_id, id, COALESCE(title, '') FROM books",
                (),
            )
            .await?;

        if !self.table_exists("chapters").await? {
            self.conn
                .execute_batch(
                    "CREATE TABLE chapters (
                    id TEXT NOT NULL, volume_id TEXT NOT NULL, source_id TEXT NOT NULL,
                    title TEXT, file_path TEXT, date INTEGER, chapter_order INTEGER NOT NULL DEFAULT 0,
                    progress REAL DEFAULT 0.0, last_read INTEGER DEFAULT 0,
                    PRIMARY KEY (source_id, volume_id, id),
                    FOREIGN KEY (source_id, volume_id) REFERENCES volumes (source_id, id) ON DELETE CASCADE);",
                )
                .await?;
            return Ok(());
        }

        // The old table used book_id and referenced webnovels, which rejected
        // local EPUB chapters.  Rebuild it with a volume FK and copy all rows.
        if !self.column_exists("chapters", "volume_id").await? {
            self.conn
                .execute_batch("PRAGMA foreign_keys = OFF;")
                .await?;
            let migration = self
                .conn
                .execute_batch(
                    "CREATE TABLE chapters_new (
                        id TEXT NOT NULL, volume_id TEXT NOT NULL, source_id TEXT NOT NULL,
                        title TEXT, file_path TEXT, date INTEGER,
                        chapter_order INTEGER NOT NULL DEFAULT 0,
                        progress REAL DEFAULT 0.0, last_read INTEGER DEFAULT 0,
                        PRIMARY KEY (source_id, volume_id, id),
                        FOREIGN KEY (source_id, volume_id) REFERENCES volumes (source_id, id) ON DELETE CASCADE);
                     INSERT OR IGNORE INTO chapters_new
                        (id, volume_id, source_id, title, file_path, date, progress, last_read)
                        SELECT id, book_id, source_id, title, file_path, date, progress, last_read
                        FROM chapters;
                     DROP TABLE chapters;
                     ALTER TABLE chapters_new RENAME TO chapters;
                     PRAGMA foreign_keys = ON;",
                )
                .await;
            if migration.is_err() {
                let _ = self.conn.execute_batch("PRAGMA foreign_keys = ON;").await;
            }
            migration?;
        }

        Ok(())
    }

    async fn seed_local_source(&self) -> Result<(), libsql::Error> {
        self.conn.execute(
            "INSERT OR IGNORE INTO sources (id, repo_id, url, icon_url, cover_url_pattern, name, description, config, default_format)
             VALUES ('local', NULL, '', NULL, '', 'Local Library', 'Locally imported books', '{}', 'epub')", ()
        ).await?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Repositories
    // ------------------------------------------------------------------
    pub async fn save_repository(&self, repo: &Repository) -> Result<(), libsql::Error> {
        let repo = repo.clone();
        self.conn.execute(
            "INSERT OR REPLACE INTO repositories (id, url, display_name, last_synced_commit, last_checked_timestamp)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![repo.id, repo.url, repo.display_name, repo.last_synced_commit, repo.last_checked_timestamp],
        ).await?;
        Ok(())
    }

    pub async fn get_repository(&self, id: &str) -> Result<Option<Repository>, libsql::Error> {
        let mut rows = self.conn.query(
            "SELECT id, url, display_name, last_synced_commit, last_checked_timestamp FROM repositories WHERE id = ?1",
            params![id.to_string()],
        ).await?;

        if let Some(row) = rows.next().await? {
            return Ok(Some(Repository {
                id: row.get(0)?,
                url: row.get(1)?,
                display_name: row.get(2)?,
                last_synced_commit: row.get(3)?,
                last_checked_timestamp: row.get(4)?,
            }));
        }
        Ok(None)
    }

    // ------------------------------------------------------------------
    // Books — private helpers
    // ------------------------------------------------------------------
    fn parse_book_format(s: &str) -> BookFormat {
        match s {
            "mobi" => BookFormat::Mobi,
            "pdf" => BookFormat::Pdf,
            _ => BookFormat::Epub,
        }
    }

    fn book_format_str(f: &BookFormat) -> &'static str {
        match f {
            BookFormat::Epub => "epub",
            BookFormat::Mobi => "mobi",
            BookFormat::Pdf => "pdf",
        }
    }

    fn source_format(f: &SourceType) -> &'static str {
        match f {
            SourceType::WebNovel => "web_novel",
            SourceType::Novel => "novel",
        }
    }

    /// Build a Book from a libsql Row.
    /// Column order: the legacy book/variant columns followed by volume
    /// metadata at 16..19.
    fn row_to_book(row: &libsql::Row) -> Result<Book, libsql::Error> {
        let base = BaseBook {
            id: row.get(0)?,
            source_id: row.get(1)?,
            in_library: row.get(2)?,
            title: row.get::<Option<String>>(3)?.unwrap_or_default(),
            author: row.get::<Option<String>>(4)?.unwrap_or_default(),
            cover_url: row.get::<Option<String>>(5)?.unwrap_or_default(),
            rating: row.get::<Option<f64>>(6)?.unwrap_or(0.0) as f32,
            status: row.get::<Option<String>>(7)?.unwrap_or_default(),
            genres: Vec::new(), // Populated out-of-band by query wrappers
            // JSON list of InfoField; unreadable or missing data just means no extras.
            extra: row
                .get::<Option<String>>(23)?
                .and_then(|json| serde_json::from_str(&json).ok())
                .unwrap_or_default(),
            summary: row.get::<Option<String>>(9)?.unwrap_or_default(),
            last_synced: row.get::<Option<i64>>(10)?,
            last_read_timestamp: row.get::<Option<i64>>(11)?.unwrap_or(0),
        };

        let volume = Volume {
            id: row
                .get::<Option<String>>(19)?
                .unwrap_or_else(|| base.id.clone()),
            source_id: base.source_id.clone(),
            series_id: row.get::<Option<String>>(16)?,
            title: row
                .get::<Option<String>>(17)?
                .unwrap_or_else(|| base.title.clone()),
            number: row.get::<Option<i64>>(18)?.map(|n| n as i32),
            series_title: row.get::<Option<String>>(20)?,
        };

        if let Some(format_str) = row.get::<Option<String>>(13)? {
            let format = Self::parse_book_format(&format_str);
            Ok(Book::Novel(Novel {
                base,
                format,
                file_path: row.get::<Option<String>>(14)?,
                download_url: row.get::<Option<String>>(21)?,
                progress: row.get::<Option<f64>>(15)?.unwrap_or(0.0) as f32,
                volume,
                chapters: Vec::new(),
            }))
        } else {
            Ok(Book::WebNovel(WebNovel {
                base,
                chapters_count: row.get::<Option<i64>>(8)?.unwrap_or(0) as i32,
                chapters_path: row
                    .get::<Option<String>>(12)
                    .unwrap_or_default()
                    .unwrap_or_default(),
                volume,
                chapters: Vec::new(),
                is_series: row.get::<Option<bool>>(22)?.unwrap_or(false),
                new_chapters: row.get::<Option<i64>>(24)?.unwrap_or(0) as i32,
            }))
        }
    }

    async fn fetch_genres_for_book(
        &self,
        book_id: &str,
        source_id: &str,
    ) -> Result<Vec<String>, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT g.name FROM genres g JOIN book_genres bg ON g.id = bg.genre_id
             WHERE bg.source_id = ?1 AND bg.book_id = ?2",
                params![source_id.to_string(), book_id.to_string()],
            )
            .await?;

        let mut genres = Vec::new();
        while let Some(row) = rows.next().await? {
            genres.push(row.get::<String>(0)?);
        }
        Ok(genres)
    }

    async fn fetch_chapters_for_book(
        &self,
        book_id: &str,
        source_id: &str,
    ) -> Result<Vec<Chapter>, libsql::Error> {
        let volume_id = self.volume_id_for_book(book_id, source_id).await?;
        let mut rows = self
            .conn
            .query(
                "SELECT id, volume_id, title, file_path, date, chapter_order, progress, last_read
                 FROM chapters
                 WHERE source_id = ?1 AND volume_id = ?2 ORDER BY chapter_order ASC, date ASC, id ASC",
                params![source_id.to_string(), volume_id],
            )
            .await?;

        let mut chapters = Vec::new();
        while let Some(row) = rows.next().await? {
            chapters.push(Chapter {
                id: row.get(0)?,
                volume_id: row.get(1)?,
                title: row.get::<Option<String>>(2)?.unwrap_or_default(),
                file_path: row.get::<Option<String>>(3)?,
                date: row.get(4)?,
                order: row.get::<Option<i64>>(5)?.unwrap_or(0) as i32,
                progress: row.get::<Option<f64>>(6)?.unwrap_or(0.0) as f32,
                last_read: row.get::<Option<i64>>(7)?.unwrap_or(0),
            });
        }
        Ok(chapters)
    }

    fn books_select_sql(where_clause: &str) -> String {
        format!(
            "SELECT b.id, b.source_id, b.in_library, b.title, b.author,
                    b.cover_url, b.rating, b.status, COALESCE(w.chapters_count, 0) AS chapters_count,
                    b.summary, b.last_synced, b.last_read_timestamp,
                    w.chapters_path, n.format, n.file_path, COALESCE(n.progress, 0.0) AS progress,
                    v.series_id, v.title AS volume_title, v.number AS volume_number,
                    v.id AS volume_id, s.title AS series_title,
                    n.download_url, COALESCE(w.is_series, 0) AS is_series,
                    b.extra, COALESCE(w.new_chapters, 0) AS new_chapters
             FROM books b
             LEFT JOIN novels n ON n.source_id = b.source_id AND n.book_id = b.id
             LEFT JOIN webnovels w ON w.source_id = b.source_id AND w.book_id = b.id
             LEFT JOIN volumes v ON v.source_id = b.source_id AND v.book_id = b.id
             LEFT JOIN series s ON s.source_id = v.source_id AND s.id = v.series_id
             {where_clause}"
        )
    }

    // ------------------------------------------------------------------
    // Books — public API
    // ------------------------------------------------------------------

    /// Records an update check's result: the source's chapter count, and how
    /// many chapters are new since the book was last opened (0 clears the badge).
    pub async fn set_chapter_update(
        &self,
        book_id: &str,
        source_id: &str,
        chapters_count: i32,
        new_chapters: i32,
    ) -> Result<(), libsql::Error> {
        self.conn
            .execute(
                "UPDATE webnovels SET chapters_count = ?3, new_chapters = ?4
                 WHERE book_id = ?1 AND source_id = ?2",
                params![
                    book_id,
                    source_id,
                    chapters_count as i64,
                    new_chapters as i64
                ],
            )
            .await?;
        Ok(())
    }

    /// Reading progress only moves forward here: a book being re-synced was read from the
    /// cache before its network fetch, so its copy may be older than what's in the database.
    pub async fn save_book(&self, book: &Book) -> Result<(), libsql::Error> {
        let _tx = self.tx_lock.lock().await;
        self.conn.execute_batch("BEGIN IMMEDIATE;").await?;

        let result = async {
            let base = book.base();
            let last_synced = if base.source_id == "local" {
                None
            } else {
                Some(base.last_synced.unwrap_or_else(|| Utc::now().timestamp()))
            };

            // 1. Core Book Upsert
            self.conn.execute(
                "INSERT INTO books (id, source_id, in_library, title, author,
                    cover_url, rating, status, summary, last_synced, last_read_timestamp, extra)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(source_id, id) DO UPDATE SET
                   in_library = excluded.in_library, title = excluded.title,
                   author = excluded.author, cover_url = excluded.cover_url,
                   rating = excluded.rating, status = excluded.status,
                   summary = excluded.summary, last_synced = excluded.last_synced,
                   last_read_timestamp = excluded.last_read_timestamp,
                   extra = excluded.extra",
                params![
                    base.id.clone(),
                    base.source_id.clone(),
                    base.in_library,
                    base.title.clone(),
                    base.author.clone(),
                    base.cover_url.clone(),
                    base.rating as f64,
                    base.status.clone(),
                    base.summary.clone(),
                    last_synced,
                    base.last_read_timestamp,
                    serde_json::to_string(&base.extra).unwrap_or_else(|_| "[]".to_string())
                ],
            ).await?;

            let volume = match book {
                Book::Novel(novel) => &novel.volume,
                Book::WebNovel(webnovel) => &webnovel.volume,
            };
            let volume_id = if volume.id.is_empty() {
                base.id.clone()
            } else {
                volume.id.clone()
            };
            let volume_title = if volume.title.is_empty() {
                base.title.clone()
            } else {
                volume.title.clone()
            };
            self.conn
                .execute(
                    "INSERT INTO volumes (id, source_id, book_id, series_id, title, number)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                     ON CONFLICT(source_id, id) DO UPDATE SET
                       book_id = excluded.book_id, series_id = excluded.series_id,
                       title = excluded.title, number = excluded.number",
                    params![
                        volume_id.clone(),
                        base.source_id.clone(),
                        base.id.clone(),
                        (!volume.series_id.as_deref().unwrap_or("").is_empty())
                            .then(|| volume.series_id.clone())
                            .flatten(),
                        volume_title,
                        volume.number.map(|n| n as i64),
                    ],
                )
                .await?;

            // 2. Clear variant branching via match pattern matching
            match book {
                Book::Novel(novel) => {
                    let format_str = Self::book_format_str(&novel.format);
                    self.conn.execute(
                        "INSERT OR REPLACE INTO novels (book_id, source_id, format, file_path, download_url, progress) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            novel.base.id.clone(),
                            novel.base.source_id.clone(),
                            format_str.to_string(),
                            novel.file_path.clone(),
                            novel.download_url.clone(),
                            novel.progress as f64
                        ],
                    ).await?;

                    for chapter in &novel.chapters {
                        self.conn.execute(
                            "INSERT INTO chapters (id, volume_id, source_id, title, file_path, date, chapter_order, progress, last_read)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                             ON CONFLICT(source_id, volume_id, id) DO UPDATE SET
                               title = excluded.title, file_path = excluded.file_path, date = excluded.date,
                               chapter_order = excluded.chapter_order,
                               progress = CASE WHEN excluded.last_read > COALESCE(chapters.last_read, 0)
                                               THEN excluded.progress ELSE chapters.progress END,
                               last_read = MAX(COALESCE(chapters.last_read, 0), excluded.last_read)",
                            params![
                                chapter.id.clone(),
                                volume_id.clone(),
                                novel.base.source_id.clone(),
                                chapter.title.clone(),
                                chapter.file_path.clone(),
                                chapter.date,
                                chapter.order,
                                chapter.progress as f64,
                                chapter.last_read,
                            ],
                        ).await?;
                    }
                }
                Book::WebNovel(webnovel) => {
                    let chapters_path = if webnovel.chapters_path.is_empty() {
                        storage::webnovel_dir(&webnovel.base.source_id, &webnovel.base.id).to_string_lossy().into_owned()
                    } else {
                        webnovel.chapters_path.clone()
                    };

                    let _ = std::fs::create_dir_all(&chapters_path);

                    self.conn.execute(
                        "INSERT OR REPLACE INTO webnovels (book_id, source_id, chapters_count, chapters_path, is_series, new_chapters) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            webnovel.base.id.clone(),
                            webnovel.base.source_id.clone(),
                            webnovel.chapters_count as i64,
                            chapters_path.clone(),
                            webnovel.is_series,
                            webnovel.new_chapters as i64
                        ],
                    ).await?;

                    for chapter in &webnovel.chapters {
                        let file_path = chapter.file_path.clone().unwrap_or_else(|| {
                            storage::webnovel_chapter_html_path(&webnovel.base.source_id, &webnovel.base.id, &chapter.id)
                                .to_string_lossy()
                                .into_owned()
                        });
                        self.conn.execute(
                            "INSERT INTO chapters (id, volume_id, source_id, title, file_path, date, chapter_order, progress, last_read)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                             ON CONFLICT(source_id, volume_id, id) DO UPDATE SET
                               title = excluded.title, file_path = excluded.file_path, date = excluded.date,
                               chapter_order = excluded.chapter_order,
                               progress = CASE WHEN excluded.last_read > COALESCE(chapters.last_read, 0)
                                               THEN excluded.progress ELSE chapters.progress END,
                               last_read = MAX(COALESCE(chapters.last_read, 0), excluded.last_read)",
                            params![
                                chapter.id.clone(),
                                volume_id.clone(),
                                webnovel.base.source_id.clone(),
                                chapter.title.clone(),
                                file_path,
                                chapter.date,
                                chapter.order,
                                chapter.progress as f64,
                                chapter.last_read
                            ],
                        ).await?;
                    }
                }
            }

            // 3. Sync Genres
            for genre_name in &base.genres {
                let genre_id = genre_name.clone();
                self.conn.execute("INSERT OR IGNORE INTO genres (id, name) VALUES (?1, ?2)", params![genre_id.clone(), genre_name.clone()]).await?;
                self.conn.execute("INSERT OR IGNORE INTO book_genres (book_id, source_id, genre_id) VALUES (?1, ?2, ?3)", params![base.id.clone(), base.source_id.clone(), genre_id]).await?;
            }

            Ok(())
        }.await;

        if result.is_err() {
            let _ = self.conn.execute_batch("ROLLBACK;").await;
        } else {
            self.conn.execute_batch("COMMIT;").await?;
        }
        result
    }

    pub async fn get_book(&self, id: &str, source_id: &str) -> Result<Option<Book>, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                &Self::books_select_sql("WHERE b.id = ?1 AND b.source_id = ?2"),
                params![id.to_string(), source_id.to_string()],
            )
            .await?;

        if let Some(row) = rows.next().await? {
            // 1. Reconstruct the base variant from row data
            let mut book = Self::row_to_book(&row)?;

            // 2. Fetch shared relational data (genres)
            let genres = self.fetch_genres_for_book(id, source_id).await?;

            // 3. Inject genres and chapters safely using pattern matching
            match book {
                Book::Novel(ref mut novel) => {
                    novel.base.genres = genres;
                    novel.chapters = self.fetch_chapters_for_book(id, source_id).await?;
                }
                Book::WebNovel(ref mut webnovel) => {
                    webnovel.base.genres = genres;
                    // Fetch and populate chapters exclusively for the WebNovel variant
                    webnovel.chapters = self.fetch_chapters_for_book(id, source_id).await?;
                }
            }

            return Ok(Some(book));
        }
        Ok(None)
    }
    pub async fn get_library_books(&self) -> Result<Vec<Book>, libsql::Error> {
        self.query_books(&Self::books_select_sql(
            "WHERE b.in_library = 1 ORDER BY b.last_read_timestamp DESC",
        ))
        .await
    }

    pub async fn get_all_books(&self) -> Result<Vec<Book>, libsql::Error> {
        self.query_books(&Self::books_select_sql("")).await
    }

    async fn query_books(&self, sql: &str) -> Result<Vec<Book>, libsql::Error> {
        let mut rows = self.conn.query(sql, ()).await?;
        let mut books = Vec::new();
        while let Some(row) = rows.next().await? {
            books.push(Self::row_to_book(&row)?);
        }

        // FIX: Batch fetch all relations (genres and chapters) in one go
        self.populate_book_relations(&mut books).await?;
        Ok(books)
    }

    /// Highly optimized batch fetcher using a single temporary table to avoid N+1 queries
    async fn populate_book_relations(&self, books: &mut [Book]) -> Result<(), libsql::Error> {
        if books.is_empty() {
            return Ok(());
        }

        let mut all_keys = Vec::new();

        for book in books.iter() {
            let volume_id = match book {
                Book::Novel(novel) => {
                    if novel.volume.id.is_empty() {
                        novel.base.id.clone()
                    } else {
                        novel.volume.id.clone()
                    }
                }
                Book::WebNovel(webnovel) => {
                    if webnovel.volume.id.is_empty() {
                        webnovel.base.id.clone()
                    } else {
                        webnovel.volume.id.clone()
                    }
                }
            };
            all_keys.push((
                book.source_id().to_string(),
                book.id().to_string(),
                volume_id,
            ));
        }

        self.conn
            .execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS temp_book_keys (
                    source_id TEXT,
                    book_id TEXT,
                    volume_id TEXT
                );",
            )
            .await?;
        self.conn
            .execute_batch("DELETE FROM temp_book_keys;")
            .await?;

        for (source_id, book_id, volume_id) in &all_keys {
            self.conn
                .execute(
                    "INSERT INTO temp_book_keys (source_id, book_id, volume_id)
                     VALUES (?1, ?2, ?3)",
                    params![source_id.as_str(), book_id.as_str(), volume_id.as_str()],
                )
                .await?;
        }

        // 1. Fetch all Genres
        let mut genre_rows = self
            .conn
            .query(
                "SELECT bg.source_id, bg.book_id, g.name FROM book_genres bg
             JOIN genres g ON bg.genre_id = g.id
             JOIN temp_book_keys t ON bg.source_id = t.source_id AND bg.book_id = t.book_id",
                (),
            )
            .await?;

        let mut genres_map: HashMap<(String, String), Vec<String>> = HashMap::new();
        while let Some(row) = genre_rows.next().await? {
            let key = (row.get::<String>(0)?, row.get::<String>(1)?);
            genres_map
                .entry(key)
                .or_default()
                .push(row.get::<String>(2)?);
        }

        // 2. Fetch all chapters.  Local EPUB chapter rows are metadata only;
        // their content remains in the packaged file.
        let mut chapters_map: HashMap<(String, String), Vec<Chapter>> = HashMap::new();
        let mut chapter_rows = self
            .conn
            .query(
                "SELECT c.source_id, c.volume_id, c.id, c.title, c.file_path, c.date,
                    c.chapter_order, c.progress, c.last_read
             FROM chapters c JOIN temp_book_keys t
               ON c.source_id = t.source_id AND c.volume_id = t.volume_id
             ORDER BY c.chapter_order ASC, c.date ASC, c.id ASC",
                (),
            )
            .await?;

        while let Some(row) = chapter_rows.next().await? {
            let key = (row.get::<String>(0)?, row.get::<String>(1)?);
            chapters_map.entry(key).or_default().push(Chapter {
                id: row.get(2)?,
                volume_id: row.get(1)?,
                title: row.get::<Option<String>>(3)?.unwrap_or_default(),
                file_path: row.get::<Option<String>>(4)?,
                date: row.get(5)?,
                order: row.get::<Option<i64>>(6)?.unwrap_or(0) as i32,
                progress: row.get::<Option<f64>>(7)?.unwrap_or(0.0) as f32,
                last_read: row.get::<Option<i64>>(8)?.unwrap_or(0),
            });
        }

        self.conn
            .execute_batch("DROP TABLE IF EXISTS temp_book_keys;")
            .await?;

        // 3. Apply relations back to the Book structs
        for book in books.iter_mut() {
            let volume_id = match book {
                Book::Novel(novel) => {
                    if novel.volume.id.is_empty() {
                        novel.base.id.clone()
                    } else {
                        novel.volume.id.clone()
                    }
                }
                Book::WebNovel(webnovel) => {
                    if webnovel.volume.id.is_empty() {
                        webnovel.base.id.clone()
                    } else {
                        webnovel.volume.id.clone()
                    }
                }
            };
            let genre_key = (book.source_id().to_string(), book.id().to_string());
            let chapter_key = (book.source_id().to_string(), volume_id);
            if let Some(genres) = genres_map.remove(&genre_key) {
                book.base_mut().genres = genres;
            }
            match book {
                Book::WebNovel(book) => {
                    if let Some(chapters) = chapters_map.remove(&chapter_key) {
                        book.chapters = chapters;
                    }
                }
                Book::Novel(book) => {
                    if let Some(chapters) = chapters_map.remove(&chapter_key) {
                        book.chapters = chapters;
                    }
                }
            }
        }

        Ok(())
    }
    pub async fn set_in_library(
        &self,
        book_id: &str,
        source_id: &str,
        in_library: bool,
    ) -> Result<(), libsql::Error> {
        self.conn
            .execute(
                "UPDATE books SET in_library = ?1 WHERE id = ?2 AND source_id = ?3",
                params![in_library, book_id.to_string(), source_id.to_string()],
            )
            .await?;
        Ok(())
    }

    pub async fn delete_book(&self, id: &str, source_id: &str) -> Result<u64, libsql::Error> {
        self.conn
            .execute(
                "DELETE FROM books WHERE id = ?1 AND source_id = ?2",
                params![id.to_string(), source_id.to_string()],
            )
            .await
    }

    /// Forgets a source's cached book details the reader never used, and marks the
    /// rest for a fresh fetch when next opened (which keeps their progress).
    ///
    /// A book is kept when it is in the library, was ever read (book or chapter),
    /// has a downloaded file, or has translations, a glossary or assistant notes.
    /// Returns how many books were removed and the ids of those kept.
    pub async fn forget_unused_books(
        &self,
        source_id: &str,
    ) -> Result<(u64, Vec<String>), libsql::Error> {
        let _guard = self.tx_lock.lock().await;
        let source = source_id.to_string();
        let removed = self
            .conn
            .execute(
                "DELETE FROM books WHERE source_id = ?1
                   AND in_library = 0 AND COALESCE(last_read_timestamp, 0) = 0
                   AND id NOT IN (
                     SELECT v.book_id FROM volumes v
                     JOIN chapters c ON c.source_id = v.source_id AND c.volume_id = v.id
                     WHERE v.source_id = ?1
                       AND (COALESCE(c.progress, 0) > 0 OR COALESCE(c.last_read, 0) > 0))
                   AND id NOT IN (SELECT book_id FROM novels WHERE source_id = ?1
                                  AND (file_path IS NOT NULL OR progress > 0))
                   AND id NOT IN (SELECT book_id FROM translations WHERE source_id = ?1)
                   AND id NOT IN (SELECT book_id FROM translation_glossary WHERE source_id = ?1)
                   AND id NOT IN (SELECT book_id FROM ai_chapter_notes WHERE source_id = ?1)
                   AND id NOT IN (SELECT book_id FROM ai_book_notes WHERE source_id = ?1)
                   AND id NOT IN (SELECT book_id FROM ai_ignored_characters WHERE source_id = ?1)",
                params![source.clone()],
            )
            .await?;
        // Series no remaining volume points to.
        self.conn
            .execute(
                "DELETE FROM series WHERE source_id = ?1 AND id NOT IN (
                   SELECT series_id FROM volumes WHERE source_id = ?1 AND series_id IS NOT NULL)",
                params![source.clone()],
            )
            .await?;
        self.conn
            .execute(
                "UPDATE books SET last_synced = NULL WHERE source_id = ?1",
                params![source.clone()],
            )
            .await?;

        let mut rows = self
            .conn
            .query("SELECT id FROM books WHERE source_id = ?1", params![source])
            .await?;
        let mut kept = Vec::new();
        while let Some(row) = rows.next().await? {
            kept.push(row.get::<String>(0)?);
        }
        Ok((removed, kept))
    }

    // --- Progress Tracking ---
    pub async fn update_chapter_progress(
        &self,
        book_id: &str,
        source_id: &str,
        chapter_id: &str,
        progress: f32,
    ) -> Result<(), libsql::Error> {
        let timestamp = Utc::now().timestamp();
        let volume_id = self.volume_id_for_book(book_id, source_id).await?;
        self.conn.execute("UPDATE chapters SET progress = ?1, last_read = ?2 WHERE source_id = ?3 AND volume_id = ?4 AND id = ?5",
            params![progress as f64, timestamp, source_id, volume_id, chapter_id]).await?;

        // FIX: Update book timestamp unconditionally on any progress
        self.conn
            .execute(
                "UPDATE books SET last_read_timestamp = ?1 WHERE id = ?2 AND source_id = ?3",
                params![timestamp, book_id, source_id],
            )
            .await?;
        Ok(())
    }

    pub async fn update_book_progress(
        &self,
        book_id: &str,
        source_id: &str,
        progress: f32,
    ) -> Result<(), libsql::Error> {
        let timestamp = Utc::now().timestamp();
        self.conn
            .execute(
                "UPDATE novels SET progress = ?1 WHERE book_id = ?2 AND source_id = ?3",
                params![progress as f64, book_id, source_id],
            )
            .await?;
        self.conn
            .execute(
                "UPDATE books SET last_read_timestamp = ?1 WHERE id = ?2 AND source_id = ?3",
                params![timestamp, book_id, source_id],
            )
            .await?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Sources
    // ------------------------------------------------------------------
    pub async fn save_series(&self, series: &Series) -> Result<(), libsql::Error> {
        self.conn
            .execute(
                "INSERT INTO series (id, source_id, title, author, description, cover_url)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(source_id, id) DO UPDATE SET
                   title = excluded.title, author = excluded.author,
                   description = excluded.description, cover_url = excluded.cover_url",
                params![
                    series.id.clone(),
                    series.source_id.clone(),
                    series.title.clone(),
                    series.author.clone(),
                    series.description.clone(),
                    series.cover_url.clone(),
                ],
            )
            .await?;
        Ok(())
    }

    pub async fn get_series(
        &self,
        id: &str,
        source_id: &str,
    ) -> Result<Option<Series>, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT id, source_id, title, author, description, cover_url
                 FROM series WHERE id = ?1 AND source_id = ?2",
                params![id.to_string(), source_id.to_string()],
            )
            .await?;
        if let Some(row) = rows.next().await? {
            return Ok(Some(Series {
                id: row.get(0)?,
                source_id: row.get(1)?,
                title: row.get(2)?,
                author: row.get(3)?,
                description: row.get(4)?,
                cover_url: row.get(5)?,
            }));
        }
        Ok(None)
    }

    // ------------------------------------------------------------------
    // Reading assistant
    // ------------------------------------------------------------------
    pub async fn save_chapter_notes(
        &self,
        source_id: &str,
        book_id: &str,
        chapter_id: &str,
        model_id: &str,
        notes: &ChapterNotes,
    ) -> Result<(), libsql::Error> {
        let characters = serde_json::to_string(&notes.characters).unwrap_or_default();
        self.conn
            .execute(
                "INSERT INTO ai_chapter_notes
                 (source_id, book_id, chapter_id, model_id, summary, characters, created_at,
                  notes_version)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(source_id, book_id, chapter_id) DO UPDATE SET
                   model_id = excluded.model_id, summary = excluded.summary,
                   characters = excluded.characters, created_at = excluded.created_at,
                   notes_version = excluded.notes_version",
                params![
                    source_id.to_string(),
                    book_id.to_string(),
                    chapter_id.to_string(),
                    model_id.to_string(),
                    notes.summary.clone(),
                    characters,
                    Utc::now().timestamp(),
                    NOTES_VERSION
                ],
            )
            .await?;
        Ok(())
    }

    /// All stored chapter notes for a book, keyed by chapter id.
    pub async fn get_chapter_notes(
        &self,
        source_id: &str,
        book_id: &str,
    ) -> Result<HashMap<String, ChapterNotes>, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT chapter_id, summary, characters FROM ai_chapter_notes
                 WHERE source_id = ?1 AND book_id = ?2",
                params![source_id.to_string(), book_id.to_string()],
            )
            .await?;
        let mut notes = HashMap::new();
        while let Some(row) = rows.next().await? {
            let characters: String = row.get(2)?;
            notes.insert(
                row.get::<String>(0)?,
                ChapterNotes {
                    summary: row.get(1)?,
                    characters: serde_json::from_str(&characters).unwrap_or_default(),
                },
            );
        }
        Ok(notes)
    }

    /// Chapters of a book whose stored notes came from a version of the notes prompt older than
    /// `min_version`, with the version they did come from. The reading assistant passes
    /// `ASSISTANT_NOTES_VERSION`, translation `NOTES_VERSION`.
    pub async fn get_outdated_note_chapters(
        &self,
        source_id: &str,
        book_id: &str,
        min_version: i64,
    ) -> Result<HashMap<String, i64>, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT chapter_id, notes_version FROM ai_chapter_notes
                 WHERE source_id = ?1 AND book_id = ?2 AND notes_version < ?3",
                params![source_id.to_string(), book_id.to_string(), min_version],
            )
            .await?;
        let mut outdated = HashMap::new();
        while let Some(row) = rows.next().await? {
            outdated.insert(row.get(0)?, row.get(1)?);
        }
        Ok(outdated)
    }

    /// Characters the reader chose to hide in this book or an earlier volume of its series.
    pub async fn get_ignored_characters(
        &self,
        source_id: &str,
        book_id: &str,
    ) -> Result<Vec<String>, libsql::Error> {
        let mut books = vec![book_id.to_string()];
        books.extend(
            self.earlier_volumes(source_id, book_id)
                .await?
                .into_iter()
                .map(|(volume, _)| volume),
        );
        let mut names: Vec<String> = Vec::new();
        for book in books {
            let mut rows = self
                .conn
                .query(
                    "SELECT name FROM ai_ignored_characters
                     WHERE source_id = ?1 AND book_id = ?2 ORDER BY name",
                    params![source_id.to_string(), book],
                )
                .await?;
            while let Some(row) = rows.next().await? {
                let name: String = row.get(0)?;
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        Ok(names)
    }

    pub async fn ignore_character(
        &self,
        source_id: &str,
        book_id: &str,
        name: &str,
    ) -> Result<(), libsql::Error> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO ai_ignored_characters (source_id, book_id, name)
                 VALUES (?1, ?2, ?3)",
                params![source_id.to_string(), book_id.to_string(), name.to_string()],
            )
            .await?;
        Ok(())
    }

    /// Undoes `ignore_character`, including where an earlier volume set it.
    pub async fn restore_character(
        &self,
        source_id: &str,
        book_id: &str,
        name: &str,
    ) -> Result<(), libsql::Error> {
        let mut books = vec![book_id.to_string()];
        books.extend(
            self.earlier_volumes(source_id, book_id)
                .await?
                .into_iter()
                .map(|(volume, _)| volume),
        );
        for book in books {
            self.conn
                .execute(
                    "DELETE FROM ai_ignored_characters
                     WHERE source_id = ?1 AND book_id = ?2 AND name = ?3",
                    params![source_id.to_string(), book, name.to_string()],
                )
                .await?;
        }
        Ok(())
    }

    pub async fn delete_book_note(
        &self,
        source_id: &str,
        book_id: &str,
        kind: &str,
    ) -> Result<(), libsql::Error> {
        self.conn
            .execute(
                "DELETE FROM ai_book_notes WHERE source_id = ?1 AND book_id = ?2 AND kind = ?3",
                params![source_id.to_string(), book_id.to_string(), kind.to_string()],
            )
            .await?;
        Ok(())
    }

    pub async fn save_book_note(&self, note: &BookNote) -> Result<(), libsql::Error> {
        self.conn
            .execute(
                "INSERT INTO ai_book_notes
                 (source_id, book_id, kind, up_to_chapter_id, chapters_used, content, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(source_id, book_id, kind) DO UPDATE SET
                   up_to_chapter_id = excluded.up_to_chapter_id,
                   chapters_used = excluded.chapters_used,
                   content = excluded.content, created_at = excluded.created_at",
                params![
                    note.source_id.clone(),
                    note.book_id.clone(),
                    note.kind.clone(),
                    note.up_to_chapter_id.clone(),
                    note.chapters_used as i64,
                    note.content.clone(),
                    Utc::now().timestamp()
                ],
            )
            .await?;
        Ok(())
    }

    /// The `(book id, title)` of volumes that come before `book_id` in its series, in reading
    /// order. The series page's listing decides that order: volume numbers can't, since they
    /// repeat ("Vol. 4" and "Vol. 4.5", or "Vol. 1" and "Year 2 Vol. 1"). Without a series page
    /// numbers are used, but only if unambiguous. Anything less certain returns nothing, because
    /// a wrong answer here would spoil the story.
    async fn earlier_volumes(
        &self,
        source_id: &str,
        book_id: &str,
    ) -> Result<Vec<(String, String)>, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT c.volume_id, c.chapter_order FROM chapters c
                 JOIN webnovels w ON w.book_id = c.volume_id AND w.source_id = c.source_id
                 WHERE c.source_id = ?1 AND c.id = ?2 AND w.is_series = 1 LIMIT 1",
                params![source_id.to_string(), book_id.to_string()],
            )
            .await?;
        let listed = match rows.next().await? {
            Some(row) => Some((row.get::<String>(0)?, row.get::<i64>(1)?)),
            None => None,
        };
        let mut rows = if let Some((series_page, position)) = listed {
            self.conn
                .query(
                    "SELECT c.id, COALESCE(NULLIF(v.title, ''), c.title) FROM chapters c
                     LEFT JOIN volumes v ON v.source_id = c.source_id AND v.book_id = c.id
                     WHERE c.source_id = ?1 AND c.volume_id = ?2 AND c.chapter_order < ?3
                     ORDER BY c.chapter_order",
                    params![source_id.to_string(), series_page, position],
                )
                .await?
        } else {
            self.conn
                .query(
                    "SELECT o.book_id, o.title FROM volumes me
                     JOIN volumes o ON o.source_id = me.source_id AND o.series_id = me.series_id
                     WHERE me.source_id = ?1 AND me.book_id = ?2 AND o.number < me.number
                       AND NOT EXISTS (
                         SELECT 1 FROM volumes d
                         WHERE d.source_id = me.source_id AND d.series_id = me.series_id
                         GROUP BY d.number HAVING COUNT(*) > 1 OR d.number IS NULL)
                     ORDER BY o.number",
                    params![source_id.to_string(), book_id.to_string()],
                )
                .await?
        };
        let mut volumes = Vec::new();
        while let Some(row) = rows.next().await? {
            volumes.push((row.get(0)?, row.get(1)?));
        }
        Ok(volumes)
    }

    /// Stored notes from the volumes before `book_id` in its series, none of them from after it.
    pub async fn get_earlier_volumes(
        &self,
        source_id: &str,
        book_id: &str,
        profile_prefix: &str,
    ) -> Result<EarlierVolumes, libsql::Error> {
        let volumes = self.earlier_volumes(source_id, book_id).await?;
        let mut earlier = EarlierVolumes {
            exist: !volumes.is_empty(),
            ..EarlierVolumes::default()
        };
        for (volume_book, volume_title) in volumes {
            let volume_id = self.volume_id_for_book(&volume_book, source_id).await?;
            let mut rows = self
                .conn
                .query(
                    "SELECT COALESCE(c.title, n.chapter_id), n.summary, n.characters
                     FROM ai_chapter_notes n
                     LEFT JOIN chapters c ON c.source_id = n.source_id AND c.volume_id = ?3
                       AND c.id = n.chapter_id
                     WHERE n.source_id = ?1 AND n.book_id = ?2
                     ORDER BY c.chapter_order, n.chapter_id",
                    params![source_id.to_string(), volume_book.clone(), volume_id],
                )
                .await?;
            while let Some(row) = rows.next().await? {
                let chapter: String = row.get(0)?;
                let characters: String = row.get(2)?;
                earlier.entries.push(ChapterNotesEntry {
                    chapter_title: format!("{volume_title} · {chapter}"),
                    notes: ChapterNotes {
                        summary: row.get(1)?,
                        characters: serde_json::from_str(&characters).unwrap_or_default(),
                    },
                });
            }
            earlier.profiles.extend(
                self.get_book_notes_with_prefix(source_id, &volume_book, profile_prefix)
                    .await?,
            );
        }
        Ok(earlier)
    }

    /// Every note whose kind starts with `prefix`.
    pub async fn get_book_notes_with_prefix(
        &self,
        source_id: &str,
        book_id: &str,
        prefix: &str,
    ) -> Result<Vec<BookNote>, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT kind, up_to_chapter_id, chapters_used, content FROM ai_book_notes
                 WHERE source_id = ?1 AND book_id = ?2 AND substr(kind, 1, length(?3)) = ?3",
                params![
                    source_id.to_string(),
                    book_id.to_string(),
                    prefix.to_string()
                ],
            )
            .await?;
        let mut notes = Vec::new();
        while let Some(row) = rows.next().await? {
            notes.push(BookNote {
                source_id: source_id.to_string(),
                book_id: book_id.to_string(),
                kind: row.get(0)?,
                up_to_chapter_id: row.get(1)?,
                chapters_used: row.get::<i64>(2)? as usize,
                content: row.get(3)?,
            });
        }
        Ok(notes)
    }

    pub async fn get_book_note(
        &self,
        source_id: &str,
        book_id: &str,
        kind: &str,
    ) -> Result<Option<BookNote>, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT up_to_chapter_id, chapters_used, content FROM ai_book_notes
                 WHERE source_id = ?1 AND book_id = ?2 AND kind = ?3",
                params![source_id.to_string(), book_id.to_string(), kind.to_string()],
            )
            .await?;
        if let Some(row) = rows.next().await? {
            return Ok(Some(BookNote {
                source_id: source_id.to_string(),
                book_id: book_id.to_string(),
                kind: kind.to_string(),
                up_to_chapter_id: row.get(0)?,
                chapters_used: row.get::<i64>(1)? as usize,
                content: row.get(2)?,
            }));
        }
        Ok(None)
    }

    // ------------------------------------------------------------------
    // Translations
    // ------------------------------------------------------------------
    pub async fn save_translation(
        &self,
        source_id: &str,
        book_id: &str,
        chapter_id: &str,
        language: &str,
        translation: &crate::translate::ChapterTranslation,
    ) -> Result<(), libsql::Error> {
        let blocks = serde_json::to_string(&translation.blocks).unwrap_or_default();
        self.conn
            .execute(
                "INSERT INTO translations
                 (source_id, book_id, chapter_id, language, engine_id, blocks, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(source_id, book_id, chapter_id, language) DO UPDATE SET
                   engine_id = excluded.engine_id, blocks = excluded.blocks,
                   created_at = excluded.created_at",
                params![
                    source_id.to_string(),
                    book_id.to_string(),
                    chapter_id.to_string(),
                    language.to_string(),
                    translation.engine_id.clone(),
                    blocks,
                    Utc::now().timestamp()
                ],
            )
            .await?;
        Ok(())
    }

    pub async fn get_translation(
        &self,
        source_id: &str,
        book_id: &str,
        chapter_id: &str,
        language: &str,
    ) -> Result<Option<crate::translate::ChapterTranslation>, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT engine_id, blocks FROM translations
                 WHERE source_id = ?1 AND book_id = ?2 AND chapter_id = ?3 AND language = ?4",
                params![
                    source_id.to_string(),
                    book_id.to_string(),
                    chapter_id.to_string(),
                    language.to_string()
                ],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(None);
        };
        let blocks: String = row.get(1)?;
        Ok(Some(crate::translate::ChapterTranslation {
            engine_id: row.get(0)?,
            blocks: serde_json::from_str(&blocks).unwrap_or_default(),
        }))
    }

    pub async fn delete_translation(
        &self,
        source_id: &str,
        book_id: &str,
        chapter_id: &str,
        language: &str,
    ) -> Result<(), libsql::Error> {
        self.conn
            .execute(
                "DELETE FROM translations
                 WHERE source_id = ?1 AND book_id = ?2 AND chapter_id = ?3 AND language = ?4",
                params![
                    source_id.to_string(),
                    book_id.to_string(),
                    chapter_id.to_string(),
                    language.to_string()
                ],
            )
            .await?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Translation glossary
    // ------------------------------------------------------------------
    /// A book's glossary for one target language, removed terms included. In a series, terms
    /// from earlier volumes come first and carry over, unless this volume changed or removed
    /// them; later volumes never count.
    pub async fn get_glossary(
        &self,
        source_id: &str,
        book_id: &str,
        language: &str,
    ) -> Result<Vec<crate::translate::GlossaryEntry>, libsql::Error> {
        let mut books: Vec<String> = self
            .earlier_volumes(source_id, book_id)
            .await?
            .into_iter()
            .map(|(volume, _)| volume)
            .collect();
        books.push(book_id.to_string());
        let mut entries: Vec<crate::translate::GlossaryEntry> = Vec::new();
        for book in books {
            let mut rows = self
                .conn
                .query(
                    "SELECT term, translation, gender, edited, unchecked, context
                     FROM translation_glossary
                     WHERE source_id = ?1 AND book_id = ?2 AND language = ?3
                     ORDER BY rowid",
                    params![source_id.to_string(), book, language.to_string()],
                )
                .await?;
            while let Some(row) = rows.next().await? {
                let gender: String = row.get(2)?;
                let entry = crate::translate::GlossaryEntry {
                    term: row.get(0)?,
                    translation: row.get(1)?,
                    gender: crate::ai::prompts::Gender::parse(&gender).unwrap_or_default(),
                    edited: row.get::<i64>(3)? != 0,
                    unchecked: row.get::<i64>(4)? != 0,
                    context: row.get(5)?,
                };
                match entries.iter_mut().find(|e| e.term == entry.term) {
                    Some(earlier) => *earlier = entry,
                    None => entries.push(entry),
                }
            }
        }
        Ok(entries)
    }

    /// Saves glossary entries for one book and language. An entry filled in from the notes never
    /// replaces one the reader edited.
    pub async fn save_glossary_entries(
        &self,
        source_id: &str,
        book_id: &str,
        language: &str,
        entries: &[crate::translate::GlossaryEntry],
    ) -> Result<(), libsql::Error> {
        let now = Utc::now().timestamp();
        for entry in entries {
            self.conn
                .execute(
                    "INSERT INTO translation_glossary
                     (source_id, book_id, language, term, translation, gender, edited, updated_at,
                      unchecked, context)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT(source_id, book_id, language, term) DO UPDATE SET
                       translation = excluded.translation, gender = excluded.gender,
                       edited = excluded.edited, updated_at = excluded.updated_at,
                       unchecked = excluded.unchecked, context = excluded.context
                     WHERE translation_glossary.edited = 0 OR excluded.edited = 1",
                    params![
                        source_id.to_string(),
                        book_id.to_string(),
                        language.to_string(),
                        entry.term.clone(),
                        entry.translation.clone(),
                        entry.gender.as_str(),
                        entry.edited as i64,
                        now,
                        entry.unchecked as i64,
                        entry.context.clone()
                    ],
                )
                .await?;
        }
        Ok(())
    }

    /// Marks glossary entries as checked by the reader, in whichever volume of the series they
    /// were saved.
    pub async fn check_glossary_terms(
        &self,
        source_id: &str,
        book_id: &str,
        language: &str,
        terms: &[String],
    ) -> Result<(), libsql::Error> {
        let mut books: Vec<String> = self
            .earlier_volumes(source_id, book_id)
            .await?
            .into_iter()
            .map(|(volume, _)| volume)
            .collect();
        books.push(book_id.to_string());
        for book in books {
            for term in terms {
                self.conn
                    .execute(
                        "UPDATE translation_glossary SET unchecked = 0
                         WHERE source_id = ?1 AND book_id = ?2 AND language = ?3 AND term = ?4",
                        params![
                            source_id.to_string(),
                            book.clone(),
                            language.to_string(),
                            term.clone()
                        ],
                    )
                    .await?;
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // App settings
    // ------------------------------------------------------------------
    pub async fn get_setting(&self, key: &str) -> Result<Option<String>, libsql::Error> {
        let mut rows = self
            .conn
            .query(
                "SELECT value FROM app_settings WHERE key = ?1",
                params![key.to_string()],
            )
            .await?;
        match rows.next().await? {
            Some(row) => Ok(Some(row.get(0)?)),
            None => Ok(None),
        }
    }

    pub async fn delete_setting(&self, key: &str) -> Result<(), libsql::Error> {
        self.conn
            .execute(
                "DELETE FROM app_settings WHERE key = ?1",
                params![key.to_string()],
            )
            .await?;
        Ok(())
    }

    pub async fn set_setting(&self, key: &str, value: &str) -> Result<(), libsql::Error> {
        self.conn
            .execute(
                "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key.to_string(), value.to_string()],
            )
            .await?;
        Ok(())
    }

    pub async fn save_source_with_repo(
        &self,
        source: &SourceWithConfig,
        repo_id: Option<&str>,
    ) -> Result<(), libsql::Error> {
        let source = source.clone();
        let config_json = serde_json::to_string(&source.config).unwrap_or_default();
        let default_format = Self::source_format(&source.config.default_format);

        self.conn.execute(
            "INSERT INTO sources (id, repo_id, url, cover_url_pattern, name, icon_url, description, config, default_format)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
               repo_id = excluded.repo_id, url = excluded.url,
               cover_url_pattern = excluded.cover_url_pattern, name = excluded.name,
               icon_url = excluded.icon_url, description = excluded.description,
               config = excluded.config, default_format = excluded.default_format",
            params![source.source.id, repo_id.map(str::to_string), source.source.url,
                source.source.cover_url_pattern, source.source.name, source.source.icon_url,
                source.source.description, config_json, default_format.to_string()],
        ).await?;
        Ok(())
    }

    pub async fn save_chapters(
        &self,
        book_id: &str,
        source_id: &str,
        chapters: &[Chapter],
    ) -> Result<(), libsql::Error> {
        let volume_id = self.volume_id_for_book(book_id, source_id).await?;
        let _tx = self.tx_lock.lock().await;
        self.conn.execute_batch("BEGIN IMMEDIATE;").await?;
        let result = async {
            for (index, chapter) in chapters.iter().enumerate() {
                let order = if chapter.order == 0 {
                    index as i32
                } else {
                    chapter.order
                };
                self.conn.execute(
                    "INSERT INTO chapters
                       (id, volume_id, source_id, title, date, chapter_order, file_path, progress, last_read)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT(source_id, volume_id, id) DO UPDATE SET
                       title = excluded.title, date = excluded.date,
                       chapter_order = excluded.chapter_order, file_path = excluded.file_path",
                    params![
                        chapter.id.clone(),
                        volume_id.clone(),
                        source_id.to_string(),
                        chapter.title.clone(),
                        chapter.date,
                        order,
                        chapter.file_path.clone(),
                        chapter.progress as f64,
                        chapter.last_read,
                    ],
                ).await?;
            }
            Ok(())
        }.await;

        if result.is_ok() {
            self.conn.execute("COMMIT;", ()).await?;
        } else {
            let _ = self.conn.execute("ROLLBACK;", ()).await;
        }
        result
    }

    pub async fn get_sources(&self) -> Result<Vec<SourceWithConfig>, libsql::Error> {
        let mut rows = self.conn.query("SELECT id, url, cover_url_pattern, name, icon_url, description, config FROM sources", ()).await?;
        let mut sources = Vec::new();
        while let Some(row) = rows.next().await? {
            let config_json: String = row.get::<Option<String>>(6)?.unwrap_or_default();
            sources.push(SourceWithConfig {
                source: Source {
                    id: row.get(0)?,
                    url: row.get(1)?,
                    cover_url_pattern: row.get(2)?,
                    name: row.get(3)?,
                    icon_url: row.get(4)?,
                    description: row.get(5)?,
                },
                config: serde_json::from_str(&config_json).unwrap_or_default(),
            });
        }
        Ok(sources)
    }
}

#[cfg(test)]
mod tests {
    use crate::database::*;

    #[tokio::test]
    async fn test_database_schema() {
        let _database = Database::new(DatabaseMode::Local {
            path: "Library.db".to_string(),
        })
        .await;
    }

    #[tokio::test]
    async fn test_migrates_legacy_chapters_to_volumes() {
        let path = "migration-test.db";
        let _ = std::fs::remove_file(path);

        let legacy = Builder::new_local(path).build().await.unwrap();
        let conn = legacy.connect().unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE sources (
                id TEXT PRIMARY KEY, repo_id TEXT, url TEXT NOT NULL, name TEXT NOT NULL,
                icon_url TEXT, cover_url_pattern TEXT, description TEXT, config TEXT,
                default_format TEXT NOT NULL DEFAULT 'web_novel');
             INSERT INTO sources (id, url, name, config, default_format)
                VALUES ('source', '', 'Source', '{}', 'web_novel');
             CREATE TABLE books (
                id TEXT, source_id TEXT NOT NULL, in_library BOOLEAN NOT NULL DEFAULT 0,
                title TEXT, author TEXT, cover_url TEXT, rating REAL, status TEXT,
                summary TEXT, last_synced INTEGER, last_read_timestamp INTEGER DEFAULT 0,
                PRIMARY KEY (source_id, id));
             INSERT INTO books (id, source_id, title) VALUES ('book', 'source', 'Book');
             CREATE TABLE webnovels (
                book_id TEXT NOT NULL, source_id TEXT NOT NULL, chapters_count INTEGER NOT NULL DEFAULT 0,
                chapters_path TEXT NOT NULL, PRIMARY KEY (source_id, book_id));
             INSERT INTO webnovels (book_id, source_id, chapters_count, chapters_path)
                VALUES ('book', 'source', 1, '');
             CREATE TABLE chapters (
                id TEXT NOT NULL, book_id TEXT NOT NULL, source_id TEXT NOT NULL, title TEXT,
                file_path TEXT, date INTEGER, progress REAL DEFAULT 0.0, last_read INTEGER DEFAULT 0,
                PRIMARY KEY (source_id, book_id, id),
                FOREIGN KEY (source_id, book_id) REFERENCES webnovels (source_id, book_id));
             INSERT INTO chapters (id, book_id, source_id, title, progress)
                VALUES ('chapter', 'book', 'source', 'Chapter', 0.5);",
        )
        .await
        .unwrap();
        drop(conn);
        drop(legacy);

        let database = Database::new(DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap();
        let book = database.get_book("book", "source").await.unwrap().unwrap();
        let chapters = match book {
            Book::WebNovel(book) => book.chapters,
            _ => panic!("legacy web novel lost its variant"),
        };
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].volume_id, "book");
        assert_eq!(chapters[0].progress, 0.5);

        drop(database);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn test_local_chapters_use_volume_foreign_key() {
        let path = "local-volume-test.db";
        let _ = std::fs::remove_file(path);
        let database = Database::new(DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap();

        let book = Book::Novel(Novel {
            base: BaseBook {
                id: "local-book".to_string(),
                source_id: "local".to_string(),
                title: "Local EPUB".to_string(),
                in_library: true,
                ..BaseBook::default()
            },
            format: BookFormat::Epub,
            file_path: Some("books/local-book.epub".to_string()),
            download_url: None,
            progress: 0.0,
            volume: Volume {
                id: "local-book".to_string(),
                source_id: "local".to_string(),
                title: "Local EPUB".to_string(),
                ..Volume::default()
            },
            chapters: vec![Chapter {
                id: "spine-1".to_string(),
                title: "Chapter 1".to_string(),
                ..Chapter::default()
            }],
        });
        database.save_book(&book).await.unwrap();

        let loaded = database
            .get_book("local-book", "local")
            .await
            .unwrap()
            .unwrap();
        match loaded {
            Book::Novel(book) => {
                assert_eq!(book.volume.id, "local-book");
                assert_eq!(book.chapters[0].volume_id, "local-book");
            }
            _ => panic!("local book changed variant"),
        }

        drop(database);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn test_translation_round_trips() {
        let path = "translation-test.db";
        let _ = std::fs::remove_file(path);
        let db = Database::new(DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap();
        let mut translation = crate::translate::ChapterTranslation::new(3, "qwen");
        translation.blocks[0] = Some("Hello".into());
        db.save_translation("src", "book", "ch1", "en", &translation)
            .await
            .unwrap();
        let stored = db
            .get_translation("src", "book", "ch1", "en")
            .await
            .unwrap();
        assert_eq!(stored, Some(translation));
        assert_eq!(
            db.get_translation("src", "book", "ch1", "fr")
                .await
                .unwrap(),
            None
        );
        db.delete_translation("src", "book", "ch1", "en")
            .await
            .unwrap();
        assert_eq!(
            db.get_translation("src", "book", "ch1", "en")
                .await
                .unwrap(),
            None
        );
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn test_forgetting_unused_books_keeps_what_the_reader_used() {
        let path = "forget-unused-test.db";
        let _ = std::fs::remove_file(path);
        let database = Database::new(DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap();
        database
            .conn
            .execute_batch(
                "INSERT OR IGNORE INTO sources (id, url, name, config) VALUES ('web', '', 'Web', '{}');
                 INSERT INTO books (id, source_id, title, in_library, last_read_timestamp, last_synced) VALUES
                   ('library', 'web', 'L', 1, 0, 1), ('opened', 'web', 'O', 0, 5, 1),
                   ('chapter-read', 'web', 'C', 0, 0, 1), ('translated', 'web', 'T', 0, 0, 1),
                   ('downloaded', 'web', 'D', 0, 0, 1), ('unused', 'web', 'U', 0, 0, 1),
                   ('unused-series-volume', 'web', 'V', 0, 0, 1);
                 INSERT INTO webnovels (book_id, source_id, chapters_count, chapters_path) VALUES
                   ('chapter-read', 'web', 1, ''), ('unused', 'web', 1, '');
                 INSERT INTO volumes (id, source_id, book_id, title) VALUES
                   ('chapter-read', 'web', 'chapter-read', ''), ('unused', 'web', 'unused', ''),
                   ('unused-series-volume', 'web', 'unused-series-volume', '');
                 INSERT INTO chapters (id, volume_id, source_id, progress, last_read) VALUES
                   ('c1', 'chapter-read', 'web', 0.4, 9), ('c1', 'unused', 'web', 0, 0);
                 INSERT INTO novels (book_id, source_id, format, file_path) VALUES
                   ('downloaded', 'web', 'epub', '/books/d.epub');
                 INSERT INTO translations (source_id, book_id, chapter_id, language, engine_id, blocks, created_at)
                   VALUES ('web', 'translated', 'c1', 'fr', 'x', '[]', 0);",
            )
            .await
            .unwrap();

        let (removed, mut kept) = database.forget_unused_books("web").await.unwrap();
        kept.sort();
        assert_eq!(removed, 2);
        assert_eq!(
            kept,
            [
                "chapter-read",
                "downloaded",
                "library",
                "opened",
                "translated"
            ]
        );
        // Kept books refresh their details when next opened, keeping their progress.
        assert!(database
            .get_book("opened", "web")
            .await
            .unwrap()
            .unwrap()
            .base()
            .last_synced
            .is_none());
        let Some(Book::WebNovel(read)) = database.get_book("chapter-read", "web").await.unwrap()
        else {
            panic!("chapter-read was not kept as a web novel");
        };
        assert_eq!(read.chapters[0].progress, 0.4);

        drop(database);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn test_book_extra_info_round_trips() {
        let path = "extra-info-test.db";
        let _ = std::fs::remove_file(path);
        let database = Database::new(DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap();

        let extra = vec![
            crate::models::InfoField {
                label: "Views".into(),
                value: "75.7M".into(),
            },
            crate::models::InfoField {
                label: "Rank".into(),
                value: "#1".into(),
            },
        ];
        let book = Book::Novel(Novel {
            base: BaseBook {
                id: "book".to_string(),
                source_id: "local".to_string(),
                title: "Book".to_string(),
                extra: extra.clone(),
                ..BaseBook::default()
            },
            format: BookFormat::Epub,
            ..Novel::default()
        });
        database.save_book(&book).await.unwrap();
        let loaded = database.get_book("book", "local").await.unwrap().unwrap();
        assert_eq!(loaded.base().extra, extra);

        drop(database);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn test_resaving_a_book_keeps_reading_progress() {
        let path = "resave-progress-test.db";
        let _ = std::fs::remove_file(path);
        let database = Database::new(DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap();

        // What a re-sync produces: the same chapter, freshly fetched and so unread.
        let fetched = |last_read, progress| {
            Book::Novel(Novel {
                base: BaseBook {
                    id: "book".to_string(),
                    source_id: "local".to_string(),
                    title: "Book".to_string(),
                    ..BaseBook::default()
                },
                format: BookFormat::Epub,
                volume: Volume {
                    id: "book".to_string(),
                    source_id: "local".to_string(),
                    ..Volume::default()
                },
                chapters: vec![Chapter {
                    id: "c1".to_string(),
                    progress,
                    last_read,
                    ..Chapter::default()
                }],
                ..Novel::default()
            })
        };
        let saved_chapter = async |database: &Database| match database
            .get_book("book", "local")
            .await
            .unwrap()
            .unwrap()
        {
            Book::Novel(novel) => novel.chapters[0].clone(),
            _ => panic!("book changed variant"),
        };

        database.save_book(&fetched(0, 0.0)).await.unwrap();
        database
            .update_chapter_progress("book", "local", "c1", 0.5)
            .await
            .unwrap();
        let read = saved_chapter(&database).await;
        assert!(read.last_read > 0);

        database.save_book(&fetched(0, 0.0)).await.unwrap();
        let kept = saved_chapter(&database).await;
        assert_eq!(kept.progress, 0.5);
        assert_eq!(kept.last_read, read.last_read);

        // A save that really is newer still goes through.
        database
            .save_book(&fetched(read.last_read + 1, 0.75))
            .await
            .unwrap();
        assert_eq!(saved_chapter(&database).await.progress, 0.75);

        drop(database);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn test_series_can_join_the_library() {
        let path = "series-library-test.db";
        let _ = std::fs::remove_file(path);
        let database = Database::new(DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap();

        let series = Book::WebNovel(WebNovel {
            base: BaseBook {
                id: "series".to_string(),
                source_id: "local".to_string(),
                title: "Series".to_string(),
                ..BaseBook::default()
            },
            is_series: true,
            chapters_count: 1,
            volume: Volume {
                id: "series".to_string(),
                source_id: "local".to_string(),
                title: "Series".to_string(),
                ..Volume::default()
            },
            chapters: vec![Chapter {
                id: "volume-1".to_string(),
                title: "Volume 1".to_string(),
                ..Chapter::default()
            }],
            ..WebNovel::default()
        });
        database.save_book(&series).await.unwrap();
        database
            .set_in_library("series", "local", true)
            .await
            .unwrap();

        let library = database.get_library_books().await.unwrap();
        assert_eq!(library.len(), 1);
        assert!(library[0].is_series());
        assert_eq!(library[0].chapters()[0].id, "volume-1");

        drop(database);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn test_finds_book_notes_by_prefix() {
        let path = "note-prefix-test.db";
        let _ = std::fs::remove_file(path);
        let database = Database::new(DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap();
        for kind in ["character:emilia", "character:puck", "story"] {
            database
                .save_book_note(&BookNote {
                    source_id: "s".to_string(),
                    book_id: "b".to_string(),
                    kind: kind.to_string(),
                    up_to_chapter_id: "c1".to_string(),
                    chapters_used: 1,
                    content: "text".to_string(),
                })
                .await
                .unwrap();
        }
        let notes = database
            .get_book_notes_with_prefix("s", "b", "character:")
            .await
            .unwrap();
        assert_eq!(notes.len(), 2);

        drop(database);
        let _ = std::fs::remove_file(path);
    }

    /// A series laid out like the awkward real one: numbers repeat across "years".
    async fn series_with_repeating_numbers(path: &str) -> Database {
        let _ = std::fs::remove_file(path);
        let database = Database::new(DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap();
        database
            .save_series(&Series {
                id: "s".to_string(),
                source_id: "local".to_string(),
                title: "Series".to_string(),
                ..Series::default()
            })
            .await
            .unwrap();
        let volumes = [
            ("vol-1", "Vol. 1", 1),
            ("vol-2", "Vol. 2", 2),
            ("year2-vol-1", "Year 2 Vol. 1", 1),
            ("year2-vol-2", "Year 2 Vol. 2", 2),
        ];
        let page = Book::WebNovel(WebNovel {
            base: BaseBook {
                id: "series-page".to_string(),
                source_id: "local".to_string(),
                title: "Series".to_string(),
                ..BaseBook::default()
            },
            is_series: true,
            chapters: volumes
                .iter()
                .enumerate()
                .map(|(i, (id, title, _))| Chapter {
                    id: id.to_string(),
                    title: title.to_string(),
                    order: i as i32,
                    ..Chapter::default()
                })
                .collect(),
            ..WebNovel::default()
        });
        database.save_book(&page).await.unwrap();
        for (id, title, number) in volumes {
            let volume = Book::Novel(Novel {
                base: BaseBook {
                    id: id.to_string(),
                    source_id: "local".to_string(),
                    title: title.to_string(),
                    ..BaseBook::default()
                },
                format: BookFormat::Epub,
                volume: Volume {
                    id: id.to_string(),
                    source_id: "local".to_string(),
                    series_id: Some("s".to_string()),
                    title: title.to_string(),
                    number: Some(number),
                    ..Volume::default()
                },
                chapters: vec![Chapter {
                    id: "c1".to_string(),
                    title: "Chapter 1".to_string(),
                    ..Chapter::default()
                }],
                ..Novel::default()
            });
            database.save_book(&volume).await.unwrap();
            database
                .save_chapter_notes(
                    "local",
                    id,
                    "c1",
                    "model",
                    &ChapterNotes {
                        summary: format!("{title} events"),
                        characters: Vec::new(),
                    },
                )
                .await
                .unwrap();
            database
                .save_book_note(&BookNote {
                    source_id: "local".to_string(),
                    book_id: id.to_string(),
                    kind: "character:emilia".to_string(),
                    up_to_chapter_id: "c1".to_string(),
                    chapters_used: 1,
                    content: format!("as of {title}"),
                })
                .await
                .unwrap();
        }
        database
    }

    #[tokio::test]
    async fn test_earlier_volumes_follow_the_series_page_not_the_numbers() {
        let path = "earlier-volumes-test.db";
        let database = series_with_repeating_numbers(path).await;
        let titles = async |book_id: &str| -> Vec<String> {
            database
                .get_earlier_volumes("local", book_id, "character:")
                .await
                .unwrap()
                .entries
                .into_iter()
                .map(|e| e.chapter_title)
                .collect()
        };

        // Vol. 2 must not see "Year 2 Vol. 1", though its number is lower.
        assert_eq!(titles("vol-2").await, ["Vol. 1 · Chapter 1"]);
        // And "Year 2 Vol. 1" sees everything before it, though its number is lowest.
        assert_eq!(
            titles("year2-vol-1").await,
            ["Vol. 1 · Chapter 1", "Vol. 2 · Chapter 1"]
        );

        let first = database
            .get_earlier_volumes("local", "vol-1", "character:")
            .await
            .unwrap();
        assert!(!first.exist);
        assert!(first.entries.is_empty());

        let later = database
            .get_earlier_volumes("local", "year2-vol-2", "character:")
            .await
            .unwrap();
        assert!(later.exist);
        let profiles: Vec<_> = later.profiles.iter().map(|p| p.content.as_str()).collect();
        assert_eq!(
            profiles,
            ["as of Vol. 1", "as of Vol. 2", "as of Year 2 Vol. 1"]
        );

        drop(database);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn test_without_a_series_page_only_clear_numbers_count() {
        let path = "earlier-volumes-numbers-test.db";
        let database = series_with_repeating_numbers(path).await;
        database.delete_book("series-page", "local").await.unwrap();
        database
            .conn
            .execute("DELETE FROM chapters WHERE volume_id = 'series-page'", ())
            .await
            .unwrap();

        // Numbers repeat in this series, so its order can't be trusted at all.
        let earlier = database
            .get_earlier_volumes("local", "vol-2", "character:")
            .await
            .unwrap();
        assert!(!earlier.exist);

        // Once they're unique they can be used.
        database
            .conn
            .execute("DELETE FROM books WHERE id LIKE 'year2-%'", ())
            .await
            .unwrap();
        database
            .conn
            .execute("DELETE FROM volumes WHERE book_id LIKE 'year2-%'", ())
            .await
            .unwrap();
        let earlier = database
            .get_earlier_volumes("local", "vol-2", "character:")
            .await
            .unwrap();
        assert_eq!(earlier.entries.len(), 1);

        drop(database);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn test_notes_from_before_versioning_count_as_outdated() {
        let path = "notes-version-test.db";
        let _ = std::fs::remove_file(path);
        let database = Database::new(DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap();
        for chapter in ["old", "new"] {
            database
                .save_chapter_notes("s", "b", chapter, "m", &ChapterNotes::default())
                .await
                .unwrap();
        }
        database
            .conn
            .execute(
                "UPDATE ai_chapter_notes SET notes_version = 0 WHERE chapter_id = 'old'",
                (),
            )
            .await
            .unwrap();
        let outdated = database
            .get_outdated_note_chapters("s", "b", NOTES_VERSION)
            .await
            .unwrap();
        assert_eq!(outdated, HashMap::from([("old".to_string(), 0)]));

        // Notes from before gender was recorded do for the assistant, not for translation.
        database
            .conn
            .execute(
                "UPDATE ai_chapter_notes SET notes_version = 3 WHERE chapter_id = 'new'",
                (),
            )
            .await
            .unwrap();
        let for_translation = database
            .get_outdated_note_chapters("s", "b", NOTES_VERSION)
            .await
            .unwrap();
        assert!(for_translation.contains_key("new"));
        let for_assistant = database
            .get_outdated_note_chapters("s", "b", crate::ai::prompts::ASSISTANT_NOTES_VERSION)
            .await
            .unwrap();
        assert_eq!(for_assistant, HashMap::from([("old".to_string(), 0)]));
        database
            .save_chapter_notes("s", "b", "new", "m", &ChapterNotes::default())
            .await
            .unwrap();

        // Saving again brings it up to date, and reopening doesn't redo the migration.
        database
            .save_chapter_notes("s", "b", "old", "m", &ChapterNotes::default())
            .await
            .unwrap();
        drop(database);
        let reopened = Database::new(DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap();
        assert!(reopened
            .get_outdated_note_chapters("s", "b", NOTES_VERSION)
            .await
            .unwrap()
            .is_empty());

        drop(reopened);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn test_ignored_characters_follow_the_series_forward_only() {
        let path = "ignored-characters-test.db";
        let database = series_with_repeating_numbers(path).await;
        database
            .ignore_character("local", "vol-1", "If")
            .await
            .unwrap();
        database
            .ignore_character("local", "vol-2", "Look")
            .await
            .unwrap();

        let ignored = async |book: &str| {
            database
                .get_ignored_characters("local", book)
                .await
                .unwrap()
        };
        assert_eq!(ignored("vol-1").await, ["If"]);
        assert_eq!(ignored("vol-2").await, ["Look", "If"]);

        // Restoring from a later volume also clears where it was set.
        database
            .restore_character("local", "vol-2", "If")
            .await
            .unwrap();
        assert!(ignored("vol-1").await.is_empty());
        assert_eq!(ignored("vol-2").await, ["Look"]);

        drop(database);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn new_glossary_entries_wait_to_be_checked_in_their_own_volume() {
        use crate::translate::GlossaryEntry;
        let path = "glossary-check-test.db";
        let database = series_with_repeating_numbers(path).await;
        let learned = |term: &str| GlossaryEntry {
            term: term.to_string(),
            translation: format!("{term} (fr)"),
            unchecked: true,
            context: format!("A line with {term}."),
            ..GlossaryEntry::default()
        };
        database
            .save_glossary_entries("local", "vol-1", "fr", &[learned("mana")])
            .await
            .unwrap();
        database
            .save_glossary_entries("local", "vol-2", "fr", &[learned("od"), learned("lagmite")])
            .await
            .unwrap();
        let unchecked = async || {
            database
                .get_glossary("local", "vol-2", "fr")
                .await
                .unwrap()
                .into_iter()
                .filter(|e| e.unchecked)
                .map(|e| (e.term, e.context))
                .collect::<Vec<_>>()
        };
        assert_eq!(unchecked().await.len(), 3);
        assert!(unchecked()
            .await
            .contains(&("od".into(), "A line with od.".into())));

        // "mana" was saved with volume 1, and is checked there from volume 2.
        database
            .check_glossary_terms("local", "vol-2", "fr", &["mana".into(), "od".into()])
            .await
            .unwrap();
        assert_eq!(
            unchecked().await,
            [("lagmite".into(), "A line with lagmite.".into())]
        );

        drop(database);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn test_glossary_carries_over_and_keeps_the_readers_edits() {
        use crate::ai::prompts::Gender;
        use crate::translate::GlossaryEntry;
        let path = "glossary-test.db";
        let database = series_with_repeating_numbers(path).await;
        let entry = |term: &str, translation: &str, edited: bool| GlossaryEntry {
            term: term.to_string(),
            translation: translation.to_string(),
            gender: Gender::Male,
            edited,
            ..GlossaryEntry::default()
        };
        database
            .save_glossary_entries(
                "local",
                "vol-1",
                "ar",
                &[
                    entry("林雷", "لين لي", false),
                    entry("德林", "دي لين", false),
                ],
            )
            .await
            .unwrap();
        // The reader renames one in volume 2; filling from the notes later can't undo that.
        database
            .save_glossary_entries("local", "vol-2", "ar", &[entry("德林", "دورينغ", true)])
            .await
            .unwrap();
        database
            .save_glossary_entries("local", "vol-2", "ar", &[entry("德林", "دي لين", false)])
            .await
            .unwrap();

        let glossary = async |book: &str, language: &str| {
            database
                .get_glossary("local", book, language)
                .await
                .unwrap()
                .into_iter()
                .map(|e| (e.term, e.translation, e.edited))
                .collect::<Vec<_>>()
        };
        let pair = |term: &str, translation: &str, edited: bool| {
            (term.to_string(), translation.to_string(), edited)
        };
        assert_eq!(
            glossary("vol-2", "ar").await,
            [pair("林雷", "لين لي", false), pair("德林", "دورينغ", true)]
        );
        // Later volumes never reach back.
        assert_eq!(
            glossary("vol-1", "ar").await,
            [pair("林雷", "لين لي", false), pair("德林", "دي لين", false)]
        );
        assert!(glossary("vol-2", "fr").await.is_empty());
        assert_eq!(
            database.get_glossary("local", "vol-1", "ar").await.unwrap()[0].gender,
            Gender::Male
        );

        drop(database);
        let _ = std::fs::remove_file(path);
    }
}
