use iced::widget::{button, column, container, row, scrollable, text};
use iced::{Alignment, Element, Length, Task};
use std::sync::Arc;

use book_core::models::Book;

use crate::book_render::RenderIcedBook;
use crate::helpers::{bold_text, space_fill_x, space_y};
use crate::theme;

use super::{Message, MyApp, same_book};

/// Pause between background book-detail requests on Discover.
const DISCOVER_REQUEST_GAP_MS: u64 = 800;
/// Back-off after a 429: starts here and doubles on each further 429, up to the max.
const DISCOVER_BACKOFF_MIN_MS: u64 = 5_000;
const DISCOVER_BACKOFF_MAX_MS: u64 = 60_000;

fn is_rate_limited(err: &str) -> bool {
    err.contains("429") || err.contains("Too Many Requests")
}

impl MyApp {
    pub(super) fn update_discover(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::LoadDiscoverData => {
                // Stop any background chain still filling the previous page.
                self.discover_fetch_generation += 1;
                self.discover_fetch_queue.clear();
                self.is_loading_discover = true;
                self.discover_error = None;
                let source = self.selected_source().cloned();

                if let Some(source) = source
                    && (source.source.id != "local")
                {
                    let source_id = source.source.id.clone();
                    Task::perform(
                        async move { book_core::api::get_discover_page(&source).await },
                        move |result| Message::DiscoverDataLoaded(source_id.clone(), result),
                    )
                } else {
                    self.is_loading_discover = false;
                    Task::none()
                }
            }
            Message::DiscoverDataLoaded(source_id, result) => {
                // A slow page from a source the user already switched away from.
                if self.selected_source().map(|s| s.source.id.as_str()) != Some(&source_id) {
                    return Task::none();
                }
                self.is_loading_discover = false;
                match result {
                    Ok(sections) => {
                        self.discover_sections = sections;
                        self.discover_error = None;
                    }
                    Err(err) => {
                        self.discover_sections = Vec::new();
                        self.discover_error = Some(err);
                        return Task::none();
                    }
                }

                let ids: Vec<String> = self
                    .discover_sections
                    .iter()
                    .flat_map(|section| section.books.clone())
                    .collect();

                let db = match &self.database {
                    Some(db) => Arc::clone(db),
                    None => return Task::none(),
                };

                // Fetch cached, non-stale books from local database instantly in the background
                Task::perform(
                    {
                        let source_id = source_id.clone();
                        async move { book_core::api::get_fresh_cached_books(&db, &source_id, ids).await }
                    },
                    move |result| Message::FreshCachedBooksLoaded(source_id.clone(), result),
                )
            }
            Message::FreshCachedBooksLoaded(source_id, res) => {
                let Some(source) = self
                    .selected_source()
                    .filter(|s| s.source.id == source_id)
                    .cloned()
                else {
                    return Task::none();
                };
                match res {
                    Ok(cached_books) => {
                        for book in cached_books {
                            if !self.books.iter().any(|b| same_book(b, &book)) {
                                self.books.push(book);
                            }
                        }
                    }
                    Err(err) => {
                        eprintln!("Failed to load cached discover books: {err}");
                    }
                }

                let existing_ids: std::collections::HashSet<_> = self
                    .books
                    .iter()
                    .filter(|book| book.source_id() == source_id)
                    .filter(|book| !book.base().title.trim().is_empty())
                    .map(|b| b.id().to_string())
                    .collect();

                let mut seen = std::collections::HashSet::new();
                self.discover_fetch_queue = self
                    .discover_sections
                    .iter()
                    .flat_map(|section| section.books.iter())
                    .filter(|id| !existing_ids.contains(*id) && seen.insert(*id))
                    .cloned()
                    .collect();
                self.discover_fetch_source = Some(source);
                self.discover_fetch_generation += 1;
                self.discover_backoff_ms = 0;

                // Start sequential background fetching of only the remaining uncached/stale books
                Task::done(Message::FetchNextDiscoverBook(
                    self.discover_fetch_generation,
                ))
            }
            Message::FetchNextDiscoverBook(generation) => {
                if generation != self.discover_fetch_generation
                    || self.discover_fetch_queue.is_empty()
                {
                    return Task::none();
                }
                let (Some(db), Some(source)) =
                    (self.database.clone(), self.discover_fetch_source.clone())
                else {
                    return Task::none();
                };
                let id = self.discover_fetch_queue.remove(0);
                // One request at a time, with room to breathe; longer after a 429.
                let delay = std::time::Duration::from_millis(
                    DISCOVER_REQUEST_GAP_MS + self.discover_backoff_ms,
                );
                Task::perform(
                    async move {
                        tokio::time::sleep(delay).await;
                        let res = book_core::api::get_book(&db, &source, &id, false, false).await;
                        Message::DiscoverBookFetched(generation, id, res)
                    },
                    |msg| msg,
                )
            }
            Message::DiscoverBookFetched(generation, id, result) => {
                match result {
                    Ok(book) => {
                        self.discover_backoff_ms = 0;
                        if let Some(existing) = self.books.iter_mut().find(|b| same_book(b, &book))
                        {
                            if existing.base().title.trim().is_empty() {
                                *existing = book;
                            }
                        } else {
                            self.books.push(book);
                        }
                    }
                    Err(err) if is_rate_limited(&err) => {
                        // Slow down and try the same book again.
                        self.discover_backoff_ms = (self.discover_backoff_ms * 2)
                            .clamp(DISCOVER_BACKOFF_MIN_MS, DISCOVER_BACKOFF_MAX_MS);
                        eprintln!(
                            "Rate limited while loading Discover; waiting {}s",
                            self.discover_backoff_ms / 1000
                        );
                        if generation == self.discover_fetch_generation {
                            self.discover_fetch_queue.insert(0, id);
                        }
                    }
                    Err(err) => {
                        eprintln!("Failed to fetch discover book {id}: {err}");
                    }
                }
                Task::done(Message::FetchNextDiscoverBook(generation))
            }
            Message::SourceSelected(id) => {
                self.selected_source_id = Some(id);
                self.discover_sections.clear();
                self.discover_keyword.clear();
                self.discover_search_results = None;
                self.discover_search_error = None;
                self.is_discover_searching = false;
                Task::done(Message::LoadDiscoverData)
            }
            Message::DiscoverSearchKeywordChanged(keyword) => {
                self.discover_keyword = keyword;
                Task::none()
            }
            Message::ClearDiscoverSearch => {
                self.discover_keyword.clear();
                self.discover_search_results = None;
                self.discover_search_error = None;
                self.is_discover_searching = false;
                Task::none()
            }
            Message::TriggerDiscoverSearch => {
                if self.discover_keyword.trim().is_empty() {
                    return Task::none();
                }
                let source = self
                    .sources
                    .iter()
                    .find(|s| Some(&s.source.id) == self.selected_source_id.as_ref())
                    .filter(|s| s.source.id != "local" && s.config.search.is_some())
                    .cloned();

                if let Some(source) = source {
                    self.is_discover_searching = true;
                    self.discover_search_results = None;
                    self.discover_search_error = None;
                    let keyword = self.discover_keyword.clone();
                    Task::perform(
                        async move { book_core::api::search_books(&source, &keyword, None).await },
                        Message::DiscoverSearchResultsLoaded,
                    )
                } else {
                    self.discover_search_error =
                        Some("Selected source does not support search".to_string());
                    Task::none()
                }
            }
            Message::DiscoverSearchResultsLoaded(result) => {
                self.is_discover_searching = false;
                match result {
                    Ok(results) => {
                        let cover_tasks = Self::cover_download_tasks(&results);
                        self.discover_search_results = Some(results);
                        self.discover_search_error = None;
                        Task::batch(cover_tasks)
                    }
                    Err(err) => {
                        self.discover_search_results = None;
                        self.discover_search_error = Some(err);
                        Task::none()
                    }
                }
            }
            _ => Task::none(),
        }
    }

    pub(super) fn render_discover(&self, is_mobile: bool) -> Element<'_, Message> {
        let title_row = row![
            bold_text("Discover Novels")
                .size(if is_mobile { 20 } else { 24 })
                .color(theme::TEXT_SLATE_50),
            space_fill_x(),
            button(
                row![
                    text("🔄").size(13),
                    bold_text(" Refresh").size(12).color(theme::TEXT_SLATE_50),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
            )
            .on_press(Message::LoadDiscoverData)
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
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let source_buttons =
            row(self
                .sources
                .iter()
                .filter(|s| s.source.id != "local")
                .map(|source| {
                    let is_selected = Some(&source.source.id) == self.selected_source_id.as_ref();
                    let label = bold_text(&source.source.name)
                        .size(12)
                        .color(if is_selected {
                            theme::TEXT_SLATE_50
                        } else {
                            theme::TEXT_SLATE_300
                        });

                    button(container(label).padding(iced::Padding {
                        top: 4.0,
                        right: 10.0,
                        bottom: 4.0,
                        left: 10.0,
                    }))
                    .on_press(Message::SourceSelected(source.source.id.clone()))
                    .style(move |_, status| {
                        let bg_color = if is_selected {
                            theme::ACCENT_INDIGO_600
                        } else if status == button::Status::Hovered {
                            theme::BG_SLATE_750
                        } else {
                            theme::BG_SLATE_850
                        };
                        button::Style {
                            background: Some(iced::Background::Color(bg_color)),
                            border: iced::Border {
                                color: if is_selected {
                                    theme::ACCENT_INDIGO_500
                                } else {
                                    theme::BORDER_SLATE_700
                                },
                                width: 1.0,
                                radius: 20.0.into(),
                            },
                            ..Default::default()
                        }
                    })
                    .into()
                }))
            .spacing(8)
            .align_y(Alignment::Center);

        let horiz_direction =
            scrollable::Direction::Horizontal(iced::widget::scrollable::Scrollbar::default());
        let source_selector = column![
            row![
                text("Source:").size(13).color(theme::TEXT_SLATE_400),
                space_y(0.0),
                scrollable(source_buttons).direction(horiz_direction),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        ];

        let selected_source_name = self
            .sources
            .iter()
            .find(|s| Some(&s.source.id) == self.selected_source_id.as_ref())
            .map(|s| s.source.name.as_str())
            .unwrap_or("source");

        let discover_placeholder = format!("Search {selected_source_name}...");
        let discover_input = Self::styled_search_input(
            &discover_placeholder,
            &self.discover_keyword,
            Message::DiscoverSearchKeywordChanged,
            Message::TriggerDiscoverSearch,
        );

        let discover_search_btn =
            Self::search_action_button("Search", Message::TriggerDiscoverSearch);

        let clear_btn: Option<Element<'_, Message>> = if self.discover_search_results.is_some()
            || self.discover_search_error.is_some()
            || !self.discover_keyword.is_empty()
        {
            Some(
                button(bold_text("Clear").size(12).color(theme::TEXT_SLATE_300))
                    .on_press(Message::ClearDiscoverSearch)
                    .padding(iced::Padding {
                        top: 12.0,
                        right: 14.0,
                        bottom: 12.0,
                        left: 14.0,
                    })
                    .style(|_, status| button::Style {
                        background: Some(iced::Background::Color(
                            if status == button::Status::Hovered {
                                theme::BG_SLATE_750
                            } else {
                                theme::BG_SLATE_850
                            },
                        )),
                        border: iced::Border {
                            color: theme::BORDER_SLATE_700,
                            width: 1.0,
                            radius: 8.0.into(),
                        },
                        ..Default::default()
                    })
                    .into(),
            )
        } else {
            None
        };

        let discover_search_bar: Element<'_, Message> = if is_mobile {
            let mut col =
                column![discover_input, discover_search_btn.width(Length::Fill)].spacing(8);
            if let Some(clear) = clear_btn {
                col = col.push(clear);
            }
            col.width(Length::Fill).into()
        } else {
            let mut row_items = row![discover_input, discover_search_btn].spacing(10);
            if let Some(clear) = clear_btn {
                row_items = row_items.push(clear);
            }
            row_items.width(Length::Fill).into()
        };

        let content: Element<'_, Message> = if self.is_discover_searching {
            container(
                column![
                    text("🔍").size(32),
                    space_y(8.0),
                    text(format!("Searching {selected_source_name}..."))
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
        } else if let Some(err) = &self.discover_search_error {
            container(
                column![
                    bold_text("Search failed").size(17).color(theme::ERROR_RED),
                    space_y(8.0),
                    text(err).size(13).color(theme::TEXT_SLATE_300),
                ]
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        } else if let Some(results) = &self.discover_search_results {
            self.render_search_results_list(results, is_mobile, false)
        } else if self.is_loading_discover {
            container(
                column![
                    text("⏳").size(32),
                    space_y(8.0),
                    text("Loading discover content...")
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
        } else if let Some(err) = &self.discover_error {
            container(
                column![
                    bold_text("Failed to load discover content")
                        .size(17)
                        .color(theme::ERROR_RED),
                    space_y(8.0),
                    text(err).size(13).color(theme::TEXT_SLATE_300),
                ]
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        } else if self.discover_sections.is_empty() {
            container(
                column![
                    bold_text("No discover data found")
                        .size(18)
                        .color(theme::TEXT_SLATE_300),
                    space_y(8.0),
                    text("Check your internet connection or verify the active source.")
                        .size(13)
                        .color(theme::TEXT_SLATE_400),
                ]
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
        } else {
            let source_id = self.selected_source().map(|s| s.source.id.as_str());
            let sections_col = column(self.discover_sections.iter().map(|section| {
                let books_row = row(section.books.iter().map(|book_name| {
                    let book = self
                        .books
                        .iter()
                        .find(|f| f.id() == book_name && Some(f.source_id()) == source_id);
                    match book {
                        Some(book) => {
                            let card_content = match book {
                                Book::Novel(novel) => novel.render_card(is_mobile),
                                Book::WebNovel(wn) => wn.render_card(is_mobile),
                            };
                            button(card_content)
                                .on_press(Message::ViewBook(Some(book.clone())))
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
                                })
                                .into()
                        }
                        None => container(
                            column![
                                container(text("📖").size(24))
                                    .width(Length::Fixed(40.0))
                                    .height(Length::Fixed(40.0))
                                    .align_x(Alignment::Center)
                                    .align_y(Alignment::Center)
                                    .style(|_| container::Style {
                                        background: Some(iced::Background::Color(
                                            theme::BG_SLATE_800
                                        )),
                                        border: iced::Border {
                                            radius: 6.0.into(),
                                            ..Default::default()
                                        },
                                        ..Default::default()
                                    }),
                                space_y(5.0),
                                text(book_name)
                                    .size(12)
                                    .color(theme::TEXT_SLATE_300)
                                    .width(Length::Fixed(120.0)),
                            ]
                            .align_x(Alignment::Center),
                        )
                        .padding(10)
                        .width(Length::Fixed(130.0))
                        .style(|_| container::Style {
                            background: Some(iced::Background::Color(theme::BG_SLATE_850)),
                            border: iced::Border {
                                color: theme::BORDER_SLATE_800,
                                width: 1.0,
                                radius: 8.0.into(),
                            },
                            ..Default::default()
                        })
                        .into(),
                    }
                }))
                .spacing(10);

                let h_dir = scrollable::Direction::Horizontal(
                    iced::widget::scrollable::Scrollbar::default(),
                );
                let horizontal_scroll = scrollable(books_row).direction(h_dir);

                column![
                    row![
                        bold_text(&section.title)
                            .size(17)
                            .color(theme::TEXT_SLATE_50),
                        space_fill_x(),
                        text(format!("{} items", section.books.len()))
                            .size(12)
                            .color(theme::TEXT_SLATE_400),
                    ]
                    .align_y(Alignment::Center)
                    .width(Length::Fill),
                    space_y(8.0),
                    horizontal_scroll,
                    space_y(16.0),
                ]
                .into()
            }))
            .spacing(6);

            scrollable(sections_col).into()
        };

        column![
            title_row,
            space_y(10.0),
            source_selector,
            space_y(12.0),
            discover_search_bar,
            space_y(15.0),
            content
        ]
        .spacing(6)
        .width(Length::Fill)
        .into()
    }
}
