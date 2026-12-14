use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length, Task};

use book_core::models::Capability;

use crate::book_render::cover_image;
use crate::helpers::{bold_text, empty_state, space_fill_x, space_y};
use crate::icons::{Icon, icon, icon_label};
use crate::theme;

use super::{Message, MyApp};

impl MyApp {
    pub(super) fn update_search(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SearchKeywordChanged(keyword) => {
                self.search_keyword = keyword;
                Task::none()
            }
            Message::TriggerSearch => {
                if self.search_keyword.trim().is_empty() {
                    return Task::none();
                }
                let sources: Vec<_> = self
                    .sources
                    .iter()
                    .filter(|s| s.source.id != "local" && s.config.supports(Capability::Search))
                    .cloned()
                    .collect();

                if sources.is_empty() {
                    self.search_error = Some("No installed sources support search".to_string());
                    return Task::none();
                }

                self.is_searching = true;
                self.search_results = None;
                self.search_error = None;
                let keyword = self.search_keyword.clone();
                Task::perform(
                    async move { book_core::api::search_all_sources(&sources, &keyword).await },
                    Message::SearchResultsLoaded,
                )
            }
            Message::SearchResultsLoaded(result) => {
                self.is_searching = false;
                match result {
                    Ok(results) => {
                        let cover_tasks = Self::cover_download_tasks(&results);
                        self.search_results = Some(results);
                        self.search_error = None;
                        Task::batch(cover_tasks)
                    }
                    Err(err) => {
                        self.search_results = None;
                        self.search_error = Some(err);
                        Task::none()
                    }
                }
            }
            _ => Task::none(),
        }
    }

    pub(super) fn render_search(&self, is_mobile: bool) -> Element<'_, Message> {
        let searchable_count = self
            .sources
            .iter()
            .filter(|s| s.source.id != "local" && s.config.supports(Capability::Search))
            .count();

        let title_row = row![
            bold_text("Search")
                .size(if is_mobile { 20 } else { 26 })
                .color(theme::TEXT_SLATE_50),
            container(
                text(format!(
                    "{} source{}",
                    searchable_count,
                    if searchable_count == 1 { "" } else { "s" }
                ))
                .size(12)
                .color(theme::ACCENT_INDIGO_400)
            )
            .padding([3, 10])
            .style(theme::pill(
                theme::ACCENT_INDIGO_MUTED,
                iced::Color::TRANSPARENT
            )),
            space_fill_x(),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let search_input = Self::styled_search_input(
            "Search all installed sources...",
            &self.search_keyword,
            Message::SearchKeywordChanged,
            Message::TriggerSearch,
        );

        let search_button = Self::search_action_button("Search all", Message::TriggerSearch);

        let search_bar: Element<'_, Message> = if is_mobile {
            column![search_input, search_button.width(Length::Fill),]
                .spacing(8)
                .width(Length::Fill)
                .into()
        } else {
            row![search_input, search_button]
                .spacing(10)
                .width(Length::Fill)
                .into()
        };

        let results_content: Element<'_, Message> = if self.is_searching {
            empty_state(
                Icon::Loader,
                theme::ACCENT_INDIGO_400,
                "Searching…",
                format!("Looking through {searchable_count} sources."),
            )
        } else if let Some(err) = &self.search_error {
            empty_state(Icon::Close, theme::ERROR_RED, "Search failed", err.as_str())
        } else if let Some(results) = &self.search_results {
            self.render_search_results_list(results, is_mobile, true, None)
        } else {
            empty_state(
                Icon::Search,
                theme::ACCENT_INDIGO_400,
                "Search all sources",
                "Runs across every installed source that supports search. \
                 Use Discover to search one source.",
            )
        };

        column![
            title_row,
            space_y(12.0),
            search_bar,
            space_y(15.0),
            results_content
        ]
        .spacing(6)
        .width(Length::Fill)
        .into()
    }

    pub(super) fn render_search_results_list<'a>(
        &'a self,
        results: &'a [book_core::SearchResult],
        is_mobile: bool,
        show_source: bool,
        // Shown after the last result: "Load more", or a loading / error note.
        footer: Option<Element<'a, Message>>,
    ) -> Element<'a, Message> {
        if results.is_empty() {
            return empty_state(
                Icon::Help,
                theme::TEXT_SLATE_400,
                "No novels found",
                "Try a different keyword or filters.",
            );
        }

        let count_header = row![
            bold_text(format!(
                "{} result{}",
                results.len(),
                if results.len() == 1 { "" } else { "s" }
            ))
            .size(14)
            .color(theme::TEXT_SLATE_300),
        ];

        let (cover_w, cover_h) = if is_mobile {
            (54.0, 78.0)
        } else {
            (64.0, 92.0)
        };

        let mut results_col =
            column![count_header, space_y(8.0)].spacing(if is_mobile { 8 } else { 10 });

        for result in results {
            let title = if result.title.is_empty() {
                result.id.replace('-', " ")
            } else {
                result.title.clone()
            };

            let cover_container = cover_image(
                &result.source_id,
                &result.id,
                &result.cover_url,
                cover_w,
                cover_h,
            );

            let mut meta_items: Vec<Element<'_, Message>> = Vec::new();
            if show_source && !result.source_name.is_empty() {
                meta_items.push(
                    container(
                        text(&result.source_name)
                            .size(10)
                            .color(theme::ACCENT_INDIGO_400),
                    )
                    .padding([2, 8])
                    .style(theme::pill(
                        theme::ACCENT_INDIGO_MUTED,
                        iced::Color::TRANSPARENT,
                    ))
                    .into(),
                );
            }
            if result.chapters_count > 0 {
                meta_items.push(
                    text(format!("{} chapters", result.chapters_count))
                        .size(11)
                        .color(theme::TEXT_SLATE_400)
                        .into(),
                );
            } else if result.status.as_deref().is_none_or(str::is_empty) {
                // A guess for results that say nothing else about themselves; a
                // status (e.g. "28 volumes") already describes the book better.
                meta_items.push(
                    text("Web novel")
                        .size(11)
                        .color(theme::TEXT_SLATE_400)
                        .into(),
                );
            }
            if let Some(rating) = result.rating.filter(|r| *r > 0.0) {
                meta_items.push(
                    row![
                        icon(Icon::Star, 11.0, theme::STAR_AMBER),
                        text(format!("{rating:.1}"))
                            .size(11)
                            .color(theme::STAR_AMBER),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into(),
                );
            }
            if let Some(status) = result.status.as_deref().filter(|s| !s.is_empty()) {
                meta_items.push(text(status).size(11).color(theme::TEXT_SLATE_400).into());
            }
            for field in result.extra.iter().take(2) {
                meta_items.push(
                    text(format!("{} {}", field.label, field.value))
                        .size(11)
                        .color(theme::TEXT_SLATE_400)
                        .into(),
                );
            }

            let author = result
                .author
                .as_deref()
                .filter(|a| !a.is_empty())
                .map(|a| text(a).size(12).color(theme::TEXT_SLATE_300));
            let book_info = column![
                bold_text(title)
                    .size(if is_mobile { 14 } else { 16 })
                    .color(theme::TEXT_SLATE_50),
            ]
            .push(author)
            .push(space_y(4.0))
            .push(
                row(meta_items)
                    .spacing(8)
                    .align_y(Alignment::Center)
                    .wrap()
                    .vertical_spacing(4),
            )
            .spacing(2)
            .width(Length::Fill);

            let card_content = row![
                cover_container,
                book_info,
                icon(Icon::ChevronRight, 18.0, theme::TEXT_SLATE_500),
            ]
            .spacing(16)
            .align_y(Alignment::Center)
            .width(Length::Fill);

            let result_btn = button(card_content)
                .on_press(Message::LoadBookDetails(
                    result.source_id.clone(),
                    result.id.clone(),
                ))
                .padding(12)
                .width(Length::Fill)
                .style(theme::card_button);

            results_col = results_col.push(result_btn);
        }

        if let Some(footer) = footer {
            results_col = results_col.push(
                container(footer)
                    .width(Length::Fill)
                    .align_x(Alignment::Center)
                    .padding(8),
            );
        }

        scrollable(results_col).into()
    }

    pub(super) fn styled_search_input<'a>(
        placeholder: &str,
        value: &'a str,
        on_input: impl Fn(String) -> Message + 'a,
        on_submit: Message,
    ) -> iced::widget::TextInput<'a, Message> {
        text_input(placeholder, value)
            .on_input(on_input)
            .on_submit(on_submit)
            .padding([12, 14])
            .size(15)
            .style(|_, status| text_input::Style {
                background: iced::Background::Color(theme::BG_SLATE_850),
                border: iced::Border {
                    color: if matches!(status, text_input::Status::Focused { .. }) {
                        theme::ACCENT_INDIGO_500
                    } else {
                        theme::BORDER_SLATE_700
                    },
                    width: 1.0,
                    radius: 8.0.into(),
                },
                value: theme::TEXT_SLATE_50,
                placeholder: theme::TEXT_SLATE_400,
                selection: theme::ACCENT_INDIGO_500,
                icon: theme::TEXT_SLATE_400,
            })
    }

    pub(super) fn search_action_button(
        label: &str,
        on_press: Message,
    ) -> iced::widget::Button<'_, Message> {
        button(icon_label(Icon::Search, label, 13, theme::TEXT_SLATE_50))
            .on_press(on_press)
            .padding([12, 18])
            .style(theme::primary_button)
    }

    pub(super) fn cover_download_tasks(results: &[book_core::SearchResult]) -> Vec<Task<Message>> {
        results
            .iter()
            .filter(|r| !r.cover_url.is_empty() && !r.source_id.is_empty())
            .map(|r| {
                let source_id = r.source_id.clone();
                let book_id = r.id.clone();
                let cover_url = r.cover_url.clone();
                Task::perform(
                    async move {
                        book_core::storage::download_cover_if_needed(
                            &source_id, &book_id, &cover_url,
                        )
                        .await
                        .ok_or_else(|| "Failed to download cover".to_string())
                    },
                    Message::ImageDownloaded,
                )
            })
            .collect()
    }
}
