use iced::widget::{button, column, container, pick_list, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length, Task};

use book_core::importer;

use crate::helpers::{bold_text, space_fill_x, space_y};
use crate::theme;

use super::{Message, MyApp};

pub(super) const SETTING_FONT_SIZE: &str = "reader_font_size";

/// Reader and read-aloud choices restored at startup.
#[derive(Debug, Clone, Default)]
pub struct SavedPreferences {
    font_size: Option<String>,
    tts_provider: Option<String>,
    tts_voice: Option<String>,
    tts_speed: Option<String>,
}

impl MyApp {
    pub(super) fn load_preferences(&self) -> Task<Message> {
        let Some(db) = self.database.clone() else {
            return Task::none();
        };
        Task::perform(
            async move {
                let get = async |key| db.get_setting(key).await.ok().flatten();
                SavedPreferences {
                    font_size: get(SETTING_FONT_SIZE).await,
                    tts_provider: get(super::tts::SETTING_TTS_PROVIDER).await,
                    tts_voice: get(super::tts::SETTING_TTS_VOICE).await,
                    tts_speed: get(super::tts::SETTING_TTS_SPEED).await,
                }
            },
            Message::PreferencesLoaded,
        )
    }

    fn apply_preferences(&mut self, saved: SavedPreferences) {
        let parse = |value: Option<String>| value.and_then(|v| v.parse::<f32>().ok());
        if let Some(size) =
            parse(saved.font_size).filter(|s| super::reader::FONT_SIZE_RANGE.contains(s))
        {
            self.reader_font_size = size;
        }
        self.apply_saved_tts(
            saved.tts_provider.as_deref(),
            saved.tts_voice,
            parse(saved.tts_speed),
        );
    }

    pub(super) fn update_settings(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::PreferencesLoaded(saved) => {
                self.apply_preferences(saved);
                Task::none()
            }
            Message::GithubUrlChanged(url) => {
                self.github_url = url;
                Task::none()
            }
            Message::ImportSources => {
                if self.github_url.trim().is_empty() {
                    return Task::none();
                }

                if let Some(database) = &self.database {
                    self.is_importing = true;
                    self.import_status = None;

                    let repo_url = self.github_url.clone();
                    let base_dir = book_core::platform::get_app_data_dir();
                    let database = database.clone();

                    Task::perform(
                        async move {
                            let db_client = database;
                            let gitres =
                                importer::import_from_github(&repo_url, &base_dir, &db_client)
                                    .await
                                    .map_err(|e| e.to_string());
                            Message::SourcesImported(gitres)
                        },
                        |msg| msg,
                    )
                } else {
                    Task::none()
                }
            }
            Message::SourcesImported(result) => {
                self.is_importing = false;
                match result {
                    Ok(imported_ids) => {
                        self.import_status = Some(Ok(format!(
                            "Successfully imported {} sources: {}",
                            imported_ids.len(),
                            imported_ids.join(", ")
                        )));
                        self.github_url.clear();

                        if let Some(database) = &self.database {
                            let database = database.clone();
                            Task::perform(
                                async move { database.get_sources().await.unwrap_or_default() },
                                Message::SourcesLoaded,
                            )
                        } else {
                            Task::none()
                        }
                    }
                    Err(err) => {
                        self.import_status = Some(Err(format!("Import failed: {}", err)));
                        Task::none()
                    }
                }
            }
            Message::SourcesLoaded(sources) => {
                self.sources = sources;
                if self.selected_source_id.is_none() {
                    self.selected_source_id = self.sources.first().map(|s| s.source.id.clone());
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    pub(super) fn render_settings<'a>(&'a self, is_mobile: bool) -> Element<'a, Message> {
        let url_input = text_input("https://github.com/owner/repo", &self.github_url)
            .on_input(Message::GithubUrlChanged)
            .on_submit(Message::ImportSources)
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
            });

        let import_button = if self.is_importing {
            button(text("Importing...").color(theme::TEXT_SLATE_400))
                .padding(12)
                .style(|_theme: &iced::Theme, _status| button::Style {
                    background: Some(iced::Background::Color(theme::BG_SLATE_700)),
                    border: iced::Border {
                        radius: 8.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
        } else {
            let is_disabled = self.github_url.trim().is_empty();
            let mut btn = button(
                bold_text("📥 Import Sources")
                    .size(13)
                    .color(theme::TEXT_SLATE_50),
            )
            .padding(12);

            if !is_disabled {
                btn = btn
                    .on_press(Message::ImportSources)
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
                    });
            } else {
                btn = btn.style(|_theme: &iced::Theme, _status| button::Style {
                    background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                    border: iced::Border {
                        color: theme::BORDER_SLATE_700,
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                });
            }
            btn
        };

        let status_box: Element<'_, Message> = match &self.import_status {
            Some(Ok(success_msg)) => {
                container(text(success_msg).size(13).color(theme::TEXT_SLATE_50))
                    .padding(12)
                    .width(Length::Fill)
                    .style(|_| container::Style {
                        background: Some(iced::Background::Color(theme::SUCCESS_GREEN)),
                        border: iced::Border {
                            radius: 8.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    })
                    .into()
            }
            Some(Err(err_msg)) => container(text(err_msg).size(13).color(theme::TEXT_SLATE_50))
                .padding(12)
                .width(Length::Fill)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(theme::ERROR_RED)),
                    border: iced::Border {
                        radius: 8.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .into(),
            None => space_y(0.0).into(),
        };

        let import_row: Element<'_, Message> = if is_mobile {
            column![url_input, import_button.width(Length::Fill)]
                .spacing(8)
                .width(Length::Fill)
                .into()
        } else {
            row![url_input, import_button]
                .spacing(10)
                .width(Length::Fill)
                .into()
        };

        let importer_card = container(
            column![
                bold_text("GitHub Source Importer")
                    .size(17)
                    .color(theme::TEXT_SLATE_50),
                space_y(4.0),
                text("Paste a GitHub repo URL with a `sources/` directory. Plugins are installed into the app data folder.")
                    .size(13)
                    .color(theme::TEXT_SLATE_400),
                space_y(12.0),
                import_row,
                space_y(8.0),
                status_box,
            ]
            .spacing(4)
        )
        .padding(if is_mobile { 14 } else { 20 })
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

        let epub_import_card = container(
            column![
                bold_text("Local EPUB Library")
                    .size(17)
                    .color(theme::TEXT_SLATE_50),
                space_y(4.0),
                text("Import an EPUB from your device. Metadata, cover art, table of contents, and reading progress are stored locally.")
                    .size(13)
                    .color(theme::TEXT_SLATE_400),
                space_y(12.0),
                button(
                    bold_text("📚 Import EPUB")
                        .size(13)
                        .color(theme::TEXT_SLATE_50),
                )
                .on_press(Message::ImportEpub)
                .padding(12)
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
                }),
            ]
            .spacing(4),
        )
        .padding(if is_mobile { 14 } else { 20 })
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

        let sources_list = column(self.sources.iter().map(|s| {
            let mut info = column![
                bold_text(&s.source.name)
                    .size(15)
                    .color(theme::TEXT_SLATE_50)
            ]
            .spacing(2);
            if let Some(desc) = &s.source.description {
                info = info.push(text(desc).size(12).color(theme::TEXT_SLATE_400));
            }

            container(
                row![
                    info,
                    space_fill_x(),
                    text(&s.source.url).size(11).color(theme::TEXT_SLATE_400),
                ]
                .align_y(Alignment::Center),
            )
            .padding(12)
            .width(Length::Fill)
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
        }))
        .spacing(8);

        let active_sources_card = container(
            column![
                row![
                    bold_text("Active Sources")
                        .size(17)
                        .color(theme::TEXT_SLATE_50),
                    space_fill_x(),
                    text(format!("{} sources", self.sources.len()))
                        .size(12)
                        .color(theme::TEXT_SLATE_400),
                ]
                .align_y(Alignment::Center)
                .width(Length::Fill),
                space_y(4.0),
                text("Available scraper extensions used for discovering and reading web novels.")
                    .size(13)
                    .color(theme::TEXT_SLATE_400),
                space_y(12.0),
                sources_list,
            ]
            .spacing(4),
        )
        .padding(if is_mobile { 14 } else { 20 })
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

        let tts_settings_card = {
            let tts_content: Element<'a, Message> = if self.is_tts_loading {
                text("⏳ Loading TTS model and voices...")
                    .size(14)
                    .color(theme::TEXT_SLATE_400)
                    .into()
            } else if self.tts_manager.is_none() {
                column![
                    text("The Kokoro TTS engine provides offline neural speech synthesis with over 50 realistic voices.").size(13).color(theme::TEXT_SLATE_400),
                    space_y(10.0),
                    button(bold_text("⚡ Initialize TTS Engine").size(13).color(theme::TEXT_SLATE_50))
                        .on_press(Message::InitTts)
                        .padding(iced::Padding { top: 8.0, right: 14.0, bottom: 8.0, left: 14.0 })
                        .style(|_, status| button::Style {
                            background: Some(iced::Background::Color(
                                if status == button::Status::Hovered {
                                    theme::ACCENT_INDIGO_600
                                } else {
                                    theme::ACCENT_INDIGO_500
                                }
                            )),
                            border: iced::Border { radius: 8.0.into(), ..Default::default() },
                            ..Default::default()
                        })
                ].spacing(4).into()
            } else {
                let voice_selector = pick_list(
                    &self.tts_voices[..],
                    Some(&self.selected_tts_voice),
                    Message::SelectTtsVoice,
                )
                .padding(8);

                let test_btn = button(
                    bold_text("🔊 Test Voice")
                        .size(13)
                        .color(theme::TEXT_SLATE_50),
                )
                .on_press(Message::TestTtsVoice)
                .padding(iced::Padding {
                    top: 8.0,
                    right: 14.0,
                    bottom: 8.0,
                    left: 14.0,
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
                });

                let is_on_device = self.tts_provider == crate::tts_manager::TtsProvider::OnDevice;
                let is_cloud = self.tts_provider == crate::tts_manager::TtsProvider::Cloud;

                let on_device_btn = button(
                    row![
                        text("💻").size(13),
                        bold_text(" On-Device (Kokoro)")
                            .size(12)
                            .color(if is_on_device {
                                theme::TEXT_SLATE_50
                            } else {
                                theme::TEXT_SLATE_400
                            }),
                    ]
                    .align_y(Alignment::Center),
                )
                .on_press(Message::SelectTtsProvider(
                    crate::tts_manager::TtsProvider::OnDevice,
                ))
                .padding(iced::Padding {
                    top: 6.0,
                    right: 12.0,
                    bottom: 6.0,
                    left: 12.0,
                })
                .style(move |_, status| button::Style {
                    background: Some(iced::Background::Color(if is_on_device {
                        theme::ACCENT_INDIGO_600
                    } else if status == button::Status::Hovered {
                        theme::BG_SLATE_750
                    } else {
                        theme::BG_SLATE_850
                    })),
                    border: iced::Border {
                        color: if is_on_device {
                            theme::ACCENT_INDIGO_500
                        } else {
                            theme::BORDER_SLATE_700
                        },
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                });

                let cloud_btn = button(
                    row![
                        text("☁️").size(13),
                        bold_text(" Cloud (OpenAI-compatible)")
                            .size(12)
                            .color(if is_cloud {
                                theme::TEXT_SLATE_50
                            } else {
                                theme::TEXT_SLATE_400
                            }),
                    ]
                    .align_y(Alignment::Center),
                )
                .on_press(Message::SelectTtsProvider(
                    crate::tts_manager::TtsProvider::Cloud,
                ))
                .padding(iced::Padding {
                    top: 6.0,
                    right: 12.0,
                    bottom: 6.0,
                    left: 12.0,
                })
                .style(move |_, status| button::Style {
                    background: Some(iced::Background::Color(if is_cloud {
                        theme::ACCENT_INDIGO_600
                    } else if status == button::Status::Hovered {
                        theme::BG_SLATE_750
                    } else {
                        theme::BG_SLATE_850
                    })),
                    border: iced::Border {
                        color: if is_cloud {
                            theme::ACCENT_INDIGO_500
                        } else {
                            theme::BORDER_SLATE_700
                        },
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                });

                let provider_row = row![on_device_btn, cloud_btn]
                    .spacing(8)
                    .align_y(Alignment::Center);

                let voice_control: Element<'a, Message> = if is_mobile {
                    column![
                        voice_selector.width(Length::Fill),
                        test_btn.width(Length::Fill),
                    ]
                    .spacing(8)
                    .width(Length::Fill)
                    .into()
                } else {
                    row![voice_selector, test_btn,]
                        .spacing(10)
                        .align_y(Alignment::Center)
                        .into()
                };

                column![
                    text("Engine Provider:").size(13).color(theme::TEXT_SLATE_400),
                    space_y(4.0),
                    provider_row,
                    space_y(10.0),
                    text("Narrator Voice:").size(13).color(theme::TEXT_SLATE_400),
                    space_y(4.0),
                    voice_control,
                    space_y(8.0),
                    text("Tip: Cloud uses the provider and API key from Reading assistant → Cloud (speech API, billed by the provider), while On-Device (Kokoro) runs 100% offline.").size(12).color(theme::TEXT_SLATE_500),
                ].spacing(4).into()
            };

            container(
                column![
                    bold_text("Audio & Text-to-Speech (TTS)")
                        .size(17)
                        .color(theme::TEXT_SLATE_50),
                    space_y(4.0),
                    text("Configure speech synthesis for audiobook listening.")
                        .size(13)
                        .color(theme::TEXT_SLATE_400),
                    space_y(12.0),
                    tts_content,
                ]
                .spacing(4),
            )
            .padding(if is_mobile { 14 } else { 20 })
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_850)),
                border: iced::Border {
                    color: theme::BORDER_SLATE_800,
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            })
        };

        scrollable(
            column![
                bold_text("Sources & Settings")
                    .size(if is_mobile { 20 } else { 24 })
                    .color(theme::TEXT_SLATE_50),
                space_y(if is_mobile { 10.0 } else { 16.0 }),
                tts_settings_card,
                space_y(if is_mobile { 10.0 } else { 16.0 }),
                self.render_ai_settings_card(),
                space_y(if is_mobile { 10.0 } else { 16.0 }),
                epub_import_card,
                space_y(if is_mobile { 10.0 } else { 16.0 }),
                importer_card,
                space_y(if is_mobile { 10.0 } else { 16.0 }),
                active_sources_card,
            ]
            .width(Length::Fill)
            .spacing(4),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tts_manager::TtsProvider;

    #[test]
    fn restores_saved_preferences() {
        let (mut app, _) = MyApp::new();
        app.apply_preferences(SavedPreferences {
            font_size: Some("20".to_string()),
            tts_provider: Some("cloud".to_string()),
            tts_voice: Some("nova".to_string()),
            tts_speed: Some("1.5".to_string()),
        });
        assert_eq!(app.reader_font_size, 20.0);
        assert_eq!(app.tts_provider, TtsProvider::Cloud);
        assert_eq!(app.selected_tts_voice.id, "nova");
        assert_eq!(app.selected_tts_speed, 1.5);
    }

    #[test]
    fn ignores_nonsense_preferences() {
        let (mut app, _) = MyApp::new();
        let voice = app.selected_tts_voice.clone();
        app.apply_preferences(SavedPreferences {
            font_size: Some("9000".to_string()),
            tts_provider: Some("telepathy".to_string()),
            tts_speed: Some("fast".to_string()),
            ..SavedPreferences::default()
        });
        assert_eq!(app.reader_font_size, 16.0);
        assert_eq!(app.tts_provider, TtsProvider::OnDevice);
        assert_eq!(app.selected_tts_voice, voice);
        assert_eq!(app.selected_tts_speed, 1.0);
    }
}
