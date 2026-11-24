use iced::widget::{Image, button, column, container, row, scrollable, text};
use iced::{Alignment, Element, Length, Task};
use std::collections::BTreeMap;
use std::sync::Arc;

use book_core::models::Book;

use crate::book_render::RenderIcedBook;
use crate::helpers::{bold_text, space_fill_x, space_y};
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
        let delay = if source.config.rate_limit.is_some() { 0 } else { 500 };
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
                        if let Some(Book::WebNovel(wn)) = self.books.iter_mut().find(|b| {
                            b.id() == update.book_id && b.source_id() == update.source_id
                        }) {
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
                .padding(iced::Padding {
                    top: 3.0,
                    right: 8.0,
                    bottom: 3.0,
                    left: 8.0
                })
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                    border: iced::Border {
                        color: theme::BORDER_SLATE_700,
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..Default::default()
                }),
            space_fill_x(),
            button(
                row![
                    text("🔄").size(13),
                    bold_text(" Refresh").size(12).color(theme::TEXT_SLATE_50),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
            )
            .on_press(Message::LoadLibrary)
            .style(|_, status| button::Style {
                background: Some(iced::Background::Color(
                    if status == button::Status::Hovered {
                        theme::ACCENT_INDIGO_600
                    } else {
                        theme::ACCENT_INDIGO_500
                    }
                )),
                border: iced::Border {
                    radius: 6.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .padding(iced::Padding {
                top: 7.0,
                right: 12.0,
                bottom: 7.0,
                left: 12.0
            })
        ]
        .push(self.update_check_button())
        .spacing(10)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let content: Element<'_, Message> = if self.is_loading_library {
            container(
                column![
                    text("⏳").size(32),
                    space_y(8.0),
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
                    text("📚").size(48),
                    space_y(10.0),
                    bold_text("Your library is empty")
                        .size(19)
                        .color(theme::TEXT_SLATE_50),
                    space_y(6.0),
                    text("Explore online sources or search to add novels here.")
                        .size(13)
                        .color(theme::TEXT_SLATE_400),
                    space_y(16.0),
                    button(
                        row![
                            text("🧭").size(14),
                            bold_text(" Explore Discover")
                                .size(13)
                                .color(theme::TEXT_SLATE_50),
                        ]
                        .spacing(8)
                        .align_y(Alignment::Center)
                    )
                    .on_press(Message::TabSelected(Tab::Discover))
                    .padding(iced::Padding {
                        top: 10.0,
                        right: 18.0,
                        bottom: 10.0,
                        left: 18.0
                    })
                    .style(|_, status| button::Style {
                        background: Some(iced::Background::Color(
                            if status == button::Status::Hovered {
                                theme::ACCENT_INDIGO_600
                            } else {
                                theme::ACCENT_INDIGO_500
                            }
                        )),
                        border: iced::Border {
                            radius: 8.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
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
                (55.0, 75.0)
            } else {
                (65.0, 90.0)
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
                    let cover: Element<'_, Message> = if let Some(path) =
                        book_core::storage::get_cover_path(
                            &base.source_id,
                            &base.id,
                            &base.cover_url,
                        ) {
                        if path.exists() {
                            let img = Image::new(iced::widget::image::Handle::from_path(path));
                            img.width(cover_w)
                                .height(cover_h)
                                .content_fit(iced::ContentFit::Cover)
                                .into()
                        } else {
                            container(text("📖").size(24))
                                .width(Length::Fixed(cover_w))
                                .height(Length::Fixed(cover_h))
                                .align_x(Alignment::Center)
                                .align_y(Alignment::Center)
                                .style(|_| container::Style {
                                    background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                                    border: iced::Border {
                                        color: theme::BORDER_SLATE_700,
                                        width: 1.0,
                                        radius: 6.0.into(),
                                    },
                                    ..Default::default()
                                })
                                .into()
                        }
                    } else {
                        container(text("📖").size(24))
                            .width(Length::Fixed(cover_w))
                            .height(Length::Fixed(cover_h))
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center)
                            .style(|_| container::Style {
                                background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                                border: iced::Border {
                                    color: theme::BORDER_SLATE_700,
                                    width: 1.0,
                                    radius: 6.0.into(),
                                },
                                ..Default::default()
                            })
                            .into()
                    };

                    let cover_container = container(cover).style(|_| container::Style {
                        border: iced::Border {
                            radius: 6.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    });

                    let rating_label = if base.rating > 0.0 {
                        format!("⭐ {:.1}", base.rating)
                    } else {
                        "⭐ -".to_string()
                    };

                    let status_label = if base.status.is_empty() {
                        "Novel"
                    } else {
                        &base.status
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

                    let book_info = column![
                        bold_text(&base.title)
                            .size(if is_mobile { 14 } else { 16 })
                            .color(theme::TEXT_SLATE_50),
                        text(&base.author)
                            .size(if is_mobile { 12 } else { 13 })
                            .color(theme::TEXT_SLATE_400),
                        space_y(2.0),
                        row![
                            text(rating_label).size(11).color(theme::STAR_AMBER),
                            text("•").size(11).color(theme::TEXT_SLATE_500),
                            text(status_label).size(11).color(theme::TEXT_SLATE_400),
                            volume_label
                                .map(|label| text(format!("• {label}"))
                                    .size(11)
                                    .color(theme::ACCENT_INDIGO_400))
                                .unwrap_or_else(|| text("").size(11)),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center),
                    ]
                    .spacing(3)
                    .width(Length::Fill);

                    let arrow = text("→").size(16).color(theme::TEXT_SLATE_500);

                    let card_row = row![cover_container, book_info, arrow]
                        .spacing(14)
                        .align_y(Alignment::Center)
                        .width(Length::Fill);

                    let book_item = button(card_row)
                        .on_press(Message::ViewBook(Some(book.clone())))
                        .padding(if is_mobile { 10 } else { 12 })
                        .width(Length::Fill)
                        .style(|_, status| button::Style {
                            background: Some(iced::Background::Color(
                                if status == button::Status::Hovered {
                                    theme::BG_SLATE_750
                                } else {
                                    theme::BG_SLATE_850
                                },
                            )),
                            border: iced::Border {
                                color: theme::BORDER_SLATE_800,
                                width: 1.0,
                                radius: 10.0.into(),
                            },
                            ..Default::default()
                        });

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
        Task::batch([clear_badge, self.load_missing_chapters(&book)])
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
        button(bold_text(label).size(12).color(theme::TEXT_SLATE_50))
            .on_press_maybe(self.update_check.is_none().then_some(Message::CheckForUpdates))
            .padding([7, 12])
            .style(|_, status| button::Style {
                background: Some(iced::Background::Color(match status {
                    button::Status::Hovered => theme::BG_SLATE_750,
                    _ => theme::BG_SLATE_800,
                })),
                text_color: theme::TEXT_SLATE_50,
                border: iced::Border {
                    color: theme::BORDER_SLATE_700,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            })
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
            self.sources.iter().find(|s| s.source.id == source_id).cloned(),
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
        let back_btn = button(
            row![
                text("←").size(16).color(theme::TEXT_SLATE_50),
                bold_text(" Back").size(13).color(theme::TEXT_SLATE_50),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .on_press(Message::ViewBook(None))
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
                radius: 8.0.into(),
            },
            ..Default::default()
        })
        .padding(iced::Padding {
            top: 8.0,
            right: 14.0,
            bottom: 8.0,
            left: 14.0,
        });

        let detail_element = match book {
            Book::Novel(novel) => novel.render_detail(self.show_book_menu, is_mobile),
            Book::WebNovel(wn) => wn.render_detail(self.show_book_menu, is_mobile),
        };

        column![
            back_btn,
            space_y(if is_mobile { 10.0 } else { 16.0 }),
            detail_element,
        ]
        .spacing(6)
        .width(Length::Fill)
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
