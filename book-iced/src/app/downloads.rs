//! Settings → Downloads & storage: every model on this computer (reading
//! assistant, translation, voices) in one place, to download or delete, plus
//! cleanup of downloads that never finished.

use std::collections::HashMap;

use book_core::downloads::{self, Leftovers};
use book_core::tts::{self, format_size, language_name};
use book_core::{ai, nllb};
use iced::widget::{button, column, container, progress_bar, row, text};
use iced::{Alignment, Element, Length, Task};

use crate::helpers::{bold_text, space_fill_x, space_y};
use crate::theme;

use super::ai::{AiBackend, AiMessage};
use super::listing::{primary_button, secondary_button};
use super::translation::{TranslationMessage, draft_model};
use super::voices::VoiceMessage;
use super::{Message, MyApp};

#[derive(Default)]
pub struct StorageState {
    /// Disk size of each installed voice pack, by pack id.
    pack_sizes: HashMap<String, u64>,
    leftovers: Leftovers,
    /// The item whose Delete was pressed, waiting for confirmation.
    confirm: Option<Item>,
    error: Option<String>,
}

/// Something that can be deleted from the card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    Assistant(&'static ai::ModelInfo),
    Translation(&'static nllb::NllbModel),
    Voices(String),
}

#[derive(Debug, Clone)]
pub struct Scan {
    pack_sizes: HashMap<String, u64>,
    leftovers: Leftovers,
}

#[derive(Debug, Clone)]
pub enum StorageMessage {
    Scanned(Scan),
    AskDelete(Item),
    ConfirmDelete,
    CancelDelete,
    ClearLeftovers,
    LeftoversCleared(Result<(), String>),
}

fn scan() -> Scan {
    let pack_sizes = tts::installed_packs()
        .into_iter()
        .map(|p| {
            let size = downloads::dir_size(&tts::pack_dir(&p.pack.id));
            (p.pack.id, size)
        })
        .collect();
    Scan {
        pack_sizes,
        leftovers: downloads::find_leftovers(),
    }
}

impl MyApp {
    /// Re-measures what's on disk, off the UI thread. Called when Settings
    /// opens and after every download or delete.
    pub(super) fn refresh_storage(&self) -> Task<Message> {
        Task::perform(
            async { tokio::task::spawn_blocking(scan).await.ok() },
            |scan| match scan {
                Some(scan) => Message::Storage(StorageMessage::Scanned(scan)),
                None => Message::DatabaseUpdated,
            },
        )
    }

    fn any_download_running(&self) -> bool {
        self.ai.download.is_some()
            || self.translation.nllb_download.is_some()
            || self.voice_library.download.is_some()
    }

    pub(super) fn update_storage(&mut self, message: StorageMessage) -> Task<Message> {
        match message {
            StorageMessage::Scanned(scan) => {
                self.storage.pack_sizes = scan.pack_sizes;
                self.storage.leftovers = scan.leftovers;
                Task::none()
            }
            StorageMessage::AskDelete(item) => {
                self.storage.confirm = Some(item);
                Task::none()
            }
            StorageMessage::CancelDelete => {
                self.storage.confirm = None;
                Task::none()
            }
            StorageMessage::ConfirmDelete => {
                let Some(item) = self.storage.confirm.take() else {
                    return Task::none();
                };
                Task::done(match item {
                    Item::Assistant(model) => Message::Ai(AiMessage::DeleteModel(model)),
                    Item::Translation(model) => {
                        Message::Translation(TranslationMessage::DeleteNllb(model))
                    }
                    Item::Voices(id) => Message::Voices(VoiceMessage::Delete(id)),
                })
            }
            StorageMessage::ClearLeftovers => {
                // A running download is writing to one of these files.
                if self.any_download_running() {
                    return Task::none();
                }
                let leftovers = self.storage.leftovers.clone();
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || downloads::remove_leftovers(&leftovers))
                            .await
                            .map_err(|e| e.to_string())?
                            .map_err(|e| format!("{e:#}"))
                    },
                    |result| Message::Storage(StorageMessage::LeftoversCleared(result)),
                )
            }
            StorageMessage::LeftoversCleared(result) => {
                self.storage.error = result.err();
                self.refresh_storage()
            }
        }
    }

    /// Bytes used by everything installed.
    fn storage_used(&self) -> u64 {
        let assistant: u64 = ai::MODELS
            .iter()
            .filter(|m| ai::is_model_downloaded(m))
            .map(|m| m.size_bytes)
            .sum();
        let translation: u64 = nllb::MODELS
            .iter()
            .filter(|m| nllb::is_downloaded(m))
            .map(|m| m.size_bytes())
            .sum();
        let voices: u64 = self.storage.pack_sizes.values().sum();
        assistant + translation + voices + self.storage.leftovers.bytes
    }

    pub(super) fn render_storage_card(&self) -> Element<'_, Message> {
        let header = row![
            bold_text("📦 Downloads & storage")
                .size(15)
                .color(theme::TEXT_SLATE_50),
            space_fill_x(),
            text(format!("{} used", format_size(self.storage_used())))
                .size(12)
                .color(theme::TEXT_SLATE_400),
        ]
        .align_y(Alignment::Center);

        let mut content = column![
            header,
            muted("Models stored on this computer. Everything here runs offline.".into()),
            space_y(4.0),
            section("Reading assistant"),
        ]
        .spacing(6);

        for model in ai::MODELS {
            content = content.push(self.assistant_row(model));
        }

        // Builds without NLLB only list models already downloaded, so they can be deleted.
        let translation_models: Vec<_> = nllb::MODELS
            .iter()
            .filter(|m| nllb::BUILT_IN || nllb::is_downloaded(m))
            .collect();
        if !translation_models.is_empty() {
            content = content.push(space_y(4.0)).push(section("Translation"));
            for model in translation_models {
                content = content.push(self.translation_row(model));
            }
            content = content.push(muted(nllb::LICENSE_NOTE.into()));
        }

        content = content.push(space_y(4.0)).push(section("Voices"));
        if self.voice_library.installed.is_empty() {
            content = content.push(muted(
                "No offline voices yet. Download them in Read aloud above.".into(),
            ));
        }
        for pack in &self.voice_library.installed {
            content = content.push(self.voice_row(pack));
        }

        let leftovers = &self.storage.leftovers;
        if leftovers.bytes > 0 && !self.any_download_running() {
            content = content.push(space_y(4.0)).push(
                row![
                    column![
                        text("Unfinished downloads")
                            .size(13)
                            .color(theme::TEXT_SLATE_300),
                        muted(format!(
                            "{} in {} file{}. Downloads resume from these, so clear them only \
                             if you won't finish them.",
                            format_size(leftovers.bytes),
                            leftovers.paths.len(),
                            if leftovers.paths.len() == 1 { "" } else { "s" },
                        )),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    secondary_button("Clear", Message::Storage(StorageMessage::ClearLeftovers)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }

        if let Some(error) = &self.storage.error {
            content = content.push(text(error).size(12).color(theme::ERROR_RED));
        }

        container(content)
            .width(Length::Fill)
            .padding(16)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_850)),
                border: iced::Border {
                    color: theme::BORDER_SLATE_700,
                    width: 1.0,
                    radius: 12.0.into(),
                },
                ..Default::default()
            })
            .into()
    }

    fn assistant_row(&self, model: &'static ai::ModelInfo) -> Element<'_, Message> {
        let in_use = self.ai.backend == AiBackend::Local && self.ai.model_id == model.id;
        let installed = ai::is_model_downloaded(model);
        let action = match (self.ai.downloading, self.ai.download) {
            (Some(m), Some((done, total))) if m == model => {
                download_progress(done, total, Message::Ai(AiMessage::CancelDownload))
            }
            _ if installed => self.delete_action(Item::Assistant(model)),
            (Some(_), _) => busy(),
            _ => download_button(
                model.size_bytes,
                Message::Ai(AiMessage::DownloadModel(model)),
            ),
        };
        item_row(model.name, model.description, installed, in_use, action)
    }

    fn translation_row(&self, model: &'static nllb::NllbModel) -> Element<'_, Message> {
        let in_use = draft_model(nllb::MODELS) == Some(model);
        let installed = nllb::is_downloaded(model);
        let action = match &self.translation.nllb_download {
            Some(d) if d.model == model => download_progress(
                d.done,
                d.total,
                Message::Translation(TranslationMessage::CancelNllbDownload),
            ),
            _ if installed => self.delete_action(Item::Translation(model)),
            Some(_) => busy(),
            None => download_button(
                model.size_bytes(),
                Message::Translation(TranslationMessage::DownloadNllb(model)),
            ),
        };
        item_row(model.name, model.description, installed, in_use, action)
    }

    fn voice_row<'a>(&'a self, pack: &'a tts::InstalledPack) -> Element<'a, Message> {
        let in_use = tts::parse_voice_id(&self.selected_tts_voice.id)
            .is_some_and(|(id, _)| id == pack.pack.id);
        let languages: Vec<&str> = pack
            .pack
            .languages
            .iter()
            .map(|l| language_name(l))
            .collect();
        let size = self
            .storage
            .pack_sizes
            .get(&pack.pack.id)
            .copied()
            .unwrap_or(pack.pack.size_bytes);
        let detail = format!(
            "{} · {} voice{} · {}",
            languages.join(", "),
            pack.voices.len(),
            if pack.voices.len() == 1 { "" } else { "s" },
            format_size(size),
        );
        let action = self.delete_action(Item::Voices(pack.pack.id.clone()));
        item_row(&pack.pack.title, detail, true, in_use, action)
    }

    /// Delete, or the confirmation once it was pressed.
    fn delete_action(&self, item: Item) -> Element<'_, Message> {
        if self.storage.confirm.as_ref() == Some(&item) {
            return row![
                text("Delete?").size(12).color(theme::STAR_AMBER),
                primary_button("Delete", Message::Storage(StorageMessage::ConfirmDelete)),
                secondary_button("Keep", Message::Storage(StorageMessage::CancelDelete)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into();
        }
        secondary_button("Delete", Message::Storage(StorageMessage::AskDelete(item))).into()
    }
}

fn section(title: &str) -> Element<'_, Message> {
    text(title.to_uppercase())
        .size(11)
        .color(theme::TEXT_SLATE_500)
        .into()
}

fn muted<'a>(value: String) -> Element<'a, Message> {
    text(value).size(12).color(theme::TEXT_SLATE_500).into()
}

fn item_row<'a>(
    name: &'a str,
    detail: impl Into<String>,
    installed: bool,
    in_use: bool,
    action: Element<'a, Message>,
) -> Element<'a, Message> {
    let mut title = row![text(name).size(13).color(theme::TEXT_SLATE_50)]
        .spacing(6)
        .align_y(Alignment::Center);
    if installed {
        title = title.push(text("✓").size(12).color(theme::SUCCESS_GREEN));
    }
    if in_use {
        title = title.push(text("in use").size(11).color(theme::ACCENT_INDIGO_400));
    }
    row![
        column![title, muted(detail.into())]
            .spacing(2)
            .width(Length::Fill),
        action,
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

fn download_button<'a>(size: u64, on_press: Message) -> Element<'a, Message> {
    button(
        bold_text(format!("Download · {}", format_size(size)))
            .size(12)
            .color(theme::TEXT_SLATE_50),
    )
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

/// Another model of the same kind is downloading; one at a time.
fn busy<'a>() -> Element<'a, Message> {
    text("Waiting for the other download")
        .size(11)
        .color(theme::TEXT_SLATE_500)
        .into()
}

fn download_progress<'a>(done: u64, total: u64, cancel: Message) -> Element<'a, Message> {
    row![
        column![
            progress_bar(0.0..=total.max(1) as f32, done as f32)
                .length(140)
                .girth(6),
            text(format!("{} / {}", format_size(done), format_size(total)))
                .size(11)
                .color(theme::TEXT_SLATE_400),
        ]
        .spacing(4),
        secondary_button("Cancel", cancel),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_asks_first_then_sends_the_right_message() {
        let (mut app, _) = MyApp::new();
        let model = &ai::MODELS[1];
        let _ = app.update_storage(StorageMessage::AskDelete(Item::Assistant(model)));
        assert_eq!(app.storage.confirm, Some(Item::Assistant(model)));
        let _ = app.update_storage(StorageMessage::CancelDelete);
        assert_eq!(app.storage.confirm, None);
        // Confirming with nothing pending does nothing.
        let _ = app.update_storage(StorageMessage::ConfirmDelete);
        assert_eq!(app.storage.confirm, None);
    }

    #[test]
    fn leftovers_stay_while_a_download_runs() {
        let (mut app, _) = MyApp::new();
        app.ai.download = Some((1, 2));
        assert!(app.any_download_running());
        app.storage.leftovers.bytes = 5;
        let _ = app.update_storage(StorageMessage::ClearLeftovers);
        assert_eq!(app.storage.leftovers.bytes, 5);
    }
}
