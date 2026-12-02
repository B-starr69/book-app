use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Element, Length};

use crate::helpers::{bold_text, space_fill_x, space_fill_y};
use crate::icons::{Icon, icon};
use crate::theme;

use super::{Message, MyApp, Tab};

const TABS: [(Icon, &str, Tab); 4] = [
    (Icon::Library, "Library", Tab::Library),
    (Icon::Compass, "Discover", Tab::Discover),
    (Icon::Search, "Search", Tab::Search),
    (Icon::Settings, "Settings", Tab::Settings),
];

/// The app's mark: an open book on an indigo tile.
fn logo<'a>(size: f32) -> Element<'a, Message> {
    container(icon(Icon::BookOpen, size * 0.55, theme::TEXT_SLATE_50))
        .center(size)
        .style(move |_| container::Style {
            background: Some(iced::Background::Gradient(
                iced::gradient::Linear::new(iced::Radians(2.4))
                    .add_stop(0.0, theme::ACCENT_INDIGO_400)
                    .add_stop(1.0, theme::ACCENT_INDIGO_600)
                    .into(),
            )),
            border: iced::Border {
                radius: (size * 0.28).into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}

impl MyApp {
    pub(super) fn render_mobile_header(&self) -> Element<'_, Message> {
        // Each page has its own title; the bar carries the app's name.
        let title_str = "Novel Reader";

        container(
            row![
                logo(28.0),
                bold_text(title_str).size(17).color(theme::TEXT_SLATE_50),
                space_fill_x(),
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .padding([10, 14]),
        )
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(theme::BG_SLATE_950)),
            border: iced::Border {
                color: theme::BORDER_SLATE_800,
                width: 1.0,
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
    }

    pub(super) fn render_mobile_bottom_bar(&self) -> Element<'_, Message> {
        let mut bar_row = row![]
            .spacing(6)
            .width(Length::Fill)
            .align_y(Alignment::Center);

        for (which, label, tab) in TABS {
            let is_selected = self.active_tab == tab && self.viewed_book.is_none();
            let tab_btn = button(
                column![
                    icon(
                        which,
                        20.0,
                        if is_selected {
                            theme::ACCENT_INDIGO_400
                        } else {
                            theme::TEXT_SLATE_400
                        }
                    ),
                    bold_text(label).size(11).color(if is_selected {
                        theme::TEXT_SLATE_50
                    } else {
                        theme::TEXT_SLATE_400
                    }),
                ]
                .align_x(Alignment::Center)
                .spacing(3),
            )
            .on_press(Message::TabSelected(tab))
            .width(Length::FillPortion(1))
            .padding(iced::Padding {
                top: 8.0,
                right: 4.0,
                bottom: 8.0,
                left: 4.0,
            })
            .style(move |_, status| button::Style {
                background: Some(iced::Background::Color(if is_selected {
                    theme::ACCENT_INDIGO_MUTED
                } else if status == button::Status::Hovered {
                    theme::BG_SLATE_850
                } else {
                    iced::Color::TRANSPARENT
                })),
                border: iced::Border {
                    radius: 8.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            });

            bar_row = bar_row.push(tab_btn);
        }

        container(bar_row)
            .width(Length::Fill)
            .padding(iced::Padding {
                top: 6.0,
                right: 10.0,
                bottom: 8.0,
                left: 10.0,
            })
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_950)),
                border: iced::Border {
                    color: theme::BORDER_SLATE_800,
                    width: 1.0,
                    ..Default::default()
                },
                ..Default::default()
            })
            .into()
    }

    pub(super) fn render_desktop_sidebar(&self) -> Element<'_, Message> {
        let branding = row![
            logo(36.0),
            column![
                bold_text("Novel Reader")
                    .size(16)
                    .color(theme::TEXT_SLATE_50),
                text("Read, listen, translate")
                    .size(11)
                    .color(theme::TEXT_SLATE_500),
            ]
            .spacing(1),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .padding([22, 18]);

        let nav_items = column(
            TABS.into_iter()
                .map(|(which, label, tab)| self.desktop_nav_button(which, label, tab)),
        )
        .spacing(4)
        .padding([0, 12]);

        let in_library = self.books.iter().filter(|b| b.base().in_library).count();
        let footer = column![
            text(match in_library {
                1 => "1 book in your library".to_string(),
                n => format!("{n} books in your library"),
            })
            .size(12)
            .color(theme::TEXT_SLATE_500),
            text(concat!("Version ", env!("CARGO_PKG_VERSION")))
                .size(11)
                .color(theme::BG_SLATE_700),
        ]
        .spacing(2)
        .padding([16, 20]);

        container(column![branding, nav_items, space_fill_y(), footer])
            .width(Length::Fixed(224.0))
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_950)),
                border: iced::Border {
                    color: theme::BORDER_SLATE_800,
                    width: 1.0,
                    ..Default::default()
                },
                ..Default::default()
            })
            .into()
    }

    pub(super) fn desktop_nav_button<'a>(
        &self,
        which: Icon,
        label: &'a str,
        tab: Tab,
    ) -> Element<'a, Message> {
        let is_selected = self.active_tab == tab && self.viewed_book.is_none();
        button(
            row![
                icon(
                    which,
                    18.0,
                    if is_selected {
                        theme::ACCENT_INDIGO_400
                    } else {
                        theme::TEXT_SLATE_400
                    }
                ),
                bold_text(label).size(14).color(if is_selected {
                    theme::TEXT_SLATE_50
                } else {
                    theme::TEXT_SLATE_300
                }),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .on_press(Message::TabSelected(tab))
        .width(Length::Fill)
        .padding([10, 14])
        .style(move |_, status| button::Style {
            background: Some(iced::Background::Color(if is_selected {
                theme::ACCENT_INDIGO_MUTED
            } else if status == button::Status::Hovered {
                theme::BG_SLATE_850
            } else {
                iced::Color::TRANSPARENT
            })),
            border: iced::Border {
                radius: theme::RADIUS.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
    }
}
