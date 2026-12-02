//! Settings → Read aloud: choosing the engine and voice, and the library of
//! offline voice packs (download, remove).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use book_core::tts::{self, Family, InstalledPack, VoicePack};
use iced::widget::{button, column, container, pick_list, progress_bar, row, text};
use iced::{Alignment, Element, Length, Task};

use crate::helpers::{bold_text, space_fill_x, space_y};
use crate::icons::{Icon, icon_label};
use crate::theme;
use crate::tts_manager::TtsProvider;

use super::listing::secondary_button;
use super::{Message, MyApp};

#[derive(Default)]
pub struct VoiceLibrary {
    /// Downloadable packs, once fetched.
    pub catalog: Option<Vec<VoicePack>>,
    pub loading_catalog: bool,
    /// Language whose packs are listed (ISO 639-1).
    pub language: Option<String>,
    pub installed: Vec<InstalledPack>,
    pub download: Option<Download>,
    pub error: Option<String>,
}

pub struct Download {
    pub pack_id: String,
    pub done: u64,
    pub total: u64,
    cancel: Arc<AtomicBool>,
}

/// A language in the "Get voices" picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageChoice {
    pub code: String,
    pub label: String,
}

impl std::fmt::Display for LanguageChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.label)
    }
}

#[derive(Clone)]
pub enum VoiceMessage {
    LoadCatalog,
    CatalogLoaded(Result<Vec<VoicePack>, String>),
    ChooseLanguage(LanguageChoice),
    Download(String),
    Progress(u64, u64),
    Finished(Result<InstalledPack, String>),
    Cancel,
    Delete(String),
    Deleted(Result<(), String>),
    /// Shows (or clears) a problem under the voice settings.
    Status(Option<String>),
}

impl MyApp {
    /// Called when Settings opens: re-reads installed packs and fetches the
    /// catalog the first time.
    pub(super) fn open_voice_library(&mut self) -> Task<Message> {
        self.voice_library.installed = tts::installed_packs();
        self.refresh_tts_voices();
        if self.voice_library.language.is_none() {
            self.voice_library.language = Some(
                self.selected_tts_voice
                    .language
                    .clone()
                    .unwrap_or_else(|| "en".to_string()),
            );
        }
        if self.voice_library.catalog.is_none() && !self.voice_library.loading_catalog {
            return Task::done(Message::Voices(VoiceMessage::LoadCatalog));
        }
        Task::none()
    }

    pub(super) fn update_voices(&mut self, message: VoiceMessage) -> Task<Message> {
        let library = &mut self.voice_library;
        match message {
            VoiceMessage::LoadCatalog => {
                library.loading_catalog = true;
                library.error = None;
                Task::perform(
                    async { tts::fetch_catalog().await.map_err(|e| format!("{e:#}")) },
                    |result| Message::Voices(VoiceMessage::CatalogLoaded(result)),
                )
            }
            VoiceMessage::CatalogLoaded(result) => {
                library.loading_catalog = false;
                match result {
                    Ok(catalog) => library.catalog = Some(catalog),
                    Err(e) => library.error = Some(e),
                }
                Task::none()
            }
            VoiceMessage::ChooseLanguage(choice) => {
                library.language = Some(choice.code);
                Task::none()
            }
            VoiceMessage::Download(pack_id) => {
                if library.download.is_some() {
                    return Task::none();
                }
                let Some(pack) = library
                    .catalog
                    .iter()
                    .flatten()
                    .find(|p| p.id == pack_id)
                    .cloned()
                else {
                    return Task::none();
                };
                let cancel = Arc::new(AtomicBool::new(false));
                library.download = Some(Download {
                    pack_id,
                    done: 0,
                    total: pack.size_bytes,
                    cancel: cancel.clone(),
                });
                library.error = None;
                Task::run(
                    iced::stream::channel(16, async move |mut out| {
                        use iced::futures::SinkExt;
                        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                        let work = tokio::spawn(async move {
                            let mut last_step = u64::MAX;
                            tts::install_pack(&pack, &cancel, |done, total| {
                                // Every 0.5%, so the UI isn't flooded with updates.
                                let step = done * 200 / total.max(1);
                                if step != last_step {
                                    last_step = step;
                                    let _ = tx.send(VoiceMessage::Progress(done, total));
                                }
                            })
                            .await
                            .map_err(|e| format!("{e:#}"))
                        });
                        while let Some(progress) = rx.recv().await {
                            let _ = out.send(progress).await;
                        }
                        let result = work.await.unwrap_or_else(|e| Err(e.to_string()));
                        let _ = out.send(VoiceMessage::Finished(result)).await;
                    }),
                    Message::Voices,
                )
            }
            VoiceMessage::Progress(done, total) => {
                if let Some(download) = &mut library.download {
                    download.done = done;
                    download.total = total;
                }
                Task::none()
            }
            VoiceMessage::Cancel => {
                if let Some(download) = &library.download {
                    download.cancel.store(true, Ordering::Relaxed);
                }
                Task::none()
            }
            VoiceMessage::Finished(result) => {
                library.download = None;
                match result {
                    Ok(pack) => {
                        library.installed = tts::installed_packs();
                        self.refresh_tts_voices();
                        let adopt = self.adopt_new_pack(&pack);
                        Task::batch([adopt, self.refresh_storage()])
                    }
                    Err(e) => {
                        if !e.contains(&book_core::ai::Cancelled.to_string()) {
                            library.error = Some(e);
                        }
                        self.refresh_storage()
                    }
                }
            }
            VoiceMessage::Delete(pack_id) => Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || tts::delete_pack(&pack_id))
                        .await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| e.to_string())
                },
                |result| Message::Voices(VoiceMessage::Deleted(result)),
            ),
            VoiceMessage::Status(error) => {
                library.error = error;
                Task::none()
            }
            VoiceMessage::Deleted(result) => {
                if let Err(e) = result {
                    library.error = Some(e);
                }
                library.installed = tts::installed_packs();
                self.refresh_tts_voices();
                self.refresh_storage()
            }
        }
    }

    /// Makes a freshly installed pack the voice for any language that had
    /// none, and the current voice if nothing was selected.
    fn adopt_new_pack(&mut self, pack: &InstalledPack) -> Task<Message> {
        let mut changed = false;
        for voice in &pack.voices {
            if !self.tts_voices_by_language.contains_key(&voice.language) {
                // Kokoro's own pick for English is "Heart".
                let best = pack
                    .voices
                    .iter()
                    .filter(|v| v.language == voice.language)
                    .find(|v| v.name == "Heart")
                    .unwrap_or(voice);
                self.tts_voices_by_language
                    .insert(voice.language.clone(), best.id.clone());
                changed = true;
            }
        }
        let has_voice = self
            .tts_voices
            .iter()
            .any(|v| v.id == self.selected_tts_voice.id && !v.id.is_empty());
        if self.tts_provider == TtsProvider::OnDevice && !has_voice {
            let first = pack.voices.first().map(|v| v.language.clone());
            if let Some(id) = first.and_then(|l| self.tts_voices_by_language.get(&l).cloned())
                && let Some(voice) = self.tts_voices.iter().find(|v| v.id == id)
            {
                self.selected_tts_voice = voice.clone();
                return Task::done(Message::SelectTtsVoice(voice.clone()));
            }
        }
        match (changed, serde_json::to_string(&self.tts_voices_by_language)) {
            (true, Ok(json)) => self.save_setting(super::tts::SETTING_TTS_VOICES_BY_LANGUAGE, json),
            _ => Task::none(),
        }
    }

    pub(super) fn render_voice_settings_card<'a>(
        &'a self,
        is_mobile: bool,
    ) -> Element<'a, Message> {
        let is_offline = self.tts_provider == TtsProvider::OnDevice;
        let provider_row = row![
            choice_button(
                Icon::Laptop,
                "Offline voices",
                is_offline,
                TtsProvider::OnDevice
            ),
            choice_button(
                Icon::Cloud,
                "Cloud (OpenAI-compatible)",
                !is_offline,
                TtsProvider::Cloud
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let voice_control: Element<'a, Message> = if self.tts_voices.is_empty() {
            text("No offline voices yet. Download one below.")
                .size(13)
                .color(theme::TEXT_SLATE_400)
                .into()
        } else {
            let picker = pick_list(
                &self.tts_voices[..],
                Some(&self.selected_tts_voice),
                Message::SelectTtsVoice,
            )
            .padding(8);
            let test = button(icon_label(
                Icon::Volume,
                "Test voice",
                12,
                theme::TEXT_SLATE_50,
            ))
            .on_press(Message::TestTtsVoice)
            .padding([8, 14])
            .style(theme::primary_button);
            if is_mobile {
                column![picker.width(Length::Fill), test.width(Length::Fill)]
                    .spacing(8)
                    .into()
            } else {
                row![picker, test]
                    .spacing(10)
                    .align_y(Alignment::Center)
                    .into()
            }
        };

        let tip = if is_offline {
            "Voices run entirely on this device. Each language keeps its own voice: \
             a chapter is read with the voice you last picked for its language."
        } else {
            "Uses the provider and API key from Reading assistant → Cloud (speech API, billed by the provider)."
        };

        let mut body = column![
            text("Engine").size(13).color(theme::TEXT_SLATE_400),
            provider_row,
            space_y(8.0),
            text("Narrator voice").size(13).color(theme::TEXT_SLATE_400),
            voice_control,
            text(tip).size(12).color(theme::TEXT_SLATE_500),
        ]
        .spacing(6);

        if is_offline {
            body = body
                .push(space_y(10.0))
                .push(self.render_installed_packs())
                .push(space_y(10.0))
                .push(self.render_voice_catalog());
        }
        if let Some(e) = &self.voice_library.error {
            body = body.push(text(e).size(12).color(theme::ERROR_RED));
        }

        container(
            column![
                bold_text("Read aloud").size(17).color(theme::TEXT_SLATE_50),
                text("Listen to chapters with offline or cloud voices.")
                    .size(13)
                    .color(theme::TEXT_SLATE_400),
                space_y(10.0),
                body,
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
        .into()
    }

    fn render_installed_packs(&self) -> Element<'_, Message> {
        let installed = &self.voice_library.installed;
        let mut list = column![
            bold_text("Installed voices")
                .size(14)
                .color(theme::TEXT_SLATE_50)
        ]
        .spacing(6);
        if installed.is_empty() {
            return list
                .push(text("None yet.").size(12).color(theme::TEXT_SLATE_500))
                .into();
        }
        for pack in installed {
            let languages = pack
                .pack
                .languages
                .iter()
                .map(|l| tts::language_name(l))
                .collect::<Vec<_>>()
                .join(", ");
            let detail = format!(
                "{languages} · {} voice{} · {}",
                pack.voices.len(),
                if pack.voices.len() == 1 { "" } else { "s" },
                tts::format_size(pack.pack.size_bytes)
            );
            list = list.push(pack_row(
                &pack.pack.title,
                detail,
                secondary_button(
                    "Remove",
                    Message::Voices(VoiceMessage::Delete(pack.pack.id.clone())),
                )
                .into(),
            ));
        }
        list.into()
    }

    fn render_voice_catalog(&self) -> Element<'_, Message> {
        let library = &self.voice_library;
        let header = bold_text("Get more voices")
            .size(14)
            .color(theme::TEXT_SLATE_50);
        let Some(catalog) = &library.catalog else {
            let status: Element<'_, Message> = if library.loading_catalog {
                text("Loading the voice list…")
                    .size(12)
                    .color(theme::TEXT_SLATE_400)
                    .into()
            } else {
                secondary_button(
                    "Load voice list",
                    Message::Voices(VoiceMessage::LoadCatalog),
                )
                .into()
            };
            return column![header, status].spacing(6).into();
        };

        let languages: Vec<LanguageChoice> = tts::catalog_languages(catalog)
            .into_iter()
            .map(|(code, name)| {
                let count = catalog
                    .iter()
                    .filter(|p| p.languages.contains(&code))
                    .count();
                LanguageChoice {
                    label: format!("{name} ({count})"),
                    code,
                }
            })
            .collect();
        let selected = languages
            .iter()
            .find(|l| Some(&l.code) == library.language.as_ref())
            .cloned();
        let picker = pick_list(languages, selected, |choice| {
            Message::Voices(VoiceMessage::ChooseLanguage(choice))
        })
        .placeholder("Choose a language")
        .padding(7);

        let mut list = column![
            header,
            text("Kokoro sounds most natural but needs a fast CPU; Piper voices are light and quick. \
                  Higher quality means a bigger download.")
                .size(12)
                .color(theme::TEXT_SLATE_500),
            row![text("Language").size(13).color(theme::TEXT_SLATE_400), picker]
                .spacing(10)
                .align_y(Alignment::Center),
        ]
        .spacing(6);

        let Some(language) = &library.language else {
            return list.into();
        };
        let mut packs: Vec<&VoicePack> = catalog
            .iter()
            .filter(|p| p.languages.contains(language))
            .collect();
        packs.sort_by_key(|p| (p.family != Family::Kokoro, p.title.clone()));

        for pack in packs {
            let installed = library.installed.iter().any(|i| i.pack.id == pack.id);
            let action: Element<'_, Message> = match &library.download {
                Some(d) if d.pack_id == pack.id => row![
                    progress_bar(0.0..=d.total.max(1) as f32, d.done as f32)
                        .length(120)
                        .girth(6),
                    secondary_button("Cancel", Message::Voices(VoiceMessage::Cancel)),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .into(),
                _ if installed => {
                    icon_label(Icon::Check, "Installed", 12, theme::SUCCESS_GREEN).into()
                }
                busy => button(icon_label(
                    Icon::Download,
                    "Download",
                    12,
                    if busy.is_some() {
                        theme::TEXT_SLATE_500
                    } else {
                        theme::TEXT_SLATE_200
                    },
                ))
                .on_press_maybe(
                    busy.is_none()
                        .then(|| Message::Voices(VoiceMessage::Download(pack.id.clone()))),
                )
                .padding([7, 12])
                .style(theme::secondary_button)
                .into(),
            };
            let family = match pack.family {
                Family::Kokoro => "Kokoro",
                Family::Piper => "Piper",
            };
            let detail = if pack.languages.len() > 1 {
                let names: Vec<&str> = pack
                    .languages
                    .iter()
                    .map(|l| tts::language_name(l))
                    .collect();
                format!(
                    "{family} · {} · {}",
                    names.join(", "),
                    tts::format_size(pack.size_bytes)
                )
            } else {
                format!("{family} · {}", tts::format_size(pack.size_bytes))
            };
            list = list.push(pack_row(&pack.title, detail, action));
        }
        list.into()
    }
}

fn pack_row<'a>(
    title: &'a str,
    detail: String,
    action: Element<'a, Message>,
) -> Element<'a, Message> {
    container(
        row![
            column![
                text(title).size(13).color(theme::TEXT_SLATE_50),
                text(detail).size(11).color(theme::TEXT_SLATE_400),
            ]
            .spacing(2),
            space_fill_x(),
            action,
        ]
        .spacing(10)
        .align_y(Alignment::Center),
    )
    .padding([8, 12])
    .width(Length::Fill)
    .style(|_| container::Style {
        background: Some(iced::Background::Color(theme::BG_SLATE_800)),
        border: iced::Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .into()
}

fn choice_button(
    which: Icon,
    label: &str,
    selected: bool,
    provider: TtsProvider,
) -> Element<'_, Message> {
    let color = if selected {
        theme::TEXT_SLATE_50
    } else {
        theme::TEXT_SLATE_400
    };
    button(icon_label(which, label, 12, color))
        .on_press(Message::SelectTtsProvider(provider))
        .padding([7, 12])
        .style(move |_, status| button::Style {
            background: Some(iced::Background::Color(if selected {
                theme::ACCENT_INDIGO_MUTED
            } else if status == button::Status::Hovered {
                theme::BG_SLATE_800
            } else {
                iced::Color::TRANSPARENT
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
