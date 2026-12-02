use iced::widget::{button, container};
use iced::{Background, Border, Color, Shadow, Theme, Vector};

pub const BG_SLATE_950: Color = Color::from_rgb(11.0 / 255.0, 15.0 / 255.0, 25.0 / 255.0);
pub const BG_SLATE_900: Color = Color::from_rgb(15.0 / 255.0, 23.0 / 255.0, 42.0 / 255.0);
pub const BG_SLATE_850: Color = Color::from_rgb(22.0 / 255.0, 32.0 / 255.0, 51.0 / 255.0);
pub const BG_SLATE_800: Color = Color::from_rgb(30.0 / 255.0, 41.0 / 255.0, 59.0 / 255.0);
pub const BG_SLATE_750: Color = Color::from_rgb(41.0 / 255.0, 53.0 / 255.0, 72.0 / 255.0);
pub const BG_SLATE_700: Color = Color::from_rgb(51.0 / 255.0, 65.0 / 255.0, 85.0 / 255.0);

pub const BORDER_SLATE_700: Color = Color::from_rgb(51.0 / 255.0, 65.0 / 255.0, 85.0 / 255.0);
pub const BORDER_SLATE_800: Color = Color::from_rgb(38.0 / 255.0, 50.0 / 255.0, 69.0 / 255.0);

pub const ACCENT_INDIGO_400: Color = Color::from_rgb(129.0 / 255.0, 140.0 / 255.0, 248.0 / 255.0);
pub const ACCENT_INDIGO_500: Color = Color::from_rgb(99.0 / 255.0, 102.0 / 255.0, 241.0 / 255.0);
pub const ACCENT_INDIGO_600: Color = Color::from_rgb(79.0 / 255.0, 70.0 / 255.0, 229.0 / 255.0);
pub const ACCENT_INDIGO_MUTED: Color =
    Color::from_rgba(99.0 / 255.0, 102.0 / 255.0, 241.0 / 255.0, 0.18);

pub const TEXT_SLATE_50: Color = Color::from_rgb(248.0 / 255.0, 250.0 / 255.0, 252.0 / 255.0);
pub const TEXT_SLATE_200: Color = Color::from_rgb(226.0 / 255.0, 232.0 / 255.0, 240.0 / 255.0);
pub const TEXT_SLATE_300: Color = Color::from_rgb(203.0 / 255.0, 213.0 / 255.0, 225.0 / 255.0);
pub const TEXT_SLATE_400: Color = Color::from_rgb(148.0 / 255.0, 163.0 / 255.0, 184.0 / 255.0);
pub const TEXT_SLATE_500: Color = Color::from_rgb(100.0 / 255.0, 116.0 / 255.0, 139.0 / 255.0);

pub const STAR_AMBER: Color = Color::from_rgb(245.0 / 255.0, 158.0 / 255.0, 11.0 / 255.0);
pub const SUCCESS_GREEN: Color = Color::from_rgb(16.0 / 255.0, 185.0 / 255.0, 129.0 / 255.0);
pub const SUCCESS_GREEN_MUTED: Color =
    Color::from_rgba(16.0 / 255.0, 185.0 / 255.0, 129.0 / 255.0, 0.15);
pub const ERROR_RED: Color = Color::from_rgb(239.0 / 255.0, 68.0 / 255.0, 68.0 / 255.0);

pub const RADIUS: f32 = 8.0;

/// The app's own dark palette, so stock widgets (pick lists, scrollbars, text inputs)
/// match the hand-styled ones instead of iced's grey default.
pub fn app_theme() -> Theme {
    Theme::custom_with_fn(
        "Novel Reader".to_string(),
        iced::theme::Palette {
            background: BG_SLATE_900,
            text: TEXT_SLATE_200,
            primary: ACCENT_INDIGO_500,
            success: SUCCESS_GREEN,
            warning: STAR_AMBER,
            danger: ERROR_RED,
        },
        |palette| {
            let mut extended = iced::theme::palette::Extended::generate(palette);
            // Scrollbars: a faint rail and a slate handle rather than a bright bar.
            extended.background.weak.color = BG_SLATE_850;
            extended.background.strongest.color = BG_SLATE_700;
            extended
        },
    )
}

fn button_base(background: Color, text: Color, border: Color) -> button::Style {
    button::Style {
        background: Some(Background::Color(background)),
        text_color: text,
        border: Border {
            color: border,
            width: if border == Color::TRANSPARENT {
                0.0
            } else {
                1.0
            },
            radius: RADIUS.into(),
        },
        ..Default::default()
    }
}

/// The main action on a page.
pub fn primary_button(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Hovered | button::Status::Pressed => {
            button_base(ACCENT_INDIGO_600, TEXT_SLATE_50, Color::TRANSPARENT)
        }
        button::Status::Disabled => button_base(BG_SLATE_800, TEXT_SLATE_500, BORDER_SLATE_700),
        button::Status::Active => button_base(ACCENT_INDIGO_500, TEXT_SLATE_50, Color::TRANSPARENT),
    }
}

/// Everything else that should still look like a button.
pub fn secondary_button(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Hovered | button::Status::Pressed => {
            button_base(BG_SLATE_750, TEXT_SLATE_50, BORDER_SLATE_700)
        }
        button::Status::Disabled => button_base(BG_SLATE_850, TEXT_SLATE_500, BORDER_SLATE_800),
        button::Status::Active => button_base(BG_SLATE_800, TEXT_SLATE_200, BORDER_SLATE_700),
    }
}

/// Icon buttons and list rows: no chrome until hovered.
pub fn ghost_button(_: &Theme, status: button::Status) -> button::Style {
    match status {
        button::Status::Hovered | button::Status::Pressed => {
            button_base(BG_SLATE_800, TEXT_SLATE_50, Color::TRANSPARENT)
        }
        _ => button_base(Color::TRANSPARENT, TEXT_SLATE_300, Color::TRANSPARENT),
    }
}

/// A clickable card, like a book in a list.
pub fn card_button(_: &Theme, status: button::Status) -> button::Style {
    let (background, border) = match status {
        button::Status::Hovered | button::Status::Pressed => (BG_SLATE_800, BORDER_SLATE_700),
        _ => (BG_SLATE_850, BORDER_SLATE_800),
    };
    button::Style {
        background: Some(Background::Color(background)),
        text_color: TEXT_SLATE_200,
        border: Border {
            color: border,
            width: 1.0,
            radius: 10.0.into(),
        },
        ..Default::default()
    }
}

/// A raised panel grouping related content.
pub fn card(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SLATE_850)),
        border: Border {
            color: BORDER_SLATE_800,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..Default::default()
    }
}

/// The background of a whole page.
pub fn page(_: &Theme) -> container::Style {
    container::Style {
        background: Some(Background::Color(BG_SLATE_900)),
        ..Default::default()
    }
}

/// A small rounded label, like a genre or a count.
pub fn pill(background: Color, border: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(background)),
        border: Border {
            color: border,
            width: if border == Color::TRANSPARENT {
                0.0
            } else {
                1.0
            },
            radius: 999.0.into(),
        },
        ..Default::default()
    }
}

/// A book cover's frame, with a soft drop shadow.
pub fn cover_frame(radius: f32) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(BG_SLATE_800)),
        border: Border {
            color: BORDER_SLATE_700,
            width: 1.0,
            radius: radius.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 12.0,
        },
        ..Default::default()
    }
}
