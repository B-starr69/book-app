use iced::widget::{Image, button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length, Task};

use book_core::models::Capability;

use crate::helpers::{bold_text, space_fill_x, space_y};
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
            bold_text("Global Search")
                .size(if is_mobile { 20 } else { 24 })
                .color(theme::TEXT_SLATE_50),
            space_fill_x(),
            container(
                text(format!(
                    "{} source{}",
                    searchable_count,
                    if searchable_count == 1 { "" } else { "s" }
                ))
                .size(11)
                .color(theme::TEXT_SLATE_400)
            )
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
            })
        ]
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
            container(
                column![
                    text("🔍").size(32),
                    space_y(8.0),
                    text(format!("Searching across {searchable_count} sources..."))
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
        } else if let Some(err) = &self.search_error {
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
        } else if let Some(results) = &self.search_results {
            self.render_search_results_list(results, is_mobile, true, None)
        } else {
            container(
                column![
                    text("🔍").size(40),
                    space_y(10.0),
                    bold_text("Search all sources").size(17).color(theme::TEXT_SLATE_50),
                    space_y(4.0),
                    text("Runs across every installed source that supports search. Use Discover to search one source.")
                        .size(13)
                        .color(theme::TEXT_SLATE_400),
                ]
                .align_x(Alignment::Center)
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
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
            return container(
                column![
                    text("❓").size(32),
                    space_y(8.0),
                    bold_text("No novels found")
                        .size(16)
                        .color(theme::TEXT_SLATE_50),
                    space_y(4.0),
                    text("Try a different keyword or filters.")
                        .size(13)
                        .color(theme::TEXT_SLATE_400),
                ]
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into();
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
            (55.0, 75.0)
        } else {
            (65.0, 90.0)
        };

        let mut results_col =
            column![count_header, space_y(8.0)].spacing(if is_mobile { 8 } else { 10 });

        for result in results {
            let title = if result.title.is_empty() {
                result.id.replace('-', " ")
            } else {
                result.title.clone()
            };

            let cover: Element<'_, Message> = if let Some(path) =
                book_core::storage::get_cover_path(&result.source_id, &result.id, &result.cover_url)
            {
                if path.exists() {
                    Image::new(iced::widget::image::Handle::from_path(path))
                        .width(cover_w)
                        .height(cover_h)
                        .content_fit(iced::ContentFit::Cover)
                        .into()
                } else {
                    container(text("📖").size(22))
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
                container(text("📖").size(22))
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
                shadow: iced::Shadow {
                    color: iced::Color::from_rgba(0.0, 0.0, 0.0, 0.25),
                    offset: iced::Vector::new(0.0, 2.0),
                    blur_radius: 6.0,
                },
                ..Default::default()
            });

            let mut meta_items: Vec<Element<'_, Message>> = Vec::new();
            if show_source && !result.source_name.is_empty() {
                meta_items.push(
                    container(
                        text(&result.source_name)
                            .size(10)
                            .color(theme::ACCENT_INDIGO_400),
                    )
                    .padding(iced::Padding {
                        top: 2.0,
                        right: 6.0,
                        bottom: 2.0,
                        left: 6.0,
                    })
                    .style(|_| container::Style {
                        background: Some(iced::Background::Color(theme::ACCENT_INDIGO_MUTED)),
                        border: iced::Border {
                            radius: 4.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    })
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
            } else {
                meta_items.push(
                    text("Web novel")
                        .size(11)
                        .color(theme::TEXT_SLATE_400)
                        .into(),
                );
            }
            if let Some(rating) = result.rating.filter(|r| *r > 0.0) {
                meta_items.push(
                    text(format!("★ {rating:.1}"))
                        .size(11)
                        .color(theme::STAR_AMBER)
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
                text("→").size(16).color(theme::ACCENT_INDIGO_400),
            ]
            .spacing(14)
            .align_y(Alignment::Center)
            .width(Length::Fill);

            let result_btn = button(card_content)
                .on_press(Message::LoadBookDetails(
                    result.source_id.clone(),
                    result.id.clone(),
                ))
                .padding(12)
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
            .padding(12)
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
        button(
            row![
                text("🔍").size(14),
                bold_text(format!(" {label}"))
                    .size(13)
                    .color(theme::TEXT_SLATE_50),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .on_press(on_press)
        .padding(iced::Padding {
            top: 12.0,
            right: 18.0,
            bottom: 12.0,
            left: 18.0,
        })
        .style(|_, status| button::Style {
            background: Some(iced::Background::Color(
                if status == button::Status::Hovered {
                    theme::ACCENT_INDIGO_600
                } else {
                    theme::ACCENT_INDIGO_500
                },
            )),
            border: iced::Border {
                radius: 8.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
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
