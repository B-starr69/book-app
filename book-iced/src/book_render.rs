use crate::app::Message;
use crate::helpers::{bold_text, space_fill_x};
use crate::icons::{Icon, icon, icon_label};
use crate::theme;
use book_core::models::{BaseBook, Chapter, Novel, WebNovel};
use iced::widget::{Image, button, column, container, row, scrollable, text};
use iced::{Alignment, Element, Length};

pub trait RenderIcedBook<Message: 'static> {
    /// Renders the external view (Card) for library grids/lists
    fn render_card(&self, is_mobile: bool) -> Element<'_, Message>;

    /// Renders the detailed view (Page) when the book is clicked
    fn render_detail(&self, show_menu: bool, is_mobile: bool) -> Element<'_, Message>;
}

/// A book's cover at a fixed size, or a placeholder when it hasn't been downloaded.
pub fn book_cover<'a>(base: &BaseBook, width: f32, height: f32) -> Element<'a, Message> {
    cover_image(&base.source_id, &base.id, &base.cover_url, width, height)
}

/// [`book_cover`] for things that aren't a full book yet, like search results.
pub fn cover_image<'a>(
    source_id: &str,
    id: &str,
    cover_url: &str,
    width: f32,
    height: f32,
) -> Element<'a, Message> {
    let radius = if width < 80.0 { 6.0 } else { 10.0 };
    let path =
        book_core::storage::get_cover_path(source_id, id, cover_url).filter(|path| path.exists());
    let inner: Element<'a, Message> = match path {
        Some(path) => Image::new(iced::widget::image::Handle::from_path(path))
            .width(width)
            .height(height)
            .content_fit(iced::ContentFit::Cover)
            .border_radius(radius)
            .into(),
        None => container(icon(
            Icon::BookOpen,
            (width * 0.3).min(40.0),
            theme::TEXT_SLATE_500,
        ))
        .center(Length::Fill)
        .into(),
    };
    container(inner)
        .width(width)
        .height(height)
        .style(theme::cover_frame(radius))
        .into()
}

/// A small rounded label.
fn pill<'a>(content: impl Into<Element<'a, Message>>, bg: iced::Color) -> Element<'a, Message> {
    container(content.into())
        .padding([3, 10])
        .style(theme::pill(bg, iced::Color::TRANSPARENT))
        .into()
}

fn rating_pill<'a>(rating: f32) -> Option<Element<'a, Message>> {
    (rating > 0.0).then(|| {
        pill(
            row![
                icon(Icon::Star, 12.0, theme::STAR_AMBER),
                bold_text(format!("{rating:.1}"))
                    .size(12)
                    .color(theme::STAR_AMBER),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
            theme::BG_SLATE_800,
        )
    })
}

/// The source's extra facts about a book (views, rank...), as "Label value" pairs
/// that wrap onto more lines when needed.
fn extra_info(extra: &[book_core::models::InfoField]) -> Element<'_, Message> {
    row(extra.iter().map(|field| {
        row![
            text(&field.label).size(12).color(theme::TEXT_SLATE_500),
            bold_text(&field.value)
                .size(12)
                .color(theme::TEXT_SLATE_200),
        ]
        .spacing(5)
        .align_y(Alignment::Center)
        .into()
    }))
    .spacing(18)
    .wrap()
    .vertical_spacing(6)
    .into()
}

/// A card title cut to two lines, so cards in a row stay aligned.
pub fn card_title<'a>(title: &'a str, width: f32, is_mobile: bool) -> Element<'a, Message> {
    let size = if is_mobile { 13.0 } else { 14.0 };
    container(
        bold_text(title)
            .size(size)
            .line_height(1.3)
            .color(theme::TEXT_SLATE_50)
            .wrapping(iced::widget::text::Wrapping::WordOrGlyph),
    )
    .width(width)
    .height((size * 1.3 * 2.0).ceil() + 1.0)
    .clip(true)
    .into()
}

fn section_title<'a>(label: &'a str) -> iced::widget::Text<'a> {
    bold_text(label).size(17).color(theme::TEXT_SLATE_50)
}

/// What the shared book page needs to know beyond the common fields.
struct DetailView<'a> {
    base: &'a BaseBook,
    chapters: &'a [Chapter],
    is_series: bool,
    /// "1,204 chapters" or "12 volumes", when the source reported a count.
    count_label: Option<String>,
    fallback_status: &'static str,
    /// Web novels can be re-synced from their source.
    can_sync: bool,
}

/// The library card shown in Discover's grids.
fn render_card_view<'a>(
    base: &'a BaseBook,
    footer: Element<'a, Message>,
    is_mobile: bool,
) -> Element<'a, Message> {
    let (card_w, cover_h) = if is_mobile {
        (125.0, 178.0)
    } else {
        (140.0, 200.0)
    };
    let rating: Element<'a, Message> = if base.rating > 0.0 {
        row![
            icon(Icon::Star, 11.0, theme::STAR_AMBER),
            text(format!("{:.1}", base.rating))
                .size(11)
                .color(theme::STAR_AMBER),
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .into()
    } else {
        space_fill_x().width(0).into()
    };

    column![
        book_cover(base, card_w, cover_h),
        column![
            card_title(&base.title, card_w, is_mobile),
            text(&base.author)
                .size(if is_mobile { 11 } else { 12 })
                .color(theme::TEXT_SLATE_400)
                .wrapping(iced::widget::text::Wrapping::None),
            row![rating, space_fill_x(), footer]
                .width(Length::Fill)
                .align_y(Alignment::Center),
        ]
        .spacing(3),
    ]
    .spacing(8)
    .padding(6)
    .width(Length::Fixed(card_w + 12.0))
    .into()
}

fn render_detail_view<'a>(
    view: DetailView<'a>,
    show_menu: bool,
    is_mobile: bool,
) -> Element<'a, Message> {
    let base = view.base;
    let (cover_w, cover_h) = if is_mobile {
        (140.0, 200.0)
    } else {
        (190.0, 272.0)
    };

    // The primary action: open the first volume, or continue/start reading.
    let read_btn = if let (true, Some(first)) = (view.is_series, view.chapters.first()) {
        button(icon_label(
            Icon::Library,
            format!("Open {}", first.title),
            13,
            theme::TEXT_SLATE_50,
        ))
        .on_press(Message::OpenVolume(first.id.clone()))
        .style(theme::primary_button)
    } else {
        let last_read = view
            .chapters
            .iter()
            .filter(|c| c.last_read > 0)
            .max_by_key(|c| c.last_read);
        match last_read.or(view.chapters.first()) {
            Some(chapter) => {
                let label = match last_read {
                    Some(_) if is_mobile => "Continue reading".to_string(),
                    Some(chapter) => format!("Continue: {}", chapter.title),
                    None => "Start reading".to_string(),
                };
                button(icon_label(Icon::BookOpen, label, 13, theme::TEXT_SLATE_50))
                    .on_press(Message::LoadChapter(
                        chapter.id.clone(),
                        chapter.title.clone(),
                        false,
                    ))
                    .style(theme::primary_button)
            }
            None => button(icon_label(
                Icon::BookOpen,
                "No chapters yet",
                13,
                theme::TEXT_SLATE_500,
            ))
            .style(theme::primary_button),
        }
    }
    .padding([10, 18]);

    let library_btn = if base.in_library {
        button(icon_label(
            Icon::Check,
            "In library",
            13,
            theme::SUCCESS_GREEN,
        ))
        .on_press(Message::ToggleLibraryStatus(
            base.id.clone(),
            base.source_id.clone(),
            false,
        ))
        .style(theme::secondary_button)
    } else {
        button(icon_label(
            Icon::Plus,
            "Add to library",
            13,
            theme::TEXT_SLATE_50,
        ))
        .on_press(Message::ToggleLibraryStatus(
            base.id.clone(),
            base.source_id.clone(),
            true,
        ))
        .style(theme::secondary_button)
    }
    .padding([10, 18]);

    let menu_btn: Option<Element<'a, Message>> = view.can_sync.then(|| {
        button(icon(Icon::MoreVertical, 18.0, theme::TEXT_SLATE_300))
            .on_press(Message::ToggleBookMenu)
            .padding(8)
            .style(theme::ghost_button)
            .into()
    });

    let menu_dropdown: Option<Element<'a, Message>> = (show_menu && view.can_sync).then(|| {
        let sync_item = button(icon_label(
            Icon::Refresh,
            "Re-sync from source",
            13,
            theme::TEXT_SLATE_50,
        ))
        .on_press(Message::ForceSyncBook(base.id.clone()))
        .width(Length::Fill)
        .padding(10)
        .style(theme::ghost_button);
        row![
            space_fill_x(),
            container(sync_item)
                .width(Length::Fixed(220.0))
                .padding(6)
                .style(|t| container::Style {
                    shadow: iced::Shadow {
                        color: iced::Color::from_rgba(0.0, 0.0, 0.0, 0.4),
                        offset: iced::Vector::new(0.0, 4.0),
                        blur_radius: 12.0,
                    },
                    ..theme::card(t)
                }),
        ]
        .into()
    });

    let status = if base.status.is_empty() {
        view.fallback_status
    } else {
        &base.status
    };
    // Some sources put the count in the status already ("28 volumes").
    let count_label = view.count_label.filter(|label| {
        let number: String = label.chars().take_while(|c| *c != ' ').collect();
        !status.contains(&number)
    });
    let mut badges = row![]
        .push(rating_pill(base.rating))
        .push(pill(
            text(status).size(12).color(theme::ACCENT_INDIGO_400),
            theme::ACCENT_INDIGO_MUTED,
        ))
        .spacing(8)
        .align_y(Alignment::Center);
    if let Some(label) = count_label {
        badges = badges.push(pill(
            text(label).size(12).color(theme::TEXT_SLATE_300),
            theme::BG_SLATE_800,
        ));
    }
    let read = view.chapters.iter().filter(|c| c.last_read > 0).count();
    if read > 0 && !view.is_series {
        badges = badges.push(pill(
            text(format!("{read}/{} read", view.chapters.len()))
                .size(12)
                .color(theme::SUCCESS_GREEN),
            theme::SUCCESS_GREEN_MUTED,
        ));
    }

    let genre_chips = row(base.genres.iter().take(8).map(|g| {
        container(text(g).size(11).color(theme::TEXT_SLATE_400))
            .padding([3, 10])
            .style(theme::pill(
                iced::Color::TRANSPARENT,
                theme::BORDER_SLATE_700,
            ))
            .into()
    }))
    .spacing(6)
    .wrap()
    .vertical_spacing(6);

    let title_row = row![
        bold_text(&base.title)
            .size(if is_mobile { 21 } else { 28 })
            .color(theme::TEXT_SLATE_50)
            .width(Length::Fill),
    ]
    .push(menu_btn)
    .spacing(8)
    .align_y(Alignment::Start);

    let author: Option<Element<'a, Message>> = (!base.author.is_empty()).then(|| {
        text(&base.author)
            .size(if is_mobile { 14 } else { 16 })
            .color(theme::TEXT_SLATE_400)
            .into()
    });

    let metadata_column = column![title_row]
        .push(menu_dropdown)
        .push(author)
        .push(badges)
        .push(genre_chips)
        .push((!base.extra.is_empty()).then(|| extra_info(&base.extra)))
        .push(
            row![read_btn, library_btn]
                .spacing(10)
                .wrap()
                .vertical_spacing(10),
        )
        .spacing(12)
        .width(Length::Fill);

    let cover = book_cover(base, cover_w, cover_h);
    let top_section: Element<'a, Message> = if is_mobile {
        column![container(cover).center_x(Length::Fill), metadata_column]
            .spacing(18)
            .width(Length::Fill)
            .into()
    } else {
        row![cover, metadata_column]
            .spacing(28)
            .width(Length::Fill)
            .into()
    };

    let summary_card: Option<Element<'a, Message>> = (!base.summary.trim().is_empty()).then(|| {
        container(
            column![
                section_title("About"),
                text(base.summary.trim())
                    .size(14)
                    .line_height(1.55)
                    .color(theme::TEXT_SLATE_300),
            ]
            .spacing(10),
        )
        .padding(if is_mobile { 14 } else { 20 })
        .width(Length::Fill)
        .style(theme::card)
        .into()
    });

    let chapters_section: Option<Element<'a, Message>> = (!view.chapters.is_empty()).then(|| {
        let header = row![
            section_title(if view.is_series {
                "Volumes"
            } else {
                "Chapters"
            }),
            space_fill_x(),
            text(format!("{} loaded", view.chapters.len()))
                .size(12)
                .color(theme::TEXT_SLATE_500),
        ]
        .align_y(Alignment::Center);

        let rows = view.chapters.iter().enumerate().map(|(i, chapter)| {
            let is_read = chapter.last_read > 0;
            let trailing: Element<'a, Message> = if is_read {
                icon(Icon::Check, 14.0, theme::SUCCESS_GREEN).into()
            } else {
                icon(Icon::ChevronRight, 14.0, theme::TEXT_SLATE_500).into()
            };
            let number: Option<Element<'a, Message>> = (!view.is_series).then(|| {
                text(format!("{}", i + 1))
                    .size(12)
                    .color(theme::TEXT_SLATE_500)
                    .width(Length::Fixed(44.0))
                    .into()
            });
            button(
                row![]
                    .push(number)
                    .push(
                        text(&chapter.title)
                            .size(13)
                            .color(if is_read {
                                theme::TEXT_SLATE_500
                            } else {
                                theme::TEXT_SLATE_200
                            })
                            .width(Length::Fill),
                    )
                    .push(trailing)
                    .spacing(8)
                    .align_y(Alignment::Center),
            )
            .on_press(if view.is_series {
                Message::OpenVolume(chapter.id.clone())
            } else {
                Message::LoadChapter(chapter.id.clone(), chapter.title.clone(), false)
            })
            .padding([10, 14])
            .width(Length::Fill)
            .style(theme::ghost_button)
            .into()
        });

        column![
            header,
            container(column(rows).spacing(2))
                .padding(6)
                .width(Length::Fill)
                .style(theme::card),
        ]
        .spacing(12)
        .into()
    });

    scrollable(
        container(
            column![top_section]
                .push(summary_card)
                .push(chapters_section)
                .spacing(if is_mobile { 20 } else { 28 })
                .max_width(1100),
        )
        .center_x(Length::Fill)
        .padding(if is_mobile {
            iced::Padding::from([12, 14])
        } else {
            iced::Padding::from([20, 32])
        }),
    )
    .height(Length::Fill)
    .into()
}

impl RenderIcedBook<Message> for Novel {
    fn render_card(&self, is_mobile: bool) -> Element<'_, Message> {
        let footer = text(format!("{:.0}%", self.read_fraction() * 100.0))
            .size(11)
            .color(theme::TEXT_SLATE_400);
        render_card_view(&self.base, footer.into(), is_mobile)
    }

    fn render_detail(&self, show_menu: bool, is_mobile: bool) -> Element<'_, Message> {
        render_detail_view(
            DetailView {
                base: &self.base,
                chapters: &self.chapters,
                is_series: false,
                count_label: (!self.chapters.is_empty())
                    .then(|| format!("{} chapters", self.chapters.len())),
                fallback_status: "Book",
                can_sync: false,
            },
            show_menu,
            is_mobile,
        )
    }
}

impl RenderIcedBook<Message> for WebNovel {
    fn render_card(&self, is_mobile: bool) -> Element<'_, Message> {
        let footer = if self.new_chapters > 0 {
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
        };
        render_card_view(&self.base, footer.into(), is_mobile)
    }

    fn render_detail(&self, show_menu: bool, is_mobile: bool) -> Element<'_, Message> {
        let count_label = (self.chapters_count > 0).then(|| {
            let unit = match (self.is_series, self.chapters_count) {
                (true, 1) => "volume",
                (true, _) => "volumes",
                (false, 1) => "chapter",
                (false, _) => "chapters",
            };
            format!("{} {unit}", self.chapters_count)
        });
        render_detail_view(
            DetailView {
                base: &self.base,
                chapters: &self.chapters,
                is_series: self.is_series,
                count_label,
                fallback_status: "Web novel",
                can_sync: true,
            },
            show_menu,
            is_mobile,
        )
    }
}
