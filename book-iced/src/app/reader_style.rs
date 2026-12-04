//! How the reader lays out a chapter: font, page colours, spacing, width and alignment,
//! and the "Aa" panel that changes them. Each choice is saved like the font size.

use iced::widget::{button, column, container, row, scrollable, slider, text};
use iced::{Alignment, Color, Element, Length, Task};

use crate::helpers::{bold_text, space_fill_x};
use crate::icons::{Icon, icon};
use crate::theme;

use super::reader::{DEFAULT_FONT_SIZE, FONT_SIZE_RANGE};
use super::{Message, MyApp};

pub(super) const SETTING_FONT: &str = "reader_font";
pub(super) const SETTING_THEME: &str = "reader_theme";
pub(super) const SETTING_SPACING: &str = "reader_line_spacing";
pub(super) const SETTING_WIDTH: &str = "reader_width";
pub(super) const SETTING_JUSTIFY: &str = "reader_justify";

/// A setting stored under a short, stable key.
trait Choice: Sized + Copy + PartialEq + 'static {
    const ALL: &'static [Self];
    fn key(self) -> &'static str;
    fn label(self) -> &'static str;

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.key() == key)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReaderFont {
    #[default]
    Sans,
    Serif,
    Mono,
}

impl Choice for ReaderFont {
    const ALL: &'static [Self] = &[Self::Sans, Self::Serif, Self::Mono];
    fn key(self) -> &'static str {
        match self {
            Self::Sans => "sans",
            Self::Serif => "serif",
            Self::Mono => "mono",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Sans => "Sans",
            Self::Serif => "Serif",
            Self::Mono => "Mono",
        }
    }
}

/// Installed fonts tried in order for each kind, before the generic family. iced's
/// generic serif and monospace map to Times New Roman and Courier New, and quietly fall
/// back to the sans font when those aren't installed, as on most Linux systems.
const SERIF_FONTS: &[&str] = &[
    "Literata",
    "Noto Serif",
    "Georgia",
    "Source Serif 4",
    "Merriweather",
    "DejaVu Serif",
    "Liberation Serif",
    "Times New Roman",
];
const MONO_FONTS: &[&str] = &[
    "JetBrains Mono",
    "Noto Sans Mono",
    "DejaVu Sans Mono",
    "Liberation Mono",
    "Cascadia Mono",
    "Consolas",
    "Menlo",
    "Courier New",
];

/// The first installed font of each list, found once.
fn installed_families() -> &'static (Option<&'static str>, Option<&'static str>) {
    static FAMILIES: std::sync::OnceLock<(Option<&'static str>, Option<&'static str>)> =
        std::sync::OnceLock::new();
    FAMILIES.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let installed: std::collections::HashSet<String> = db
            .faces()
            .flat_map(|face| face.families.iter().map(|(name, _)| name.to_lowercase()))
            .collect();
        let first = |names: &[&'static str]| {
            names
                .iter()
                .copied()
                .find(|name| installed.contains(&name.to_lowercase()))
        };
        (first(SERIF_FONTS), first(MONO_FONTS))
    })
}

/// Looks up the installed fonts in the background, so opening the reader doesn't wait.
pub fn warm_up_fonts() {
    std::thread::spawn(|| {
        let _ = installed_families();
    });
}

impl ReaderFont {
    /// An installed font of this kind (Noto Serif, DejaVu Sans Mono…).
    pub fn font(self) -> iced::Font {
        let (serif, mono) = installed_families();
        let family = match self {
            Self::Sans => iced::font::Family::SansSerif,
            Self::Serif => serif.map_or(iced::font::Family::Serif, iced::font::Family::Name),
            Self::Mono => mono.map_or(iced::font::Family::Monospace, iced::font::Family::Name),
        };
        iced::Font {
            family,
            ..iced::Font::default()
        }
    }

    pub fn bold(self) -> iced::Font {
        iced::Font {
            weight: iced::font::Weight::Bold,
            ..self.font()
        }
    }

    pub fn italic(self) -> iced::Font {
        iced::Font {
            style: iced::font::Style::Italic,
            ..self.font()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReaderTheme {
    #[default]
    Night,
    Black,
    Sepia,
    Light,
}

impl Choice for ReaderTheme {
    const ALL: &'static [Self] = &[Self::Night, Self::Black, Self::Sepia, Self::Light];
    fn key(self) -> &'static str {
        match self {
            Self::Night => "night",
            Self::Black => "black",
            Self::Sepia => "sepia",
            Self::Light => "light",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Night => "Night",
            Self::Black => "Black",
            Self::Sepia => "Sepia",
            Self::Light => "Light",
        }
    }
}

/// The colours of the page a chapter is printed on.
#[derive(Debug, Clone, Copy)]
pub struct ReaderPalette {
    pub background: Color,
    pub text: Color,
    /// Titles, headings and bold text.
    pub strong: Color,
    /// Untranslated originals and drafts still being polished.
    pub muted: Color,
    /// Character names you can click.
    pub accent: Color,
    /// Behind the paragraph being read aloud.
    pub highlight: Color,
}

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::from_rgb8(r, g, b)
}

impl ReaderTheme {
    pub fn palette(self) -> ReaderPalette {
        match self {
            Self::Night => ReaderPalette {
                background: theme::BG_SLATE_900,
                text: theme::TEXT_SLATE_200,
                strong: theme::TEXT_SLATE_50,
                muted: theme::TEXT_SLATE_500,
                accent: theme::ACCENT_INDIGO_400,
                highlight: theme::ACCENT_INDIGO_MUTED,
            },
            Self::Black => ReaderPalette {
                background: Color::BLACK,
                text: rgb(212, 212, 216),
                strong: rgb(250, 250, 250),
                muted: rgb(113, 113, 122),
                accent: theme::ACCENT_INDIGO_400,
                highlight: Color::from_rgba8(99, 102, 241, 0.22),
            },
            Self::Sepia => ReaderPalette {
                background: rgb(244, 236, 216),
                text: rgb(91, 70, 54),
                strong: rgb(59, 42, 30),
                muted: rgb(156, 134, 112),
                accent: rgb(160, 82, 45),
                highlight: Color::from_rgba8(160, 82, 45, 0.14),
            },
            Self::Light => ReaderPalette {
                background: rgb(250, 250, 249),
                text: rgb(39, 39, 42),
                strong: rgb(9, 9, 11),
                muted: rgb(161, 161, 170),
                accent: theme::ACCENT_INDIGO_600,
                highlight: Color::from_rgba8(99, 102, 241, 0.12),
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineSpacing {
    Compact,
    #[default]
    Normal,
    Relaxed,
}

impl Choice for LineSpacing {
    const ALL: &'static [Self] = &[Self::Compact, Self::Normal, Self::Relaxed];
    fn key(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Normal => "normal",
            Self::Relaxed => "relaxed",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Normal => "Normal",
            Self::Relaxed => "Relaxed",
        }
    }
}

impl LineSpacing {
    /// Line height as a multiple of the font size.
    pub fn line_height(self) -> f32 {
        match self {
            Self::Compact => 1.35,
            Self::Normal => 1.6,
            Self::Relaxed => 1.9,
        }
    }

    /// Gap between paragraphs, as a multiple of the font size.
    pub fn paragraph_gap(self) -> f32 {
        match self {
            Self::Compact => 0.6,
            Self::Normal => 1.0,
            Self::Relaxed => 1.3,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextWidth {
    Narrow,
    #[default]
    Medium,
    Wide,
}

impl Choice for TextWidth {
    const ALL: &'static [Self] = &[Self::Narrow, Self::Medium, Self::Wide];
    fn key(self) -> &'static str {
        match self {
            Self::Narrow => "narrow",
            Self::Medium => "medium",
            Self::Wide => "wide",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Narrow => "Narrow",
            Self::Medium => "Medium",
            Self::Wide => "Wide",
        }
    }
}

impl TextWidth {
    pub fn max_width(self) -> f32 {
        match self {
            Self::Narrow => 600.0,
            Self::Medium => 760.0,
            Self::Wide => 980.0,
        }
    }
}

/// Everything about how a chapter looks, except the font size.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ReaderStyle {
    pub font: ReaderFont,
    pub theme: ReaderTheme,
    pub spacing: LineSpacing,
    pub width: TextWidth,
    pub justify: bool,
}

impl ReaderStyle {
    pub fn palette(&self) -> ReaderPalette {
        self.theme.palette()
    }

    pub fn alignment(&self) -> iced::widget::text::Alignment {
        if self.justify {
            iced::widget::text::Alignment::Justified
        } else {
            iced::widget::text::Alignment::Left
        }
    }

    /// Restores saved choices; unknown or missing values keep the default.
    pub fn from_saved(
        font: Option<&str>,
        theme: Option<&str>,
        spacing: Option<&str>,
        width: Option<&str>,
        justify: Option<&str>,
    ) -> Self {
        let default = Self::default();
        Self {
            font: font.and_then(ReaderFont::from_key).unwrap_or(default.font),
            theme: theme
                .and_then(ReaderTheme::from_key)
                .unwrap_or(default.theme),
            spacing: spacing
                .and_then(LineSpacing::from_key)
                .unwrap_or(default.spacing),
            width: width.and_then(TextWidth::from_key).unwrap_or(default.width),
            justify: justify.map_or(default.justify, |j| j == "true"),
        }
    }
}

/// The reader's scrollbar, in the page's colours rather than the app's.
pub fn page_scrollbar(
    palette: ReaderPalette,
) -> impl Fn(&iced::Theme, scrollable::Status) -> scrollable::Style {
    move |app_theme, status| {
        let mut style = scrollable::default(app_theme, status);
        let scroller = match status {
            scrollable::Status::Dragged { .. } => palette.muted,
            _ => Color {
                a: 0.45,
                ..palette.muted
            },
        };
        for rail in [&mut style.vertical_rail, &mut style.horizontal_rail] {
            rail.background = None;
            rail.scroller.background = scroller.into();
        }
        style
    }
}

#[derive(Debug, Clone)]
pub enum ReaderStyleMessage {
    TogglePanel,
    ClosePanel,
    SetFont(ReaderFont),
    SetTheme(ReaderTheme),
    SetSpacing(LineSpacing),
    SetWidth(TextWidth),
    SetJustify(bool),
    Reset,
}

impl MyApp {
    pub(super) fn update_reader_style(&mut self, message: ReaderStyleMessage) -> Task<Message> {
        let before = self.reader_style;
        match message {
            ReaderStyleMessage::TogglePanel => {
                self.show_reader_settings = !self.show_reader_settings;
                if self.show_reader_settings {
                    self.show_tts_panel = false;
                    self.ai.show_panel = false;
                    self.translation.show_panel = false;
                }
                return Task::none();
            }
            ReaderStyleMessage::ClosePanel => {
                self.show_reader_settings = false;
                return Task::none();
            }
            ReaderStyleMessage::SetFont(font) => self.reader_style.font = font,
            ReaderStyleMessage::SetTheme(theme) => self.reader_style.theme = theme,
            ReaderStyleMessage::SetSpacing(spacing) => self.reader_style.spacing = spacing,
            ReaderStyleMessage::SetWidth(width) => self.reader_style.width = width,
            ReaderStyleMessage::SetJustify(justify) => self.reader_style.justify = justify,
            ReaderStyleMessage::Reset => {
                self.reader_style = ReaderStyle::default();
                let size = self.update(Message::SetReaderFontSize(DEFAULT_FONT_SIZE));
                return Task::batch([size, self.save_reader_style(before)]);
            }
        }
        self.save_reader_style(before)
    }

    /// Saves the choices that differ from `before`.
    fn save_reader_style(&self, before: ReaderStyle) -> Task<Message> {
        let now = self.reader_style;
        let mut saves = Vec::new();
        if now.font != before.font {
            saves.push(self.save_setting(SETTING_FONT, now.font.key().to_string()));
        }
        if now.theme != before.theme {
            saves.push(self.save_setting(SETTING_THEME, now.theme.key().to_string()));
        }
        if now.spacing != before.spacing {
            saves.push(self.save_setting(SETTING_SPACING, now.spacing.key().to_string()));
        }
        if now.width != before.width {
            saves.push(self.save_setting(SETTING_WIDTH, now.width.key().to_string()));
        }
        if now.justify != before.justify {
            saves.push(self.save_setting(SETTING_JUSTIFY, now.justify.to_string()));
        }
        Task::batch(saves)
    }

    /// The "Aa" button in the reader's toolbar.
    pub(super) fn render_reader_style_button(&self) -> Element<'_, Message> {
        let open = self.show_reader_settings;
        button(
            bold_text("Aa")
                .size(14)
                .font(iced::Font {
                    weight: iced::font::Weight::Bold,
                    ..ReaderFont::Serif.font()
                })
                .color(if open {
                    theme::ACCENT_INDIGO_400
                } else {
                    theme::TEXT_SLATE_50
                }),
        )
        .on_press(Message::ReaderStyle(ReaderStyleMessage::TogglePanel))
        .padding([6, 12])
        .style(move |app_theme, status| {
            let mut style = theme::secondary_button(app_theme, status);
            if open {
                style.background = Some(iced::Background::Color(theme::ACCENT_INDIGO_MUTED));
                style.border.color = theme::ACCENT_INDIGO_500;
            }
            style
        })
        .into()
    }

    pub(super) fn render_reader_style_overlay(&self, is_mobile: bool) -> Element<'_, Message> {
        let style = self.reader_style;
        let size = self.reader_font_size;
        let send = |m: ReaderStyleMessage| Message::ReaderStyle(m);

        let header = row![
            bold_text("Aa")
                .size(16)
                .font(ReaderFont::Serif.bold())
                .color(theme::ACCENT_INDIGO_400),
            bold_text("Reading settings")
                .size(14)
                .color(theme::TEXT_SLATE_50),
            space_fill_x(),
            button(icon(Icon::Close, 15.0, theme::TEXT_SLATE_400))
                .on_press(send(ReaderStyleMessage::ClosePanel))
                .padding(6)
                .style(theme::ghost_button),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let step = |glyph_size: u32, target: f32| {
            let enabled = FONT_SIZE_RANGE.contains(&target);
            button(
                text("A")
                    .size(glyph_size)
                    .line_height(iced::Pixels(18.0))
                    .font(ReaderFont::Serif.bold())
                    .color(if enabled {
                        theme::TEXT_SLATE_50
                    } else {
                        theme::TEXT_SLATE_500
                    }),
            )
            .on_press_maybe(enabled.then_some(Message::SetReaderFontSize(target)))
            .padding([6, 10])
            .style(theme::secondary_button)
        };
        let size_row = row![
            step(11, size - 1.0),
            slider(FONT_SIZE_RANGE, size, Message::SetReaderFontSize).step(1.0_f32),
            step(17, size + 1.0),
            text(format!("{size:.0}"))
                .size(13)
                .color(theme::TEXT_SLATE_300)
                .width(Length::Fixed(24.0))
                .align_x(iced::alignment::Horizontal::Right),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        let fonts = segmented(
            ReaderFont::ALL,
            style.font,
            |f| send(ReaderStyleMessage::SetFont(f)),
            |f| Some(f.font()),
        );

        let themes = row(ReaderTheme::ALL.iter().map(|&choice| {
            let palette = choice.palette();
            let selected = choice == style.theme;
            button(
                column![
                    text("Aa")
                        .size(16)
                        .font(style.font.bold())
                        .color(palette.strong),
                    text(choice.label()).size(11).color(palette.text),
                ]
                .spacing(2)
                .align_x(Alignment::Center),
            )
            .on_press(send(ReaderStyleMessage::SetTheme(choice)))
            .padding([8, 4])
            .width(Length::Fill)
            .style(move |_, status| button::Style {
                background: Some(iced::Background::Color(palette.background)),
                border: iced::Border {
                    color: if selected {
                        theme::ACCENT_INDIGO_400
                    } else if status == button::Status::Hovered {
                        theme::TEXT_SLATE_500
                    } else {
                        theme::BORDER_SLATE_700
                    },
                    width: if selected { 2.0 } else { 1.0 },
                    radius: theme::RADIUS.into(),
                },
                ..Default::default()
            })
            .into()
        }))
        .spacing(8);

        let spacing = segmented(
            LineSpacing::ALL,
            style.spacing,
            |s| send(ReaderStyleMessage::SetSpacing(s)),
            |_| None,
        );
        let width = segmented(
            TextWidth::ALL,
            style.width,
            |w| send(ReaderStyleMessage::SetWidth(w)),
            |_| None,
        );
        let align = row![
            segment_button(
                "Left",
                !style.justify,
                send(ReaderStyleMessage::SetJustify(false)),
                None
            ),
            segment_button(
                "Justified",
                style.justify,
                send(ReaderStyleMessage::SetJustify(true)),
                None
            ),
        ]
        .spacing(4);

        let is_default =
            style == ReaderStyle::default() && (size - DEFAULT_FONT_SIZE).abs() < f32::EPSILON;
        let reset = button(text("Reset to defaults").size(12).color(if is_default {
            theme::TEXT_SLATE_500
        } else {
            theme::TEXT_SLATE_300
        }))
        .on_press_maybe((!is_default).then(|| send(ReaderStyleMessage::Reset)))
        .padding([6, 10])
        .style(theme::ghost_button);

        let mut body = column![
            header,
            section("Text size", size_row),
            section("Font", fonts),
            section("Page", themes),
            section("Line spacing", spacing),
        ]
        .spacing(16);
        // On a phone the text already fills the screen.
        if !is_mobile {
            body = body.push(section("Text width", width));
        }
        body = body
            .push(section("Alignment", align))
            .push(row![space_fill_x(), reset]);

        let card = container(scrollable(body).spacing(6))
            .width(if is_mobile {
                Length::Fill
            } else {
                Length::Fixed(360.0)
            })
            .padding(16)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_850)),
                border: iced::Border {
                    color: theme::BORDER_SLATE_700,
                    width: 1.0,
                    radius: 12.0.into(),
                },
                shadow: iced::Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.5),
                    offset: iced::Vector::new(0.0, 8.0),
                    blur_radius: 20.0,
                },
                ..Default::default()
            });

        container(row![space_fill_x(), card])
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(iced::Padding {
                top: if is_mobile { 50.0 } else { 58.0 },
                right: 14.0,
                bottom: 14.0,
                left: 14.0,
            })
            .into()
    }
}

/// A small uppercase label over its controls.
fn section<'a>(title: &'a str, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    column![
        bold_text(title.to_uppercase())
            .size(10)
            .color(theme::TEXT_SLATE_500),
        content.into(),
    ]
    .spacing(8)
    .into()
}

/// A row of buttons where exactly one is chosen.
fn segmented<'a, T: Choice>(
    all: &'static [T],
    selected: T,
    on_press: impl Fn(T) -> Message,
    font: impl Fn(T) -> Option<iced::Font>,
) -> Element<'a, Message> {
    row(all.iter().map(|&choice| {
        segment_button(
            choice.label(),
            choice == selected,
            on_press(choice),
            font(choice),
        )
    }))
    .spacing(4)
    .into()
}

fn segment_button<'a>(
    label: &'a str,
    selected: bool,
    on_press: Message,
    font: Option<iced::Font>,
) -> Element<'a, Message> {
    let mut label = text(label)
        .size(13)
        .color(if selected {
            theme::TEXT_SLATE_50
        } else {
            theme::TEXT_SLATE_400
        })
        .width(Length::Fill)
        .align_x(iced::alignment::Horizontal::Center);
    if let Some(font) = font {
        label = label.font(font);
    }
    button(label)
        .on_press(on_press)
        .padding([7, 8])
        .width(Length::Fill)
        .style(move |_, status| button::Style {
            background: Some(iced::Background::Color(if selected {
                theme::ACCENT_INDIGO_MUTED
            } else if status == button::Status::Hovered {
                theme::BG_SLATE_800
            } else {
                Color::TRANSPARENT
            })),
            border: iced::Border {
                color: if selected {
                    theme::ACCENT_INDIGO_500
                } else {
                    theme::BORDER_SLATE_700
                },
                width: 1.0,
                radius: theme::RADIUS.into(),
            },
            ..Default::default()
        })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_choices_round_trip() {
        let style = ReaderStyle {
            font: ReaderFont::Serif,
            theme: ReaderTheme::Sepia,
            spacing: LineSpacing::Relaxed,
            width: TextWidth::Wide,
            justify: true,
        };
        let restored = ReaderStyle::from_saved(
            Some(style.font.key()),
            Some(style.theme.key()),
            Some(style.spacing.key()),
            Some(style.width.key()),
            Some(&style.justify.to_string()),
        );
        assert_eq!(restored, style);
    }

    #[test]
    fn unknown_saved_values_keep_defaults() {
        let restored =
            ReaderStyle::from_saved(Some("comic-sans"), Some("neon"), None, Some(""), None);
        assert_eq!(restored, ReaderStyle::default());
    }
}
