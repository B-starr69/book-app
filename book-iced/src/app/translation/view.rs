//! The translation panel and the translated text in the reader.

use iced::widget::{
    button, column, container, pick_list, progress_bar, row, scrollable, text, text_editor, toggler,
};

use super::*;

impl MyApp {
    /// The first few entries waiting to be checked, each with where it came from, and buttons to
    /// accept or remove it. Hidden while the reader edits the glossary text, so the two can't
    /// disagree.
    pub(super) fn render_unchecked_glossary(&self) -> Option<Element<'_, Message>> {
        const SHOWN: usize = 3;
        let unchecked = self.unchecked_glossary();
        if unchecked.is_empty() || self.translation.glossary_dirty {
            return None;
        }
        let mut list = column![
            row![
                text(format!(
                    "New in the glossary: check these ({})",
                    unchecked.len()
                ))
                .size(12)
                .color(theme::STAR_AMBER),
                space_fill_x(),
                secondary_button(
                    "All look right",
                    Message::Translation(TranslationMessage::CheckGlossary(
                        unchecked.iter().map(|e| e.term.clone()).collect(),
                    )),
                ),
            ]
            .align_y(Alignment::Center),
        ]
        .spacing(6);
        for entry in unchecked.iter().take(SHOWN) {
            let mut item = column![
                text(format!("{} = {}", entry.term, entry.translation))
                    .size(12)
                    .color(theme::TEXT_SLATE_50),
            ]
            .spacing(2);
            if !entry.context.is_empty() {
                item = item.push(
                    text(format!("“{}”", entry.context))
                        .size(11)
                        .color(theme::TEXT_SLATE_500),
                );
            }
            list = list.push(
                row![
                    item.width(Length::Fill),
                    secondary_button(
                        "Looks right",
                        Message::Translation(TranslationMessage::CheckGlossary(vec![
                            entry.term.clone(),
                        ])),
                    ),
                    secondary_button(
                        "Remove",
                        Message::Translation(TranslationMessage::RemoveGlossaryTerm(
                            entry.term.clone(),
                        )),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            );
        }
        if unchecked.len() > SHOWN {
            list = list.push(
                text(format!(
                    "{} more after these. To change one, edit its line below.",
                    unchecked.len() - SHOWN
                ))
                .size(11)
                .color(theme::TEXT_SLATE_500),
            );
        } else {
            list = list.push(
                text("To change one, edit its line below.")
                    .size(11)
                    .color(theme::TEXT_SLATE_500),
            );
        }
        Some(list.into())
    }

    pub(in crate::app) fn render_translate_button(&self) -> Element<'_, Message> {
        let active = self.showing_translation() || self.translation.job.is_some();
        let open = self.translation.show_panel;
        let label = match &self.translation.job {
            Some(_) => {
                let (done, total) = self.translation_progress();
                format!("{done}/{total}")
            }
            None => "Translate".to_string(),
        };
        button(icon_label(
            Icon::Globe,
            label,
            12,
            if active {
                theme::ACCENT_INDIGO_400
            } else {
                theme::TEXT_SLATE_50
            },
        ))
        .on_press(Message::Translation(TranslationMessage::TogglePanel))
        .padding([8, 12])
        .style(move |_, status| button::Style {
            background: Some(iced::Background::Color(if active {
                theme::ACCENT_INDIGO_MUTED
            } else if open || status == button::Status::Hovered {
                theme::BG_SLATE_700
            } else {
                theme::BG_SLATE_800
            })),
            border: iced::Border {
                color: if open || active {
                    theme::ACCENT_INDIGO_500
                } else {
                    theme::BORDER_SLATE_700
                },
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        })
        .into()
    }

    pub(in crate::app) fn render_translation_overlay(
        &self,
        is_mobile: bool,
    ) -> Element<'_, Message> {
        let state = &self.translation;
        let header = row![
            icon(Icon::Globe, 17.0, theme::ACCENT_INDIGO_400),
            bold_text("Translation")
                .size(14)
                .color(theme::TEXT_SLATE_50),
            space_fill_x(),
            button(icon(Icon::Close, 15.0, theme::TEXT_SLATE_400))
                .on_press(Message::Translation(TranslationMessage::ClosePanel))
                .padding(6)
                .style(theme::ghost_button),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let languages: Vec<TargetLanguage> = LANGUAGES
            .iter()
            .map(|(code, name)| TargetLanguage { code, name })
            .collect();
        let selected = languages.iter().find(|l| l.code == state.target).cloned();
        let target = pick_list(languages, selected, |l| {
            Message::Translation(TranslationMessage::SetTarget(l))
        })
        .padding(6);
        let from = match &state.source_language {
            Some(code) => format!("from {}", language_name(code)),
            None => "language not detected".to_string(),
        };
        let target_row = row![
            text("Into").size(12).color(theme::TEXT_SLATE_400),
            target,
            text(from).size(11).color(theme::TEXT_SLATE_500),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let mode_button = |label: &'static str, mode: ShowMode| {
            choice_button(
                label,
                state.mode == mode,
                Message::Translation(TranslationMessage::SetMode(mode)),
            )
        };
        let modes = row![
            mode_button("Translation", ShowMode::Translated),
            mode_button("Side by side", ShowMode::Bilingual),
            mode_button("Original", ShowMode::Original),
        ]
        .spacing(6);

        let (done, total) = self.translation_progress();
        let status: Element<'_, Message> = if state.waiting_for_engine.is_some() {
            text("Loading the on-device model…")
                .size(12)
                .color(theme::TEXT_SLATE_400)
                .into()
        } else if state.job.is_some() {
            let step = match &state.stage {
                None => "Getting the story so far…".to_string(),
                Some(Stage::Reading(progress)) if progress.is_empty() => {
                    "Step 1 of 3: reading the chapter for context…".to_string()
                }
                Some(Stage::Reading(progress)) => format!("Step 1 of 3: {progress}…"),
                Some(Stage::Glossary) => {
                    "Step 2 of 3: adding new names and terms to the glossary…".into()
                }
                Some(Stage::Translating) => {
                    let left = state
                        .translating_since
                        .as_ref()
                        .filter(|(key, ..)| state.job.as_ref().is_some_and(|j| j.key == *key))
                        .and_then(|(_, since, start)| {
                            time_left(
                                since.elapsed(),
                                done.saturating_sub(*start),
                                total.saturating_sub(done),
                            )
                        })
                        .map(|left| format!(", {left}"))
                        .unwrap_or_default();
                    format!("Step 3 of 3: translating… {done} of {total} paragraphs{left}")
                }
            };
            row![
                text(step).size(12).color(theme::ACCENT_INDIGO_400),
                space_fill_x(),
                secondary_button("Stop", Message::Translation(TranslationMessage::Stop)),
            ]
            .align_y(Alignment::Center)
            .into()
        } else {
            let engine = state
                .current
                .as_ref()
                .filter(|(_, t)| t.done_count() > 0)
                .map(|(_, t)| t.engine_id.clone());
            let retranslate = Message::Translation(TranslationMessage::Retranslate);
            let translate = Message::Translation(TranslationMessage::Translate);
            match engine {
                // Kept as it is until asked: the old translation still reads fine.
                Some(engine) if !has_context(&engine) => {
                    let mut actions = row![primary_button_owned(
                        "Retranslate with context".into(),
                        retranslate
                    )]
                    .spacing(6);
                    if done < total {
                        actions = actions.push(secondary_button("Continue", translate));
                    }
                    column![
                        text(format!(
                            "Translated before story context ({engine}): names and genders may \
                             not match from chapter to chapter."
                        ))
                        .size(12)
                        .color(theme::STAR_AMBER),
                        actions,
                    ]
                    .spacing(6)
                    .into()
                }
                Some(engine) if total > 0 && done >= total => row![
                    row![
                        icon(Icon::Check, 13.0, theme::SUCCESS_GREEN),
                        text(format!("Translated ({})", engine_label(&engine)))
                            .size(12)
                            .color(theme::TEXT_SLATE_400),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    space_fill_x(),
                    secondary_button("Translate again", retranslate),
                ]
                .align_y(Alignment::Center)
                .into(),
                _ => {
                    let label = if done > 0 {
                        format!("Continue ({done} of {total} done)")
                    } else {
                        "Translate chapter".to_string()
                    };
                    primary_button_owned(label, translate)
                }
            }
        };

        let same_language = state.source_language.as_deref() == Some(state.target.as_str());
        let assistant = match self.ai.backend {
            AiBackend::Local => format!("its on-device model, {}", self.ai.model().name),
            AiBackend::Cloud => format!("its cloud model, {}", self.ai.cloud.model),
        };
        let how = if self.drafts_first() {
            "then polishes a draft an offline model makes of every paragraph, with the story so \
             far"
        } else {
            "then translates with the story so far"
        };
        let engine_note = format!(
            "The reading assistant ({assistant}) reads each chapter, keeps names consistent, \
             {how}. Change the assistant in Settings."
        );

        let auto = toggler(self.book_is_auto())
            .label("Translate this book automatically, a chapter ahead")
            .text_size(12)
            .size(16)
            .on_toggle(|on| Message::Translation(TranslationMessage::SetAuto(on)));

        let glossary_editor = text_editor(&state.glossary)
            .placeholder("Name = Translation, one per line")
            .on_action(|a| Message::Translation(TranslationMessage::EditGlossary(a)))
            .height(110)
            .size(12);
        let mut glossary_actions = row![].spacing(6).align_y(Alignment::Center);
        if state.glossary_filling {
            glossary_actions = glossary_actions.push(
                text("Filling in names…")
                    .size(12)
                    .color(theme::TEXT_SLATE_400),
            );
        } else if !state.glossary_dirty && !self.known_characters().is_empty() {
            glossary_actions = glossary_actions.push(secondary_button(
                "Fill from characters",
                Message::Translation(TranslationMessage::FillGlossary),
            ));
        }
        if state.glossary_dirty {
            glossary_actions = glossary_actions.push(primary_button(
                "Save glossary",
                Message::Translation(TranslationMessage::SaveGlossary),
            ));
        }

        let mut body = column![header, target_row, modes, status].spacing(10);
        if same_language {
            body = body.push(
                text(format!(
                    "This chapter already looks {}.",
                    language_name(&state.target)
                ))
                .size(11)
                .color(theme::STAR_AMBER),
            );
        }
        if let Some(e) = &state.error {
            body = body.push(text(e).size(12).color(theme::ERROR_RED));
        }
        body = body.push(auto);
        let mut glossary = column![
            bold_text("Glossary").size(12).color(theme::TEXT_SLATE_300),
            text("Names and terms to translate the same way in every chapter of this book.")
                .size(11)
                .color(theme::TEXT_SLATE_500),
        ]
        .spacing(4);
        if let Some(unchecked) = self.render_unchecked_glossary() {
            glossary = glossary.push(unchecked);
        }
        glossary = glossary.push(glossary_editor).push(glossary_actions);
        if let Some(status) = &state.glossary_status {
            glossary = glossary.push(text(status).size(11).color(theme::TEXT_SLATE_400));
        }
        body = body.push(glossary);
        // Drafts are only made for the on-device assistant, in builds with NLLB.
        if self.drafts_first() {
            body = body.push(self.render_nllb_models());
        }
        body = body.push(self.render_tuning());
        body = body.push(text(engine_note).size(11).color(theme::TEXT_SLATE_500));

        let card = container(scrollable(body))
            .width(if is_mobile {
                Length::Fill
            } else {
                Length::Fixed(400.0)
            })
            .padding(16)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_850)),
                border: iced::Border {
                    color: theme::ACCENT_INDIGO_500,
                    width: 1.5,
                    radius: 12.0.into(),
                },
                shadow: iced::Shadow {
                    color: iced::Color::from_rgba(0.0, 0.0, 0.0, 0.5),
                    offset: iced::Vector::new(0.0, 8.0),
                    blur_radius: 20.0,
                },
                ..Default::default()
            });
        let inner: Element<'_, Message> = if is_mobile {
            card.into()
        } else {
            row![space_fill_x(), card].into()
        };
        container(inner)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(iced::Padding {
                top: if is_mobile { 45.0 } else { 55.0 },
                right: 14.0,
                bottom: 14.0,
                left: 14.0,
            })
            .into()
    }

    /// The offline draft models: download, follow the download, or delete each.
    fn render_nllb_models(&self) -> Element<'_, Message> {
        let mut models = column![
            bold_text("Offline draft model")
                .size(12)
                .color(theme::TEXT_SLATE_300),
            text("Drafts every paragraph on this device. The largest one downloaded is used.")
                .size(11)
                .color(theme::TEXT_SLATE_500),
        ]
        .spacing(6);
        for model in nllb::MODELS {
            models = models.push(self.render_nllb_model(model));
        }
        models
            .push(
                text(nllb::LICENSE_NOTE)
                    .size(10)
                    .color(theme::TEXT_SLATE_500),
            )
            .into()
    }

    fn render_nllb_model(&self, model: &'static NllbModel) -> Element<'_, Message> {
        let size = format_size(model.size_bytes());
        let action: Element<'_, Message> = match &self.translation.nllb_download {
            Some(d) if d.model == model => row![
                progress_bar(0.0..=d.total.max(1) as f32, d.done as f32)
                    .length(Length::Fill)
                    .girth(6),
                text(format!("{} / {size}", format_size(d.done)))
                    .size(11)
                    .color(theme::TEXT_SLATE_400),
                secondary_button(
                    "Cancel",
                    Message::Translation(TranslationMessage::CancelNllbDownload)
                ),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into(),
            Some(_) => text("Waiting for the other download…")
                .size(12)
                .color(theme::TEXT_SLATE_400)
                .into(),
            None if nllb::is_downloaded(model) => row![
                row![
                    icon(Icon::Check, 13.0, theme::SUCCESS_GREEN),
                    text(format!("Downloaded ({size})"))
                        .size(12)
                        .color(theme::TEXT_SLATE_400),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                space_fill_x(),
                secondary_button(
                    "Delete",
                    Message::Translation(TranslationMessage::DeleteNllb(model))
                ),
            ]
            .align_y(Alignment::Center)
            .into(),
            None => primary_button_owned(
                format!("Download ({size})"),
                Message::Translation(TranslationMessage::DownloadNllb(model)),
            ),
        };
        column![
            text(format!("{}: {}", model.name, model.description))
                .size(11)
                .color(theme::TEXT_SLATE_400),
            action,
        ]
        .spacing(4)
        .into()
    }

    /// A reader block with its translation: in place of the original, or
    /// above it with the original muted underneath.
    pub(in crate::app) fn render_translated_block<'a>(
        &'a self,
        block: &'a ReaderBlock,
        translated: &'a str,
        size: f32,
        color: iced::Color,
    ) -> Element<'a, Message> {
        let style = &self.reader_style;
        let (size, font, line_height) = match block {
            ReaderBlock::Heading(_, level) => (
                size + if *level <= 2 { 6.0 } else { 2.0 },
                style.font.bold(),
                1.3,
            ),
            _ => (size, style.font.font(), style.spacing.line_height()),
        };
        let translated_text = text(translated)
            .size(size)
            .color(color)
            .font(font)
            .line_height(line_height)
            .align_x(style.alignment())
            .width(Length::Fill);
        if self.translation.mode != ShowMode::Bilingual {
            return translated_text.into();
        }
        column![
            translated_text,
            text(tts_block_text(block))
                .size(size - 3.0)
                .color(style.palette().muted)
                .font(font)
                .line_height(line_height),
        ]
        .spacing(4)
        .into()
    }
}

/// "about 3 min left", from the pace of the `done` paragraphs finished in `elapsed`; nothing
/// until there's a pace to go on.
pub(super) fn time_left(
    elapsed: std::time::Duration,
    done: usize,
    remaining: usize,
) -> Option<String> {
    if done == 0 || remaining == 0 {
        return None;
    }
    let seconds = elapsed.as_secs_f64() / done as f64 * remaining as f64;
    Some(if seconds < 60.0 {
        "less than a minute left".to_string()
    } else {
        format!("about {} min left", (seconds / 60.0).round() as u64)
    })
}

/// A small toggle-style button for one of several choices.
pub(in crate::app) fn choice_button(
    label: &'static str,
    selected: bool,
    on_press: Message,
) -> button::Button<'static, Message> {
    button(text(label).size(11).color(if selected {
        theme::TEXT_SLATE_50
    } else {
        theme::TEXT_SLATE_400
    }))
    .on_press(on_press)
    .padding([5, 10])
    .style(move |_, status| button::Style {
        background: Some(iced::Background::Color(if selected {
            theme::ACCENT_INDIGO_600
        } else if status == button::Status::Hovered {
            theme::BG_SLATE_700
        } else {
            theme::BG_SLATE_800
        })),
        border: iced::Border {
            radius: 6.0.into(),
            ..Default::default()
        },
        ..Default::default()
    })
}

pub(super) fn primary_button_owned(label: String, on_press: Message) -> Element<'static, Message> {
    button(bold_text(label).size(12).color(theme::TEXT_SLATE_50))
        .on_press(on_press)
        .padding([7, 14])
        .style(|_, status| button::Style {
            background: Some(iced::Background::Color(
                if status == button::Status::Hovered {
                    theme::ACCENT_INDIGO_600
                } else {
                    theme::ACCENT_INDIGO_500
                },
            )),
            border: iced::Border {
                radius: 6.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}
