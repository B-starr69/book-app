use iced::widget::{button, column, container, row, scrollable, text};
use iced::{Alignment, Element, Length, Task};
use std::collections::BTreeMap;
use std::sync::Arc;

use book_core::models::Book;

use crate::book_render::{RenderIcedBook, book_cover};
use crate::helpers::{bold_text, space_fill_x, space_y};
use crate::icons::{Icon, icon, icon_label};
use crate::theme;

use super::{Message, MyApp, Tab, same_book};

/// A library update check in progress: books still to check, one at a time.
#[derive(Debug, Default)]
pub struct UpdateCheck {
    /// `(source_id, book_id)` of the books not checked yet.
    pub queue: Vec<(String, String)>,
    pub total: usize,
    /// Books that turned out to have new chapters.
    pub updated: usize,
    /// Titles of the books whose check failed.
    pub failed: Vec<String>,
}

/// A refresh was read from the database before its network fetch, so chapters read since
/// then are newer in memory.
fn keep_newer_progress(incoming: &mut Book, current: &Book) {
    for chapter in incoming.chapters_mut() {
        if let Some(known) = current.chapters().iter().find(|c| c.id == chapter.id)
            && known.last_read > chapter.last_read
        {
            chapter.progress = known.progress;
            chapter.last_read = known.last_read;
        }
    }
}

impl MyApp {
    /// Fetches one page of a web novel's chapter list after a short, rate-limiting delay.
    fn fetch_chapters_page(&self, source_id: String, book_id: String, page: i32) -> Task<Message> {
        let Some(db) = self.database.clone() else {
            return Task::none();
        };
        let Some(source) = self
            .sources
            .iter()
            .find(|s| s.source.id == source_id)
            .cloned()
        else {
            return Task::none();
        };
        // Sources with a declared rate limit are paced by the core already.
        let delay = if source.config.rate_limit.is_some() {
            0
        } else {
            500
        };
        Task::perform(
            async move {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                let res = book_core::api::sync_chapters_page(&db, &source, &book_id, page).await;
                Message::ChaptersPageFetched(book_id, source_id, page, res)
            },
            |msg| msg,
        )
    }

    pub(super) fn update_library(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::LoadLibrary => {
                if let Some(database) = &self.database {
                    let database = Arc::clone(database);
                    self.is_loading_library = true;
                    Task::perform(
                        async move { database.get_library_books().await.unwrap_or_default() },
                        Message::LibraryLoaded,
                    )
                } else {
                    Task::none()
                }
            }
            Message::LibraryLoaded(books) => {
                self.is_loading_library = false;
                for book in books {
                    if let Some(existing) = self.books.iter_mut().find(|b| same_book(b, &book)) {
                        existing.base_mut().in_library = book.base().in_library;
                    } else {
                        self.books.push(book);
                    }
                }
                Task::none()
            }
            Message::BookFetched(result) => {
                match result {
                    Ok(book) => {
                        self.books.push(book);
                    }
                    Err(err) => {
                        println!("Failed to fetch book: {err}");
                    }
                }
                Task::none()
            }
            Message::BookFetchedAndView(result) => {
                self.show_book_menu = false;
                self.is_loading_chapter = false;
                self.loading_text = None;
                match result {
                    Ok(book) => return self.show_loaded_book(book),
                    Err(err) => {
                        eprintln!("Failed to fetch book details: {err}");
                        self.load_error = Some(err);
                    }
                }
                Task::none()
            }
            Message::BookRefreshed(result) => {
                match result {
                    Ok(book) => {
                        let is_open = |open: &Option<Book>| {
                            open.as_ref().is_some_and(|open| same_book(open, &book))
                        };
                        // The reader may have moved on while this was fetching.
                        if is_open(&self.viewed_book) || is_open(&self.parent_series) {
                            return self.show_loaded_book(book);
                        }
                        self.update_library_copy(book);
                    }
                    Err(err) => eprintln!("Failed to refresh book: {err}"),
                }
                Task::none()
            }
            Message::ChaptersPageFetched(book_id, source_id, page_fetched, res) => {
                match res {
                    Ok(new_chapters) => {
                        if let Some(Book::WebNovel(ref mut webnovel)) = self.viewed_book
                            && webnovel.base.id == book_id
                            && webnovel.base.source_id == source_id
                        {
                            for chap in new_chapters {
                                if !webnovel.chapters.iter().any(|c| c.id == chap.id) {
                                    webnovel.chapters.push(chap);
                                }
                            }

                            // Check if we need to load even MORE pages!
                            let total_count = webnovel.chapters_count as usize;
                            let current_count = webnovel.chapters.len();
                            if current_count < total_count {
                                return self.fetch_chapters_page(
                                    source_id,
                                    book_id,
                                    page_fetched + 1,
                                );
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "Warning: Failed to fetch chapters page {}: {}",
                            page_fetched, e
                        );
                    }
                }
                Task::none()
            }
            Message::OpenVolume(id) => {
                let Some(series) = self.viewed_book.clone().filter(Book::is_series) else {
                    return Task::none();
                };
                let source_id = series.source_id().to_string();
                self.parent_series = Some(series);
                Task::done(Message::LoadBookDetails(source_id, id))
            }
            Message::LoadBookDetails(source_id, id) => {
                self.show_book_menu = false;
                let db = match &self.database {
                    Some(db) => Arc::clone(db),
                    None => return Task::none(),
                };
                let source = self
                    .sources
                    .iter()
                    .find(|s| s.source.id == source_id)
                    .or_else(|| self.selected_source())
                    .cloned();

                if let Some(source) = source {
                    self.is_loading_chapter = true;
                    self.loading_text = Some("Loading book details...".to_string());
                    Task::perform(
                        async move { book_core::api::get_book(&db, &source, &id, true, false).await },
                        Message::BookFetchedAndView,
                    )
                } else {
                    Task::none()
                }
            }
            Message::ViewBook(book_opt) => {
                self.show_book_menu = false;
                match &book_opt {
                    // Back from a volume returns to its series page.
                    None if !self.viewed_book.as_ref().is_some_and(Book::is_series) => {
                        if let Some(series) = self.parent_series.take() {
                            self.viewed_book = Some(series);
                            return Task::none();
                        }
                    }
                    None => self.parent_series = None,
                    Some(book) => self.keep_parent_series_for(book),
                }
                self.viewed_book = book_opt.clone();
                if let Some(book) = book_opt {
                    if book.is_local() {
                        return Task::none();
                    }
                    let db = match &self.database {
                        Some(db) => Arc::clone(db),
                        None => return Task::none(),
                    };
                    let source = self
                        .sources
                        .iter()
                        .find(|s| s.source.id == book.source_id())
                        .cloned();

                    if let Some(source) = source {
                        let id = book.id().to_string();
                        // Sync/update book details and check for missing chapters in the background
                        return Task::perform(
                            async move {
                                book_core::api::get_book(&db, &source, &id, true, false).await
                            },
                            Message::BookRefreshed,
                        );
                    }
                }
                Task::none()
            }
            Message::CheckForUpdates => {
                if self.update_check.is_some() {
                    return Task::none();
                }
                let queue: Vec<(String, String)> = self
                    .books
                    .iter()
                    .filter(|b| b.base().in_library && !b.is_series())
                    .filter_map(|b| match b {
                        Book::WebNovel(wn) => Some((wn.base.source_id.clone(), wn.base.id.clone())),
                        Book::Novel(_) => None,
                    })
                    .filter(|(source_id, _)| self.sources.iter().any(|s| &s.source.id == source_id))
                    .collect();
                if queue.is_empty() {
                    self.update_summary = Some("No web novels in your library to check.".into());
                    return Task::none();
                }
                self.update_generation += 1;
                self.update_summary = None;
                self.update_check = Some(UpdateCheck {
                    total: queue.len(),
                    queue,
                    ..UpdateCheck::default()
                });
                self.check_next_book()
            }
            Message::BookChecked(generation, title, result) => {
                if generation != self.update_generation {
                    return Task::none();
                }
                let Some(check) = self.update_check.as_mut() else {
                    return Task::none();
                };
                match result {
                    Ok(update) => {
                        if update.found > 0 {
                            check.updated += 1;
                        }
                        if let Some(Book::WebNovel(wn)) = self
                            .books
                            .iter_mut()
                            .find(|b| b.id() == update.book_id && b.source_id() == update.source_id)
                        {
                            wn.chapters_count = update.chapters_count;
                            wn.new_chapters = update.new_chapters;
                        }
                    }
                    Err(err) => {
                        eprintln!("Update check failed for {title}: {err}");
                        check.failed.push(title);
                    }
                }
                self.check_next_book()
            }
            Message::ToggleLibraryStatus(book_id, source_id, in_library) => {
                let db = match &self.database {
                    Some(db) => Arc::clone(db),
                    None => return Task::none(),
                };

                // Update in-memory viewed_book immediately for responsive feedback
                if let Some(ref mut book) = self.viewed_book
                    && book.id() == book_id
                    && book.source_id() == source_id
                {
                    book.base_mut().in_library = in_library;
                }
                if let Some(book) = self
                    .books
                    .iter_mut()
                    .find(|b| b.id() == book_id && b.source_id() == source_id)
                {
                    book.base_mut().in_library = in_library;
                }

                let b_id = book_id.clone();
                let s_id = source_id.clone();

                Task::perform(
                    async move {
                        let res = db
                            .set_in_library(&b_id, &s_id, in_library)
                            .await
                            .map_err(|e| e.to_string());
                        Message::LibraryStatusUpdated(b_id, s_id, in_library, res)
                    },
                    |msg| msg,
                )
            }
            Message::LibraryStatusUpdated(book_id, source_id, in_library, res) => {
                if let Err(e) = res {
                    eprintln!("Failed to update library status: {e}");
                    // Revert on failure
                    if let Some(ref mut book) = self.viewed_book
                        && book.id() == book_id
                        && book.source_id() == source_id
                    {
                        book.base_mut().in_library = !in_library;
                    }
                    if let Some(book) = self
                        .books
                        .iter_mut()
                        .find(|b| b.id() == book_id && b.source_id() == source_id)
                    {
                        book.base_mut().in_library = !in_library;
                    }
                } else {
                    // Trigger a reload of library books
                    if let Some(db) = &self.database {
                        let db = Arc::clone(db);
                        return Task::perform(
                            async move { db.get_library_books().await.unwrap_or_default() },
                            Message::LibraryLoaded,
                        );
                    }
                }
                Task::none()
            }
            Message::ForceSyncBook(id) => {
                self.show_book_menu = false;
                let db = match &self.database {
                    Some(db) => Arc::clone(db),
                    None => return Task::none(),
                };
                let book = match &self.viewed_book {
                    Some(b) => b,
                    None => return Task::none(),
                };
                let source = self
                    .sources
                    .iter()
                    .find(|s| s.source.id == book.source_id())
                    .cloned();

                if let Some(source) = source {
                    self.is_loading_chapter = true;
                    self.loading_text =
                        Some("Syncing book details & chapters list from web...".to_string());
                    Task::perform(
                        async move { book_core::api::get_book(&db, &source, &id, true, true).await },
                        Message::BookFetchedAndView,
                    )
                } else {
                    Task::none()
                }
            }
            Message::ToggleBookMenu => {
                self.show_book_menu = !self.show_book_menu;
                Task::none()
            }
            Message::ImportEpub => {
                let Some(database) = self.database.clone() else {
                    return Task::none();
                };

                Task::perform(
                    async move {
                        #[cfg(target_os = "android")]
                        {
                            // A copy in the app's cache; the import keeps its own.
                            let Some(path) = crate::android::pick_epub().await? else {
                                return Err("No EPUB file selected".to_string());
                            };
                            let imported = book_core::import_local_file(&database, &path)
                                .await
                                .map_err(|e| e.to_string());
                            let _ = std::fs::remove_file(&path);
                            imported
                        }
                        #[cfg(not(target_os = "android"))]
                        {
                            let selected = rfd::AsyncFileDialog::new()
                                .add_filter("EPUB books", &["epub"])
                                .pick_file()
                                .await;
                            let Some(file) = selected else {
                                return Err("No EPUB file selected".to_string());
                            };
                            book_core::import_local_file(&database, file.path())
                                .await
                                .map_err(|e| e.to_string())
                        }
                    },
                    Message::EpubImported,
                )
            }
            Message::EpubImported(result) => {
                match result {
                    Ok(book) => {
                        self.books.push(book.clone());
                        self.viewed_book = Some(book);
                        self.active_tab = Tab::Library;
                    }
                    Err(error) if error != "No EPUB file selected" => {
                        eprintln!("Failed to import EPUB: {error}");
                    }
                    Err(_) => {}
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    pub(super) fn render_library(&self, is_mobile: bool) -> Element<'_, Message> {
        let library_books: Vec<&Book> = self.books.iter().filter(|b| b.base().in_library).collect();
        let count_text = format!(
            "{} {}",
            library_books.len(),
            if library_books.len() == 1 {
                "book"
            } else {
                "books"
            }
        );

        let title_row = row![
            bold_text("My Library")
                .size(if is_mobile { 20 } else { 24 })
                .color(theme::TEXT_SLATE_50),
            space_y(0.0),
            container(text(count_text).size(12).color(theme::ACCENT_INDIGO_400))
                .padding([3, 10])
                .style(theme::pill(
                    theme::ACCENT_INDIGO_MUTED,
                    iced::Color::TRANSPARENT
                )),
            space_fill_x(),
        ]
        // Only web novels get new chapters; an empty or EPUB-only library has nothing to check.
        .push(
            self.books
                .iter()
                .any(|b| b.base().in_library && matches!(b, Book::WebNovel(_)))
                .then(|| self.update_check_button()),
        )
        .push(
            button(icon(Icon::Refresh, 15.0, theme::TEXT_SLATE_300))
                .on_press(Message::LoadLibrary)
                .padding(8)
                .style(theme::secondary_button),
        )
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let content: Element<'_, Message> = if self.is_loading_library {
            container(
                column![
                    icon(Icon::Loader, 28.0, theme::TEXT_SLATE_500),
                    space_y(10.0),
                    text("Loading library books...")
                        .size(15)
                        .color(theme::TEXT_SLATE_400),
                ]
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        } else if library_books.is_empty() {
            container(
                column![
                    container(icon(Icon::Library, 34.0, theme::ACCENT_INDIGO_400))
                        .padding(18)
                        .style(theme::pill(
                            theme::ACCENT_INDIGO_MUTED,
                            iced::Color::TRANSPARENT
                        )),
                    space_y(14.0),
                    bold_text("Your library is empty")
                        .size(19)
                        .color(theme::TEXT_SLATE_50),
                    space_y(6.0),
                    text("Explore online sources or search to add novels here.")
                        .size(13)
                        .color(theme::TEXT_SLATE_400),
                    space_y(16.0),
                    row![
                        button(icon_label(
                            Icon::Compass,
                            "Explore Discover",
                            13,
                            theme::TEXT_SLATE_50
                        ))
                        .on_press(Message::TabSelected(Tab::Discover))
                        .padding([10, 18])
                        .style(theme::primary_button),
                        button(icon_label(
                            Icon::FileUp,
                            "Import EPUB",
                            13,
                            theme::TEXT_SLATE_50
                        ))
                        .on_press(Message::ImportEpub)
                        .padding([10, 18])
                        .style(theme::secondary_button),
                    ]
                    .spacing(10),
                ]
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        } else {
            let (cover_w, cover_h) = if is_mobile {
                (54.0, 78.0)
            } else {
                (64.0, 92.0)
            };

            let mut grouped_books: BTreeMap<String, Vec<&Book>> = BTreeMap::new();
            for book in &library_books {
                let group_name = match book {
                    Book::Novel(novel) => novel
                        .volume
                        .series_title
                        .clone()
                        .or_else(|| novel.volume.series_id.clone())
                        .unwrap_or_else(|| "Standalone Books".to_string()),
                    Book::WebNovel(webnovel) => webnovel
                        .volume
                        .series_title
                        .clone()
                        .or_else(|| webnovel.volume.series_id.clone())
                        .unwrap_or_else(|| "Standalone Books".to_string()),
                };
                grouped_books.entry(group_name).or_default().push(book);
            }

            let mut books_col = column![].spacing(if is_mobile { 8 } else { 10 });

            for (group_name, mut group_books) in grouped_books {
                group_books.sort_by_key(|book| match book {
                    Book::Novel(novel) => novel.volume.number.unwrap_or(i32::MAX),
                    Book::WebNovel(webnovel) => webnovel.volume.number.unwrap_or(i32::MAX),
                });

                if group_name != "Standalone Books" {
                    books_col = books_col.push(
                        row![
                            bold_text(group_name.clone())
                                .size(if is_mobile { 16 } else { 18 })
                                .color(theme::TEXT_SLATE_50),
                            space_fill_x(),
                            text(format!(
                                "{} volume{}",
                                group_books.len(),
                                if group_books.len() == 1 { "" } else { "s" }
                            ))
                            .size(12)
                            .color(theme::TEXT_SLATE_400),
                        ]
                        .align_y(Alignment::Center)
                        .padding(iced::Padding {
                            top: 8.0,
                            right: 2.0,
                            bottom: 2.0,
                            left: 2.0,
                        }),
                    );
                }

                for book in group_books {
                    let base = book.base();
                    let cover = book_cover(base, cover_w, cover_h);

                    let rating: Option<Element<'_, Message>> = (base.rating > 0.0).then(|| {
                        row![
                            icon(Icon::Star, 11.0, theme::STAR_AMBER),
                            text(format!("{:.1}", base.rating))
                                .size(12)
                                .color(theme::STAR_AMBER),
                        ]
                        .spacing(4)
                        .align_y(Alignment::Center)
                        .into()
                    });

                    let status_label = (!base.status.is_empty()).then_some(&base.status);
                    let (new_chapters, progress) = match book {
                        Book::WebNovel(wn) => (wn.new_chapters, None),
                        Book::Novel(novel) => (0, Some(novel.read_fraction())),
                    };
                    let volume_label = match book {
                        Book::Novel(novel) => {
                            novel.volume.number.map(|number| format!("Vol. {number}"))
                        }
                        Book::WebNovel(webnovel) => webnovel
                            .volume
                            .number
                            .map(|number| format!("Vol. {number}")),
                    };

                    let mut meta = row![]
                        .push(rating)
                        .push(
                            status_label
                                .map(|label| text(label).size(12).color(theme::TEXT_SLATE_400)),
                        )
                        .push(
                            volume_label
                                .map(|label| text(label).size(12).color(theme::ACCENT_INDIGO_400)),
                        )
                        .spacing(10)
                        .align_y(Alignment::Center);
                    if let Some(progress) = progress.filter(|p| *p > 0.0) {
                        meta = meta.push(
                            text(format!("{:.0}% read", progress * 100.0))
                                .size(12)
                                .color(theme::TEXT_SLATE_400),
                        );
                    }
                    if new_chapters > 0 {
                        meta = meta.push(
                            container(
                                bold_text(format!("+{new_chapters} new"))
                                    .size(11)
                                    .color(theme::SUCCESS_GREEN),
                            )
                            .padding([2, 8])
                            .style(theme::pill(
                                theme::SUCCESS_GREEN_MUTED,
                                iced::Color::TRANSPARENT,
                            )),
                        );
                    }

                    let book_info = column![
                        bold_text(&base.title)
                            .size(if is_mobile { 14 } else { 16 })
                            .color(theme::TEXT_SLATE_50),
                    ]
                    .push((!base.author.is_empty()).then(|| {
                        text(&base.author)
                            .size(if is_mobile { 12 } else { 13 })
                            .color(theme::TEXT_SLATE_400)
                    }))
                    .push(meta)
                    .spacing(5)
                    .width(Length::Fill);

                    let card_row = row![
                        cover,
                        book_info,
                        icon(Icon::ChevronRight, 18.0, theme::TEXT_SLATE_500)
                    ]
                    .spacing(16)
                    .align_y(Alignment::Center)
                    .width(Length::Fill);

                    let book_item = button(card_row)
                        .on_press(Message::ViewBook(Some(book.clone())))
                        .padding(if is_mobile { 10 } else { 12 })
                        .width(Length::Fill)
                        .style(theme::card_button);

                    books_col = books_col.push(book_item);
                }
            }

            scrollable(books_col).into()
        };

        let summary = self
            .update_summary
            .as_deref()
            .map(|s| text(s).size(12).color(theme::TEXT_SLATE_400));
        column![title_row]
            .push(summary)
            .push(space_y(15.0))
            .push(content)
            .spacing(5)
            .width(Length::Fill)
            .into()
    }

    /// Displays a freshly loaded book, unless it's the series behind the open volume.
    fn show_loaded_book(&mut self, mut book: Book) -> Task<Message> {
        if let Some(open) = self.viewed_book.as_ref().filter(|b| same_book(b, &book)) {
            keep_newer_progress(&mut book, open);
        }
        // A late refresh of the series page while a volume is open.
        if let Some(parent) = &mut self.parent_series
            && same_book(parent, &book)
        {
            *parent = book;
            return Task::none();
        }
        self.keep_parent_series_for(&book);
        // Opening the book is seeing its new chapters.
        let mut clear_badge = Task::none();
        if let Book::WebNovel(webnovel) = &mut book
            && webnovel.new_chapters > 0
        {
            webnovel.new_chapters = 0;
            if let Some(db) = self.database.clone() {
                let seen = webnovel.clone();
                clear_badge = Task::perform(
                    async move { book_core::api::mark_new_chapters_seen(&db, &seen).await },
                    |res| {
                        if let Err(err) = res {
                            eprintln!("Failed to clear new chapters: {err}");
                        }
                        Message::DatabaseUpdated
                    },
                );
            }
        }
        self.update_library_copy(book.clone());
        self.viewed_book = Some(book.clone());
        Task::batch([
            clear_badge,
            Self::cover_task(&book),
            self.load_missing_chapters(&book),
        ])
    }

    /// Fetches the book's cover if it isn't on disk yet, then redraws so it
    /// shows up as soon as it arrives (instead of at the next mouse move).
    fn cover_task(book: &Book) -> Task<Message> {
        let base = book.base();
        if base.cover_url.is_empty() {
            return Task::none();
        }
        let (source_id, book_id, cover_url) = (
            base.source_id.clone(),
            base.id.clone(),
            base.cover_url.clone(),
        );
        Task::perform(
            async move {
                book_core::storage::download_cover_if_needed(&source_id, &book_id, &cover_url)
                    .await
                    .ok_or_else(|| "Failed to download cover".to_string())
            },
            Message::ImageDownloaded,
        )
    }

    /// "Check for updates", or the check's progress while it runs.
    fn update_check_button(&self) -> Element<'_, Message> {
        let label = match &self.update_check {
            Some(check) => format!(
                "Checking {}/{}...",
                check.total - check.queue.len(),
                check.total
            ),
            None => "Check for updates".to_string(),
        };
        button(icon_label(Icon::Download, label, 12, theme::TEXT_SLATE_50))
            .on_press_maybe(
                self.update_check
                    .is_none()
                    .then_some(Message::CheckForUpdates),
            )
            .padding([8, 14])
            .style(theme::primary_button)
            .into()
    }

    /// Checks the next queued book, or finishes the check with a summary.
    fn check_next_book(&mut self) -> Task<Message> {
        let Some(check) = self.update_check.as_mut() else {
            return Task::none();
        };
        let Some((source_id, book_id)) = check.queue.pop() else {
            let mut summary = match check.updated {
                0 => "No new chapters.".to_string(),
                1 => "1 book has new chapters.".to_string(),
                n => format!("{n} books have new chapters."),
            };
            if !check.failed.is_empty() {
                summary.push_str(&format!(" Couldn't check: {}.", check.failed.join(", ")));
            }
            self.update_summary = Some(summary);
            self.update_check = None;
            return Task::none();
        };
        let (Some(db), Some(source)) = (
            self.database.clone(),
            self.sources
                .iter()
                .find(|s| s.source.id == source_id)
                .cloned(),
        ) else {
            return Task::done(Message::BookChecked(
                self.update_generation,
                book_id,
                Err("source or database missing".into()),
            ));
        };
        let title = self
            .books
            .iter()
            .find(|b| b.id() == book_id && b.source_id() == source_id)
            .map(|b| b.base().title.clone())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| book_id.clone());
        let generation = self.update_generation;
        Task::perform(
            async move {
                let res = book_core::api::check_for_new_chapters(&db, &source, &book_id).await;
                Message::BookChecked(generation, title, res)
            },
            |msg| msg,
        )
    }

    /// Fetches the chapter pages a web novel's count says are missing.
    fn load_missing_chapters(&self, book: &Book) -> Task<Message> {
        if matches!(book, Book::Novel(novel) if novel.file_path.is_some()) {
            return Task::none();
        }

        if let Book::WebNovel(webnovel) = book {
            let total_count = webnovel.chapters_count as usize;
            let current_count = webnovel.chapters.len();
            if current_count < total_count {
                let page_size = 100; // Default chapters per page
                let next_page = (current_count / page_size) as i32 + 1;
                return self.fetch_chapters_page(
                    webnovel.base.source_id.clone(),
                    webnovel.base.id.clone(),
                    next_page,
                );
            }
        }
        Task::none()
    }

    fn update_library_copy(&mut self, mut book: Book) {
        match self.books.iter_mut().find(|b| same_book(b, &book)) {
            Some(existing) => {
                keep_newer_progress(&mut book, existing);
                *existing = book;
            }
            None => self.books.push(book),
        }
    }

    /// Forget the remembered series unless `book` is one of its volumes.
    fn keep_parent_series_for(&mut self, book: &Book) {
        let is_volume = matches!(
            &self.parent_series,
            Some(Book::WebNovel(series))
                if series.base.source_id == book.source_id()
                    && series.chapters.iter().any(|v| v.id == book.id())
        );
        if !is_volume {
            self.parent_series = None;
        }
    }

    pub(super) fn render_book_detail<'a>(
        &'a self,
        book: &'a Book,
        is_mobile: bool,
    ) -> Element<'a, Message> {
        // Back from a volume goes to its series, otherwise to the tab it was opened from.
        let back_label = match (&self.parent_series, self.active_tab) {
            (Some(_), _) => "Series",
            (None, Tab::Library) => "Library",
            (None, Tab::Discover) => "Discover",
            (None, Tab::Search) => "Search",
            (None, Tab::Settings) => "Back",
        };
        let back_btn = button(icon_label(
            Icon::ArrowLeft,
            back_label,
            13,
            theme::TEXT_SLATE_200,
        ))
        .on_press(Message::ViewBook(None))
        .padding([7, 12])
        .style(theme::ghost_button);

        let header = container(row![back_btn].align_y(Alignment::Center))
            .width(Length::Fill)
            .padding(if is_mobile { [8, 8] } else { [10, 20] })
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_950)),
                border: iced::Border {
                    color: theme::BORDER_SLATE_800,
                    width: 1.0,
                    ..Default::default()
                },
                ..Default::default()
            });

        let detail_element = match book {
            Book::Novel(novel) => novel.render_detail(self.show_book_menu, is_mobile),
            Book::WebNovel(wn) => wn.render_detail(self.show_book_menu, is_mobile),
        };

        container(column![header, detail_element])
            .width(Length::Fill)
            .height(Length::Fill)
            .style(theme::page)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use book_core::models::{BaseBook, Chapter, WebNovel};

    fn book(id: &str, last_read: i64, progress: f32) -> Book {
        Book::WebNovel(WebNovel {
            base: BaseBook {
                id: id.to_string(),
                source_id: "source".to_string(),
                ..BaseBook::default()
            },
            chapters: vec![Chapter {
                id: "c1".to_string(),
                last_read,
                progress,
                ..Chapter::default()
            }],
            ..WebNovel::default()
        })
    }

    #[test]
    fn late_refresh_does_not_reopen_a_book_you_left() {
        let (mut app, _) = MyApp::new();
        let _ = app.update_library(Message::BookRefreshed(Ok(book("left", 0, 0.0))));
        assert!(app.viewed_book.is_none());
        assert_eq!(app.books.len(), 1);
    }

    #[test]
    fn late_refresh_does_not_undo_newer_reading() {
        let (mut app, _) = MyApp::new();
        app.viewed_book = Some(book("open", 200, 0.75));
        let _ = app.update_library(Message::BookRefreshed(Ok(book("open", 100, 0.25))));
        let chapter = &app.viewed_book.as_ref().unwrap().chapters()[0];
        assert_eq!((chapter.last_read, chapter.progress), (200, 0.75));
    }

    #[test]
    fn failed_book_load_is_reported() {
        let (mut app, _) = MyApp::new();
        let _ = app.update_library(Message::BookFetchedAndView(Err("offline".to_string())));
        assert_eq!(app.load_error.as_deref(), Some("offline"));
    }
}
