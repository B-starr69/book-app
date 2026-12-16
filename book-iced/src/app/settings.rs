use iced::widget::{button, column, container, row, scrollable, text, text_input};
use iced::{Alignment, Element, Length, Task};

use book_core::importer;

use crate::helpers::{bold_text, space_y};
use crate::icons::{Icon, icon, icon_label};
use crate::theme;

use super::{Message, MyApp};

/// The pages of the Settings tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    #[default]
    Sources,
    ReadAloud,
    Assistant,
    Storage,
}

impl SettingsSection {
    const ALL: [SettingsSection; 4] = [
        SettingsSection::Sources,
        SettingsSection::ReadAloud,
        SettingsSection::Assistant,
        SettingsSection::Storage,
    ];

    fn label(self) -> (Icon, &'static str) {
        match self {
            SettingsSection::Sources => (Icon::Library, "Library & sources"),
            SettingsSection::ReadAloud => (Icon::Headphones, "Read aloud"),
            SettingsSection::Assistant => (Icon::Sparkles, "Reading assistant"),
            SettingsSection::Storage => (Icon::Package, "Storage"),
        }
    }
}

/// A settings card: a titled panel.
fn settings_card<'a>(
    title: &'a str,
    description: &'a str,
    body: impl Into<Element<'a, Message>>,
    is_mobile: bool,
) -> Element<'a, Message> {
    container(
        column![
            bold_text(title).size(17).color(theme::TEXT_SLATE_50),
            text(description).size(13).color(theme::TEXT_SLATE_400),
            space_y(8.0),
            body.into(),
        ]
        .spacing(4),
    )
    .padding(if is_mobile { 14 } else { 20 })
    .width(Length::Fill)
    .style(theme::card)
    .into()
}

/// A tinted note under a form: green when something worked, red when it didn't.
fn status_note<'a>(
    message: impl iced::widget::text::IntoFragment<'a>,
    ok: bool,
) -> Element<'a, Message> {
    let (which, color, background) = if ok {
        (
            Icon::Check,
            theme::SUCCESS_GREEN,
            theme::SUCCESS_GREEN_MUTED,
        )
    } else {
        (
            Icon::Close,
            theme::ERROR_RED,
            iced::Color {
                a: 0.15,
                ..theme::ERROR_RED
            },
        )
    };
    container(
        row![
            icon(which, 15.0, color),
            text(message)
                .size(13)
                .color(theme::TEXT_SLATE_200)
                .width(Length::Fill),
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .padding([10, 12])
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(iced::Background::Color(background)),
        border: iced::Border {
            color,
            width: 1.0,
            radius: theme::RADIUS.into(),
        },
        ..Default::default()
    })
    .into()
}

pub(super) const SETTING_FONT_SIZE: &str = "reader_font_size";

/// Reader and read-aloud choices restored at startup.
#[derive(Debug, Clone, Default)]
pub struct SavedPreferences {
    font_size: Option<String>,
    tts_provider: Option<String>,
    tts_voice: Option<String>,
    tts_speed: Option<String>,
    tts_voices_by_language: Option<String>,
    reader_font: Option<String>,
    reader_theme: Option<String>,
    reader_spacing: Option<String>,
    reader_width: Option<String>,
    reader_justify: Option<String>,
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
                    tts_voices_by_language: get(super::tts::SETTING_TTS_VOICES_BY_LANGUAGE).await,
                    reader_font: get(super::reader_style::SETTING_FONT).await,
                    reader_theme: get(super::reader_style::SETTING_THEME).await,
                    reader_spacing: get(super::reader_style::SETTING_SPACING).await,
                    reader_width: get(super::reader_style::SETTING_WIDTH).await,
                    reader_justify: get(super::reader_style::SETTING_JUSTIFY).await,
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
        self.reader_style = super::reader_style::ReaderStyle::from_saved(
            saved.reader_font.as_deref(),
            saved.reader_theme.as_deref(),
            saved.reader_spacing.as_deref(),
            saved.reader_width.as_deref(),
            saved.reader_justify.as_deref(),
        );
        self.apply_saved_tts(
            saved.tts_provider.as_deref(),
            saved.tts_voice,
            parse(saved.tts_speed),
            saved.tts_voices_by_language,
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
            Message::AskClearSourceCache(source_id) => {
                self.clear_cache_confirm = Some(source_id);
                self.cache_status = None;
                Task::none()
            }
            Message::CancelClearSourceCache => {
                self.clear_cache_confirm = None;
                Task::none()
            }
            Message::ConfirmClearSourceCache => {
                let (Some(source_id), Some(database)) =
                    (self.clear_cache_confirm.take(), self.database.clone())
                else {
                    return Task::none();
                };
                self.clearing_cache = Some(source_id.clone());
                Task::perform(
                    async move {
                        let result = book_core::storage::clear_source_cache(&database, &source_id)
                            .await
                            .map_err(|e| format!("{e:#}"));
                        Message::SourceCacheCleared(source_id, result)
                    },
                    |msg| msg,
                )
            }
            Message::SourceCacheCleared(source_id, result) => {
                self.clearing_cache = None;
                let status = result.map(|cleared| {
                    format!(
                        "Cleared {} and {} saved book page{}. Your library and progress are untouched.",
                        book_core::tts::format_size(cleared.bytes),
                        cleared.books,
                        if cleared.books == 1 { "" } else { "s" },
                    )
                });
                self.cache_status = Some((source_id, status));
                Task::none()
            }
            Message::SourcesLoaded(sources) => {
                self.sources = sources;
                if self.selected_source_id.is_none() {
                    self.selected_source_id = self
                        .sources
                        .iter()
                        .find(|s| s.source.id != "local")
                        .or(self.sources.first())
                        .map(|s| s.source.id.clone());
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    /// A source's "Clear cache" button, its confirmation, or progress while it runs.
    fn clear_cache_action(&self, source_id: &str) -> Element<'_, Message> {
        use super::listing::{primary_button, secondary_button};
        if self.clearing_cache.as_deref() == Some(source_id) {
            return text("Clearing…")
                .size(12)
                .color(theme::TEXT_SLATE_400)
                .into();
        }
        if self.clear_cache_confirm.as_deref() == Some(source_id) {
            return row![
                text("Clear cache?").size(12).color(theme::STAR_AMBER),
                primary_button("Clear", Message::ConfirmClearSourceCache),
                secondary_button("Keep", Message::CancelClearSourceCache),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into();
        }
        let ask = secondary_button(
            "Clear cache",
            Message::AskClearSourceCache(source_id.to_string()),
        );
        // One clear at a time.
        if self.clearing_cache.is_some() {
            ask.on_press_maybe(None).into()
        } else {
            ask.into()
        }
    }

    pub(super) fn render_settings<'a>(&'a self, is_mobile: bool) -> Element<'a, Message> {
        let url_input = text_input("https://github.com/owner/repo", &self.github_url)
            .on_input(Message::GithubUrlChanged)
            .on_submit(Message::ImportSources)
            .padding([12, 14])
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

        let import_button = button(icon_label(
            Icon::Download,
            if self.is_importing {
                "Importing…"
            } else {
                "Import sources"
            },
            13,
            theme::TEXT_SLATE_50,
        ))
        .on_press_maybe(
            (!self.is_importing && !self.github_url.trim().is_empty())
                .then_some(Message::ImportSources),
        )
        .padding([12, 18])
        .style(theme::primary_button);

        let status_box: Option<Element<'_, Message>> = match &self.import_status {
            Some(Ok(message)) => Some(status_note(message, true)),
            Some(Err(message)) => Some(status_note(message, false)),
            None => None,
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

        let importer_card = settings_card(
            "Add sources from GitHub",
            "Paste the URL of a GitHub repository with a `sources/` folder. \
             Its sources are installed into the app's data folder.",
            column![import_row].push(status_box).spacing(10),
            is_mobile,
        );

        let epub_import_card = settings_card(
            "Import an EPUB",
            "Add a book from your device. Its cover, table of contents and your \
             reading progress are kept locally.",
            button(icon_label(
                Icon::FileUp,
                "Choose EPUB file",
                13,
                theme::TEXT_SLATE_50,
            ))
            .on_press_maybe(super::EPUB_IMPORT.then_some(Message::ImportEpub))
            .padding([12, 18])
            .style(theme::primary_button),
            is_mobile,
        );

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
                    container(icon(
                        if s.source.id == "local" {
                            Icon::Library
                        } else {
                            Icon::Globe
                        },
                        18.0,
                        theme::ACCENT_INDIGO_400
                    ))
                    .padding(9)
                    .style(theme::pill(
                        theme::ACCENT_INDIGO_MUTED,
                        iced::Color::TRANSPARENT
                    )),
                    info.width(Length::Fill),
                    text(&s.source.url).size(11).color(theme::TEXT_SLATE_500),
                ]
                .push((s.source.id != "local").then(|| self.clear_cache_action(&s.source.id)))
                .spacing(12)
                .align_y(Alignment::Center),
            )
            .padding(12)
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                border: iced::Border {
                    color: theme::BORDER_SLATE_700,
                    width: 1.0,
                    radius: theme::RADIUS.into(),
                },
                ..Default::default()
            })
            .into()
        }))
        .spacing(8);

        let cache_note: Option<Element<'_, Message>> =
            self.cache_status.as_ref().map(|(source_id, status)| {
                let name = self
                    .sources
                    .iter()
                    .find(|s| &s.source.id == source_id)
                    .map_or(source_id.as_str(), |s| s.source.name.as_str());
                match status {
                    Ok(message) => status_note(format!("{name}: {message}"), true),
                    Err(message) => {
                        status_note(format!("{name}: clearing failed: {message}"), false)
                    }
                }
            });

        let active_sources_card = settings_card(
            "Installed sources",
            "Where Discover and Search find web novels. Clear cache deletes a source's \
             saved chapters and covers and details of books you never used; your \
             library, progress, translations and notes stay.",
            column![sources_list].push(cache_note).spacing(10),
            is_mobile,
        );

        let gap = if is_mobile { 12 } else { 16 };
        let page: Element<'a, Message> = match self.settings_section {
            SettingsSection::Sources => {
                column![active_sources_card, epub_import_card, importer_card]
                    .spacing(gap)
                    .into()
            }
            SettingsSection::ReadAloud => self.render_voice_settings_card(is_mobile),
            SettingsSection::Assistant => self.render_ai_settings_card(),
            SettingsSection::Storage => self.render_storage_card(),
        };

        let tabs = row(SettingsSection::ALL.into_iter().map(|section| {
            let (which, label) = section.label();
            let selected = section == self.settings_section;
            let color = if selected {
                theme::TEXT_SLATE_50
            } else {
                theme::TEXT_SLATE_400
            };
            button(
                row![
                    icon(
                        which,
                        15.0,
                        if selected {
                            theme::ACCENT_INDIGO_400
                        } else {
                            color
                        }
                    ),
                    bold_text(label).size(13).color(color),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .on_press(Message::SettingsSectionSelected(section))
            .padding([8, 14])
            .style(move |_, status| button::Style {
                background: Some(iced::Background::Color(if selected {
                    theme::BG_SLATE_800
                } else if status == button::Status::Hovered {
                    theme::BG_SLATE_850
                } else {
                    iced::Color::TRANSPARENT
                })),
                border: iced::Border {
                    color: if selected {
                        theme::BORDER_SLATE_700
                    } else {
                        iced::Color::TRANSPARENT
                    },
                    width: 1.0,
                    radius: theme::RADIUS.into(),
                },
                ..Default::default()
            })
            .into()
        }))
        .spacing(4);
        let tabs = container(
            scrollable(tabs)
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(3).scroller_width(3),
                ))
                .spacing(4),
        )
        .padding(4)
        .style(|_| container::Style {
            background: Some(iced::Background::Color(theme::BG_SLATE_950)),
            border: iced::Border {
                color: theme::BORDER_SLATE_800,
                width: 1.0,
                radius: 10.0.into(),
            },
            ..Default::default()
        });

        column![
            bold_text("Settings")
                .size(if is_mobile { 20 } else { 26 })
                .color(theme::TEXT_SLATE_50),
            tabs,
            scrollable(container(page).max_width(960).padding(iced::Padding {
                right: 12.0,
                ..Default::default()
            }))
            .width(Length::Fill)
            .height(Length::Fill),
        ]
        .spacing(if is_mobile { 12 } else { 16 })
        .width(Length::Fill)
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
            tts_voices_by_language: Some(r#"{"fr":"vits-piper-fr_FR-siwis-medium#0"}"#.to_string()),
            reader_font: Some("serif".to_string()),
            reader_theme: Some("sepia".to_string()),
            reader_spacing: Some("relaxed".to_string()),
            reader_width: Some("narrow".to_string()),
            reader_justify: Some("true".to_string()),
        });
        assert_eq!(app.reader_font_size, 20.0);
        assert_eq!(
            app.reader_style,
            super::super::reader_style::ReaderStyle {
                font: super::super::reader_style::ReaderFont::Serif,
                theme: super::super::reader_style::ReaderTheme::Sepia,
                spacing: super::super::reader_style::LineSpacing::Relaxed,
                width: super::super::reader_style::TextWidth::Narrow,
                justify: true,
            }
        );
        assert_eq!(
            app.tts_voices_by_language.get("fr").map(String::as_str),
            Some("vits-piper-fr_FR-siwis-medium#0")
        );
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
