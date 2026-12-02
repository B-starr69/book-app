use iced::widget::{Space, text};
use iced::{Font, Length};

pub fn bold_text<'a>(label: impl iced::widget::text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    text(label).font(Font {
        weight: iced::font::Weight::Bold,
        ..Default::default()
    })
}

pub fn space_y(y: f32) -> Space {
    Space::new().height(y)
}
pub fn _space_x(x: f32) -> Space {
    Space::new().width(x)
}
pub fn space_fill_x() -> Space {
    Space::new().width(Length::Fill)
}
pub fn space_fill_y() -> Space {
    Space::new().height(Length::Fill)
}

/// A centred icon, title and explanation filling the space it's given: loading,
/// empty and error states.
pub fn empty_state<'a>(
    which: crate::icons::Icon,
    accent: iced::Color,
    title: impl iced::widget::text::IntoFragment<'a>,
    body: impl iced::widget::text::IntoFragment<'a>,
) -> iced::Element<'a, crate::app::Message> {
    use iced::widget::{column, container};
    container(
        column![
            container(crate::icons::icon(which, 26.0, accent))
                .padding(14)
                .style(crate::theme::pill(
                    crate::theme::BG_SLATE_850,
                    crate::theme::BORDER_SLATE_800
                )),
            space_y(6.0),
            bold_text(title).size(17).color(crate::theme::TEXT_SLATE_50),
            text(body)
                .size(13)
                .color(crate::theme::TEXT_SLATE_400)
                .align_x(iced::alignment::Horizontal::Center),
        ]
        .spacing(6)
        .max_width(460)
        .align_x(iced::Alignment::Center),
    )
    .center(Length::Fill)
    .into()
}
