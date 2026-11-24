use crate::app::Message;
use crate::helpers::{bold_text, space_fill_x, space_y};
use crate::theme;
use book_core::models::{Novel, WebNovel};
use iced::widget::{Image, button, column, container, row, scrollable, text};
use iced::{Alignment, Element, Length};

pub trait RenderIcedBook<Message: 'static> {
    /// Renders the external view (Card) for library grids/lists
    fn render_card(&self, is_mobile: bool) -> Element<'_, Message>;

    /// Renders the detailed view (Page) when the book is clicked
    fn render_detail(&self, show_menu: bool, is_mobile: bool) -> Element<'_, Message>;
}

fn pill<'a>(content: impl Into<Element<'a, Message>>, bg: iced::Color) -> Element<'a, Message> {
    container(content.into())
        .padding(iced::Padding {
            top: 3.0,
            right: 8.0,
            bottom: 3.0,
            left: 8.0,
        })
        .style(move |_| container::Style {
            background: Some(iced::Background::Color(bg)),
            border: iced::Border {
                radius: 6.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

/// The source's extra facts about a book (views, rank...), as "Label value" pairs
/// that wrap onto more lines when needed.
fn extra_info(extra: &[book_core::models::InfoField]) -> Element<'_, Message> {
    row(extra.iter().map(|field| {
        row![
            text(&field.label).size(11).color(theme::TEXT_SLATE_500),
            bold_text(&field.value).size(12).color(theme::TEXT_SLATE_200),
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .into()
    }))
    .spacing(16)
    .wrap()
    .vertical_spacing(4)
    .into()
}

impl RenderIcedBook<Message> for Novel {
    fn render_card(&self, is_mobile: bool) -> Element<'_, Message> {
        let (card_w, cover_h) = if is_mobile {
            (125.0, 165.0)
        } else {
            (140.0, 190.0)
        };

        let cover_element: Element<'_, Message> = if let Some(path) =
            book_core::storage::get_cover_path(
                &self.base.source_id,
                &self.base.id,
                &self.base.cover_url,
            ) {
            if path.exists() {
                let img: Image = Image::new(iced::widget::image::Handle::from_path(path));
                img.width(card_w)
                    .height(cover_h)
                    .content_fit(iced::ContentFit::Cover)
                    .into()
            } else {
                container(text("📖").size(36))
                    .width(Length::Fixed(card_w))
                    .height(Length::Fixed(cover_h))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| container::Style {
                        background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                        border: iced::Border {
                            color: theme::BORDER_SLATE_700,
                            width: 1.0,
                            radius: 8.0.into(),
                        },
                        ..Default::default()
                    })
                    .into()
            }
        } else {
            container(text("📖").size(36))
                .width(Length::Fixed(card_w))
                .height(Length::Fixed(cover_h))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                    border: iced::Border {
                        color: theme::BORDER_SLATE_700,
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                })
                .into()
        };

        let cover_container = container(cover_element).style(|_| container::Style {
            border: iced::Border {
                radius: 8.0.into(),
                ..Default::default()
            },
            ..Default::default()
        });

        column![
            cover_container,
            space_y(4.0),
            bold_text(&self.base.title)
                .size(if is_mobile { 13 } else { 14 })
                .color(theme::TEXT_SLATE_50)
                .width(Length::Fixed(card_w)),
            text(&self.base.author)
                .size(if is_mobile { 11 } else { 12 })
                .color(theme::TEXT_SLATE_400)
                .width(Length::Fixed(card_w)),
            row![
                text(format!("⭐ {:.1}", self.base.rating))
                    .size(11)
                    .color(theme::STAR_AMBER),
                space_fill_x(),
                text(format!("{:.0}%", self.read_fraction() * 100.0))
                    .size(11)
                    .color(theme::TEXT_SLATE_400),
            ]
            .width(Length::Fixed(card_w))
            .align_y(Alignment::Center),
        ]
        .spacing(3)
        .padding(6)
        .width(Length::Fixed(card_w + 12.0))
        .into()
    }

    fn render_detail(&self, _show_menu: bool, is_mobile: bool) -> Element<'_, Message> {
        let (cover_w, cover_h) = if is_mobile {
            (140.0, 195.0)
        } else {
            (180.0, 250.0)
        };

        let cover_element: Element<'_, Message> = if let Some(path) =
            book_core::storage::get_cover_path(
                &self.base.source_id,
                &self.base.id,
                &self.base.cover_url,
            ) {
            if path.exists() {
                let img: Image = Image::new(iced::widget::image::Handle::from_path(path));
                img.width(cover_w)
                    .height(cover_h)
                    .content_fit(iced::ContentFit::Cover)
                    .into()
            } else {
                container(text("📖").size(48))
                    .width(Length::Fixed(cover_w))
                    .height(Length::Fixed(cover_h))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| container::Style {
                        background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                        border: iced::Border {
                            color: theme::BORDER_SLATE_700,
                            width: 1.0,
                            radius: 10.0.into(),
                        },
                        ..Default::default()
                    })
                    .into()
            }
        } else {
            container(text("📖").size(48))
                .width(Length::Fixed(cover_w))
                .height(Length::Fixed(cover_h))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                    border: iced::Border {
                        color: theme::BORDER_SLATE_700,
                        width: 1.0,
                        radius: 10.0.into(),
                    },
                    ..Default::default()
                })
                .into()
        };

        let cover_card = container(cover_element).style(|_| container::Style {
            border: iced::Border {
                color: theme::BORDER_SLATE_700,
                width: 1.0,
                radius: 10.0.into(),
            },
            shadow: iced::Shadow {
                color: iced::Color {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.4,
                },
                offset: iced::Vector::new(0.0, 6.0),
                blur_radius: 14.0,
            },
            ..Default::default()
        });

        let library_btn = if self.base.in_library {
            button(
                row![
                    text("✓").size(14).color(theme::SUCCESS_GREEN),
                    bold_text(" In Library")
                        .size(13)
                        .color(theme::TEXT_SLATE_50),
                ]
                .align_y(Alignment::Center),
            )
            .on_press(Message::ToggleLibraryStatus(
                self.base.id.clone(),
                self.base.source_id.clone(),
                false,
            ))
            .style(|_, status| button::Style {
                background: Some(iced::Background::Color(
                    if status == button::Status::Hovered {
                        theme::ERROR_RED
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
                top: 10.0,
                right: 16.0,
                bottom: 10.0,
                left: 16.0,
            })
        } else {
            button(
                row![
                    text("+").size(15).color(theme::TEXT_SLATE_50),
                    bold_text(" Add to Library")
                        .size(13)
                        .color(theme::TEXT_SLATE_50),
                ]
                .align_y(Alignment::Center),
            )
            .on_press(Message::ToggleLibraryStatus(
                self.base.id.clone(),
                self.base.source_id.clone(),
                true,
            ))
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
            .padding(iced::Padding {
                top: 10.0,
                right: 16.0,
                bottom: 10.0,
                left: 16.0,
            })
        };

        let rating_badge = pill(
            row![
                text("⭐").size(11),
                bold_text(format!(" {:.1}", self.base.rating))
                    .size(12)
                    .color(theme::STAR_AMBER),
            ]
            .align_y(Alignment::Center),
            theme::BG_SLATE_800,
        );

        let status_badge = pill(
            text(if self.base.status.is_empty() {
                "Novel"
            } else {
                &self.base.status
            })
            .size(12)
            .color(theme::ACCENT_INDIGO_400),
            theme::BG_SLATE_800,
        );

        let progress_badge = pill(
            text(format!("Progress: {:.0}%", self.read_fraction() * 100.0))
                .size(12)
                .color(theme::TEXT_SLATE_300),
            theme::BG_SLATE_800,
        );

        let meta_badges = row![rating_badge, status_badge, progress_badge]
            .spacing(8)
            .align_y(Alignment::Center);

        let mut genre_chips = row![].spacing(6).align_y(Alignment::Center);
        for g in self.base.genres.iter().take(6) {
            genre_chips = genre_chips.push(pill(
                text(g).size(11).color(theme::TEXT_SLATE_400),
                theme::BG_SLATE_850,
            ));
        }

        let metadata_column = column![
            bold_text(&self.base.title)
                .size(if is_mobile { 22 } else { 28 })
                .color(theme::TEXT_SLATE_50),
            space_y(2.0),
            text(&self.base.author)
                .size(if is_mobile { 14 } else { 17 })
                .color(theme::TEXT_SLATE_300),
            space_y(8.0),
            meta_badges,
            space_y(8.0),
            genre_chips,
            space_y(6.0),
            extra_info(&self.base.extra),
            space_y(12.0),
            library_btn,
        ]
        .spacing(4)
        .width(Length::Fill);

        let top_section: Element<'_, Message> = if is_mobile {
            column![
                container(cover_card)
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
                space_y(14.0),
                metadata_column,
            ]
            .spacing(4)
            .width(Length::Fill)
            .into()
        } else {
            row![cover_card, metadata_column]
                .spacing(25)
                .width(Length::Fill)
                .align_y(Alignment::Start)
                .into()
        };

        let summary_card = container(column![
            bold_text("Synopsis / Summary")
                .size(17)
                .color(theme::TEXT_SLATE_50),
            space_y(8.0),
            text(&self.base.summary)
                .size(14)
                .color(theme::TEXT_SLATE_300),
        ])
        .padding(16)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(theme::BG_SLATE_850)),
            border: iced::Border {
                color: theme::BORDER_SLATE_800,
                width: 1.0,
                radius: 10.0.into(),
            },
            ..Default::default()
        });

        scrollable(
            column![top_section, space_y(20.0), summary_card,]
                .spacing(8)
                .padding(if is_mobile { 8 } else { 12 })
                .width(Length::Fill),
        )
        .into()
    }
}

impl RenderIcedBook<Message> for WebNovel {
    fn render_card(&self, is_mobile: bool) -> Element<'_, Message> {
        let (card_w, cover_h) = if is_mobile {
            (125.0, 165.0)
        } else {
            (140.0, 190.0)
        };

        let cover_element: Element<'_, Message> = if let Some(path) =
            book_core::storage::get_cover_path(
                &self.base.source_id,
                &self.base.id,
                &self.base.cover_url,
            ) {
            if path.exists() {
                let img: Image = Image::new(iced::widget::image::Handle::from_path(path));
                img.width(card_w)
                    .height(cover_h)
                    .content_fit(iced::ContentFit::Cover)
                    .into()
            } else {
                container(text("📖").size(36))
                    .width(Length::Fixed(card_w))
                    .height(Length::Fixed(cover_h))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| container::Style {
                        background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                        border: iced::Border {
                            color: theme::BORDER_SLATE_700,
                            width: 1.0,
                            radius: 8.0.into(),
                        },
                        ..Default::default()
                    })
                    .into()
            }
        } else {
            container(text("📖").size(36))
                .width(Length::Fixed(card_w))
                .height(Length::Fixed(cover_h))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                    border: iced::Border {
                        color: theme::BORDER_SLATE_700,
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                })
                .into()
        };

        let cover_container = container(cover_element).style(|_| container::Style {
            border: iced::Border {
                radius: 8.0.into(),
                ..Default::default()
            },
            ..Default::default()
        });

        column![
            cover_container,
            space_y(4.0),
            bold_text(&self.base.title)
                .size(if is_mobile { 13 } else { 14 })
                .color(theme::TEXT_SLATE_50)
                .width(Length::Fixed(card_w)),
            text(&self.base.author)
                .size(if is_mobile { 11 } else { 12 })
                .color(theme::TEXT_SLATE_400)
                .width(Length::Fixed(card_w)),
            row![
                text(format!("⭐ {:.1}", self.base.rating))
                    .size(11)
                    .color(theme::STAR_AMBER),
                space_fill_x(),
                if self.new_chapters > 0 {
                    bold_text(format!("+{} new", self.new_chapters))
                        .size(11)
                        .color(theme::SUCCESS_GREEN)
                } else {
                    text(if self.is_series {
                        format!("{} vol", self.chapters_count)
                    } else {
                        format!("{} ch", self.chapters_count)
                    })
                    .size(11)
                    .color(theme::TEXT_SLATE_400)
                },
            ]
            .width(Length::Fixed(card_w))
            .align_y(Alignment::Center),
        ]
        .spacing(3)
        .padding(6)
        .width(Length::Fixed(card_w + 12.0))
        .into()
    }

    fn render_detail(&self, show_menu: bool, is_mobile: bool) -> Element<'_, Message> {
        let (cover_w, cover_h) = if is_mobile {
            (140.0, 195.0)
        } else {
            (180.0, 250.0)
        };

        let cover_element: Element<'_, Message> = if let Some(path) =
            book_core::storage::get_cover_path(
                &self.base.source_id,
                &self.base.id,
                &self.base.cover_url,
            ) {
            if path.exists() {
                let img: Image = Image::new(iced::widget::image::Handle::from_path(path));
                img.width(cover_w)
                    .height(cover_h)
                    .content_fit(iced::ContentFit::Cover)
                    .into()
            } else {
                container(text("📖").size(48))
                    .width(Length::Fixed(cover_w))
                    .height(Length::Fixed(cover_h))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .style(|_| container::Style {
                        background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                        border: iced::Border {
                            color: theme::BORDER_SLATE_700,
                            width: 1.0,
                            radius: 10.0.into(),
                        },
                        ..Default::default()
                    })
                    .into()
            }
        } else {
            container(text("📖").size(48))
                .width(Length::Fixed(cover_w))
                .height(Length::Fixed(cover_h))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                    border: iced::Border {
                        color: theme::BORDER_SLATE_700,
                        width: 1.0,
                        radius: 10.0.into(),
                    },
                    ..Default::default()
                })
                .into()
        };

        let cover_card = container(cover_element).style(|_| container::Style {
            border: iced::Border {
                color: theme::BORDER_SLATE_700,
                width: 1.0,
                radius: 10.0.into(),
            },
            shadow: iced::Shadow {
                color: iced::Color {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.4,
                },
                offset: iced::Vector::new(0.0, 6.0),
                blur_radius: 14.0,
            },
            ..Default::default()
        });

        let library_btn = if self.base.in_library {
            button(
                row![
                    text("✓").size(14).color(theme::SUCCESS_GREEN),
                    bold_text(" In Library")
                        .size(13)
                        .color(theme::TEXT_SLATE_50),
                ]
                .align_y(Alignment::Center),
            )
            .on_press(Message::ToggleLibraryStatus(
                self.base.id.clone(),
                self.base.source_id.clone(),
                false,
            ))
            .style(|_, status| button::Style {
                background: Some(iced::Background::Color(
                    if status == button::Status::Hovered {
                        theme::ERROR_RED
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
                top: 10.0,
                right: 16.0,
                bottom: 10.0,
                left: 16.0,
            })
        } else {
            button(
                row![
                    text("+").size(15).color(theme::TEXT_SLATE_50),
                    bold_text(" Add to Library")
                        .size(13)
                        .color(theme::TEXT_SLATE_50),
                ]
                .align_y(Alignment::Center),
            )
            .on_press(Message::ToggleLibraryStatus(
                self.base.id.clone(),
                self.base.source_id.clone(),
                true,
            ))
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
            .padding(iced::Padding {
                top: 10.0,
                right: 16.0,
                bottom: 10.0,
                left: 16.0,
            })
        };

        // Determine continue reading chapter
        let continue_chapter = if self.chapters.is_empty() {
            None
        } else {
            let last_read_opt = self
                .chapters
                .iter()
                .filter(|c| c.last_read > 0)
                .max_by_key(|c| c.last_read);

            match last_read_opt {
                Some(last_chap) => Some(last_chap),
                None => Some(&self.chapters[0]),
            }
        };

        let read_btn = if let (true, Some(first)) = (self.is_series, self.chapters.first()) {
            button(
                bold_text(format!("📚 Open {}", first.title))
                    .size(13)
                    .color(theme::TEXT_SLATE_50),
            )
            .on_press(Message::OpenVolume(first.id.clone()))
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
            .padding(iced::Padding {
                top: 10.0,
                right: 16.0,
                bottom: 10.0,
                left: 16.0,
            })
        } else if let Some(chap) = continue_chapter {
            let is_continuing = self.chapters.iter().any(|c| c.last_read > 0);
            let btn_text = if is_continuing {
                if is_mobile {
                    "📖 Continue Reading".to_string()
                } else {
                    format!("📖 Continue Reading: {}", chap.title)
                }
            } else {
                "📖 Start Reading".to_string()
            };

            button(bold_text(btn_text).size(13).color(theme::TEXT_SLATE_50))
                .on_press(Message::LoadChapter(
                    chap.id.clone(),
                    chap.title.clone(),
                    false,
                ))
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
                .padding(iced::Padding {
                    top: 10.0,
                    right: 16.0,
                    bottom: 10.0,
                    left: 16.0,
                })
        } else {
            button(
                bold_text("📖 No Chapters")
                    .size(13)
                    .color(theme::TEXT_SLATE_400),
            )
            .style(|_, _| button::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                border: iced::Border {
                    color: theme::BORDER_SLATE_700,
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            })
            .padding(iced::Padding {
                top: 10.0,
                right: 16.0,
                bottom: 10.0,
                left: 16.0,
            })
        };

        let menu_btn = button(text("⋮").size(22).color(theme::TEXT_SLATE_300))
            .on_press(Message::ToggleBookMenu)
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
                top: 6.0,
                right: 10.0,
                bottom: 6.0,
                left: 10.0,
            });

        let title_row = row![
            bold_text(&self.base.title)
                .size(if is_mobile { 20 } else { 26 })
                .color(theme::TEXT_SLATE_50),
            space_fill_x(),
            menu_btn,
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let menu_dropdown: Element<'_, Message> = if show_menu {
            let sync_item = button(
                row![
                    text("🔄").size(14),
                    bold_text(" Force Sync Content")
                        .size(13)
                        .color(theme::TEXT_SLATE_50),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .on_press(Message::ForceSyncBook(self.base.id.clone()))
            .width(Length::Fill)
            .style(|_, status| button::Style {
                background: Some(iced::Background::Color(
                    if status == button::Status::Hovered {
                        theme::BG_SLATE_700
                    } else {
                        theme::BG_SLATE_850
                    },
                )),
                border: iced::Border {
                    radius: 6.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            })
            .padding(10);

            let menu_container =
                container(column![sync_item].spacing(5).width(Length::Fixed(200.0)))
                    .padding(6)
                    .style(|_| container::Style {
                        background: Some(iced::Background::Color(theme::BG_SLATE_850)),
                        border: iced::Border {
                            color: theme::BORDER_SLATE_700,
                            width: 1.0,
                            radius: 8.0.into(),
                        },
                        shadow: iced::Shadow {
                            color: iced::Color {
                                r: 0.0,
                                g: 0.0,
                                b: 0.0,
                                a: 0.4,
                            },
                            offset: iced::Vector::new(0.0, 4.0),
                            blur_radius: 12.0,
                        },
                        ..Default::default()
                    });

            row![space_fill_x(), menu_container]
                .width(Length::Fill)
                .into()
        } else {
            space_y(0.0).into()
        };

        let rating_badge = pill(
            row![
                text("⭐").size(11),
                bold_text(format!(" {:.1}", self.base.rating))
                    .size(12)
                    .color(theme::STAR_AMBER),
            ]
            .align_y(Alignment::Center),
            theme::BG_SLATE_800,
        );

        let status_badge = pill(
            text(if self.base.status.is_empty() {
                "Web Novel"
            } else {
                &self.base.status
            })
            .size(12)
            .color(theme::ACCENT_INDIGO_400),
            theme::BG_SLATE_800,
        );

        let chapters_badge = pill(
            text(if self.is_series {
                format!("📚 {} Vol", self.chapters_count)
            } else {
                format!("📖 {} Ch", self.chapters_count)
            })
            .size(12)
            .color(theme::TEXT_SLATE_300),
            theme::BG_SLATE_800,
        );

        let meta_badges = row![rating_badge, status_badge, chapters_badge]
            .spacing(8)
            .align_y(Alignment::Center);

        let mut genre_chips = row![].spacing(6).align_y(Alignment::Center);
        for g in self.base.genres.iter().take(6) {
            genre_chips = genre_chips.push(pill(
                text(g).size(11).color(theme::TEXT_SLATE_400),
                theme::BG_SLATE_850,
            ));
        }

        let action_row = if is_mobile {
            row![read_btn, library_btn].spacing(8).width(Length::Fill)
        } else {
            row![read_btn, library_btn].spacing(12)
        };

        let metadata_column = column![
            title_row,
            menu_dropdown,
            space_y(2.0),
            text(&self.base.author)
                .size(if is_mobile { 14 } else { 17 })
                .color(theme::TEXT_SLATE_300),
            space_y(8.0),
            meta_badges,
            space_y(8.0),
            genre_chips,
            space_y(6.0),
            extra_info(&self.base.extra),
            space_y(12.0),
            action_row,
        ]
        .spacing(4)
        .width(Length::Fill);

        let top_section: Element<'_, Message> = if is_mobile {
            column![
                container(cover_card)
                    .width(Length::Fill)
                    .align_x(Alignment::Center),
                space_y(14.0),
                metadata_column,
            ]
            .spacing(4)
            .width(Length::Fill)
            .into()
        } else {
            row![cover_card, metadata_column]
                .spacing(25)
                .width(Length::Fill)
                .align_y(Alignment::Start)
                .into()
        };

        let summary_card = container(column![
            bold_text("Synopsis / Summary")
                .size(17)
                .color(theme::TEXT_SLATE_50),
            space_y(8.0),
            text(&self.base.summary)
                .size(14)
                .color(theme::TEXT_SLATE_300),
        ])
        .padding(16)
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(theme::BG_SLATE_850)),
            border: iced::Border {
                color: theme::BORDER_SLATE_800,
                width: 1.0,
                radius: 10.0.into(),
            },
            ..Default::default()
        });

        let mut chapters_column = column![
            row![
                bold_text(if self.is_series {
                    "Volumes"
                } else {
                    "Chapters"
                })
                .size(18)
                .color(theme::TEXT_SLATE_50),
                space_fill_x(),
                text(format!("{} loaded", self.chapters.len()))
                    .size(13)
                    .color(theme::TEXT_SLATE_400),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill),
            space_y(8.0),
        ]
        .spacing(6)
        .width(Length::Fill);

        for (i, chapter) in self.chapters.iter().enumerate() {
            let is_read = chapter.last_read > 0;
            let read_indicator: Element<'_, Message> = if is_read {
                container(text("✓ Read").size(11).color(theme::SUCCESS_GREEN))
                    .padding(iced::Padding {
                        top: 2.0,
                        right: 6.0,
                        bottom: 2.0,
                        left: 6.0,
                    })
                    .style(|_: &iced::Theme| container::Style {
                        background: Some(iced::Background::Color(iced::Color::from_rgba(
                            16.0 / 255.0,
                            185.0 / 255.0,
                            129.0 / 255.0,
                            0.15,
                        ))),
                        border: iced::Border {
                            radius: 4.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    })
                    .into()
            } else {
                text(format!("#{}", i + 1))
                    .size(11)
                    .color(theme::TEXT_SLATE_500)
                    .into()
            };

            let chapter_btn = button(
                row![
                    text(if self.is_series {
                        chapter.title.clone()
                    } else {
                        format!("{}. {}", i + 1, chapter.title)
                    })
                    .size(13)
                    .color(if is_read {
                        theme::TEXT_SLATE_400
                    } else {
                        theme::TEXT_SLATE_200
                    })
                    .width(Length::Fill),
                    read_indicator,
                ]
                .align_y(Alignment::Center)
                .width(Length::Fill),
            )
            .on_press(if self.is_series {
                Message::OpenVolume(chapter.id.clone())
            } else {
                Message::LoadChapter(chapter.id.clone(), chapter.title.clone(), false)
            })
            .padding(iced::Padding {
                top: 10.0,
                right: 12.0,
                bottom: 10.0,
                left: 12.0,
            })
            .width(Length::Fill)
            .style(|_, status| button::Style {
                background: Some(iced::Background::Color(
                    if status == button::Status::Hovered {
                        theme::BG_SLATE_700
                    } else {
                        theme::BG_SLATE_850
                    },
                )),
                border: iced::Border {
                    color: theme::BORDER_SLATE_800,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            });

            chapters_column = chapters_column.push(chapter_btn);
        }

        scrollable(
            column![
                top_section,
                space_y(20.0),
                summary_card,
                space_y(20.0),
                chapters_column,
            ]
            .spacing(8)
            .padding(if is_mobile { 8 } else { 12 })
            .width(Length::Fill),
        )
        .into()
    }
}
