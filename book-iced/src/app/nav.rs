use iced::widget::{button, column, container, row, text};
use iced::{Alignment, Element, Length};

use crate::helpers::{bold_text, space_fill_x, space_fill_y};
use crate::theme;

use super::{Message, MyApp, Tab};

impl MyApp {
    pub(super) fn render_mobile_header(&self) -> Element<'_, Message> {
        let (icon, title_str) = match self.active_tab {
            Tab::Library => ("📚", "My Library"),
            Tab::Discover => ("🧭", "Discover"),
            Tab::Search => ("🔍", "Search"),
            Tab::Settings => ("⚙️", "Settings"),
        };

        container(
            row![
                row![
                    text(icon).size(18),
                    bold_text(title_str).size(17).color(theme::TEXT_SLATE_50),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                space_fill_x(),
                text("Novel Reader").size(12).color(theme::TEXT_SLATE_400),
            ]
            .align_y(Alignment::Center)
            .padding(iced::Padding {
                top: 12.0,
                right: 16.0,
                bottom: 12.0,
                left: 16.0,
            }),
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
        let tabs = [
            ("📚", "Library", Tab::Library),
            ("🧭", "Discover", Tab::Discover),
            ("🔍", "Search", Tab::Search),
            ("⚙️", "Settings", Tab::Settings),
        ];

        let mut bar_row = row![]
            .spacing(6)
            .width(Length::Fill)
            .align_y(Alignment::Center);

        for (icon, label, tab) in tabs {
            let is_selected = self.active_tab == tab && self.viewed_book.is_none();
            let tab_btn = button(
                column![
                    text(icon).size(18),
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
        let branding = container(column![
            row![
                container(text("📖").size(22))
                    .padding(8)
                    .style(|_| container::Style {
                        background: Some(iced::Background::Color(theme::ACCENT_INDIGO_MUTED)),
                        border: iced::Border {
                            color: theme::ACCENT_INDIGO_500,
                            width: 1.0,
                            radius: 8.0.into(),
                        },
                        ..Default::default()
                    }),
                column![
                    bold_text("Novel Reader")
                        .size(16)
                        .color(theme::TEXT_SLATE_50),
                    text("Mobile & PC").size(11).color(theme::TEXT_SLATE_400),
                ]
                .spacing(2),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
        ])
        .padding(iced::Padding {
            top: 20.0,
            right: 16.0,
            bottom: 18.0,
            left: 16.0,
        });

        let nav_items = column![
            self.desktop_nav_button("📚", "Library", Tab::Library),
            self.desktop_nav_button("🧭", "Discover", Tab::Discover),
            self.desktop_nav_button("🔍", "Search", Tab::Search),
            self.desktop_nav_button("⚙️", "Sources & Settings", Tab::Settings),
        ]
        .spacing(6)
        .padding(iced::Padding {
            top: 0.0,
            right: 12.0,
            bottom: 0.0,
            left: 12.0,
        });

        let footer = container(
            row![
                container(text("●").size(10).color(theme::SUCCESS_GREEN)),
                text("Online • v0.2.0")
                    .size(12)
                    .color(theme::TEXT_SLATE_500),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .padding(16);

        container(column![branding, nav_items, space_fill_y(), footer,])
            .width(Length::Fixed(230.0))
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
        icon: &'a str,
        label: &'a str,
        tab: Tab,
    ) -> Element<'a, Message> {
        let is_selected = self.active_tab == tab && self.viewed_book.is_none();
        button(
            row![
                text(icon).size(16),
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
        .padding(iced::Padding {
            top: 10.0,
            right: 14.0,
            bottom: 10.0,
            left: 14.0,
        })
        .style(move |_, status| button::Style {
            background: Some(iced::Background::Color(if is_selected {
                theme::ACCENT_INDIGO_600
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
        })
        .into()
    }
}
