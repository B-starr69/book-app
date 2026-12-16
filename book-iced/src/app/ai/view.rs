//! The reading assistant panel, the character card and the assistant settings.

use iced::widget::{
    button, column, container, pick_list, progress_bar, row, scrollable, text, text_input, toggler,
};

use super::*;

impl MyApp {
    pub(in crate::app) fn render_ai_toggle_button(&self) -> Element<'_, Message> {
        let busy = self.ai.job.is_some();
        let is_open = self.ai.show_panel;
        let label = if busy { "AI…" } else { "AI" };
        button(icon_label(
            Icon::Sparkles,
            label,
            12,
            if is_open || busy {
                theme::ACCENT_INDIGO_400
            } else {
                theme::TEXT_SLATE_50
            },
        ))
        .on_press(Message::Ai(AiMessage::TogglePanel))
        .padding([8, 12])
        .style(move |_, status| button::Style {
            background: Some(iced::Background::Color(
                if status == button::Status::Hovered || is_open {
                    theme::BG_SLATE_700
                } else {
                    theme::BG_SLATE_800
                },
            )),
            border: iced::Border {
                color: if is_open || busy {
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

    pub(in crate::app) fn render_ai_overlay(&self, is_mobile: bool) -> Element<'_, Message> {
        let header = row![
            icon(Icon::Sparkles, 17.0, theme::ACCENT_INDIGO_400),
            bold_text("Reading assistant")
                .size(14)
                .color(theme::TEXT_SLATE_50),
            space_fill_x(),
            close_button(AiMessage::ClosePanel),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let tabs = row![
            self.view_tab("Chapter", AiView::Chapter),
            self.view_tab("Story", AiView::Story),
            self.view_tab("Characters", AiView::Characters),
            self.view_tab("Ask", AiView::Ask),
        ]
        .spacing(6);

        let body = match self.model_gate() {
            Some(gate) => gate,
            None => self.render_ai_body(),
        };

        let engine = match self.ai.backend {
            AiBackend::Local => format!("On-device · {}", self.ai.model().name),
            AiBackend::Cloud => format!(
                "Cloud · {} · {}",
                self.ai.cloud.preset().name,
                if self.ai.cloud.model.is_empty() {
                    "no model"
                } else {
                    &self.ai.cloud.model
                }
            ),
        };
        let mut content = column![
            header,
            muted(engine),
            space_y(8.0),
            tabs,
            space_y(12.0),
            body
        ]
        .spacing(4);
        if let Some(error) = &self.ai.error {
            content = content.push(text(error).size(12).color(theme::ERROR_RED));
        }

        let card = container(content)
            .width(if is_mobile {
                Length::Fill
            } else {
                Length::Fixed(420.0)
            })
            .max_height(620.0)
            .padding(16)
            .style(panel_style);

        let inner: Element<'_, Message> = if is_mobile {
            container(card).width(Length::Fill).into()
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

    fn view_tab<'a>(&self, label: &'a str, view: AiView) -> Element<'a, Message> {
        let selected = self.ai.view == view;
        button(text(label).size(12).color(if selected {
            theme::TEXT_SLATE_50
        } else {
            theme::TEXT_SLATE_400
        }))
        .on_press(Message::Ai(AiMessage::SelectView(view)))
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
        .into()
    }

    /// Download / loading prompt shown instead of the panel body until the model is ready.
    fn model_gate(&self) -> Option<Element<'_, Message>> {
        if self.ai.backend == AiBackend::Cloud {
            return self.ai.cloud.missing().map(|missing| {
                muted(format!(
                    "Cloud AI isn't set up yet. {missing} You can also switch to the on-device model there."
                ))
            });
        }
        let model = self.ai.model();
        if let Some((done, total)) = self.ai.download {
            return Some(download_progress(
                self.ai.downloading.unwrap_or(model),
                done,
                total,
            ));
        }
        if !ai::is_model_downloaded(model) {
            return Some(
                column![
                    muted(format!(
                        "The assistant runs entirely on this device. It needs a one-time \
                         download of {model}. You can pick a different model in Settings."
                    )),
                    space_y(8.0),
                    primary_button(
                        format!("Download {}", model.name),
                        Some(AiMessage::Download)
                    ),
                ]
                .spacing(4)
                .into(),
            );
        }
        if self.ai.loading_engine {
            return Some(muted(format!("Loading {} into memory…", model.name)));
        }
        None
    }

    fn render_ai_body(&self) -> Element<'_, Message> {
        let busy = self.ai.job.is_some();
        let running_here = matches!(
            (self.ai.view, self.ai.job),
            (AiView::Chapter, Some(AiJob::Chapter))
                | (AiView::Story, Some(AiJob::Story))
                | (AiView::Characters, Some(AiJob::Characters))
                | (AiView::Ask, Some(AiJob::Ask))
                | (_, Some(AiJob::CatchUp))
        );

        let main: Element<'_, Message> = if running_here {
            self.render_running()
        } else {
            match self.ai.view {
                AiView::Chapter => self.render_chapter_view(busy),
                AiView::Story => self.render_book_note_view(
                    self.spoiler_free(self.ai.story.as_ref()),
                    self.ai.story.is_some(),
                    "Story so far",
                    "A recap of everything up to this chapter, built from chapter summaries.",
                    AiMessage::BuildStory,
                    busy,
                ),
                AiView::Characters => self.render_characters_view(busy),
                AiView::Ask => self.render_ask_view(busy),
            }
        };

        let mut col = column![main].spacing(8);
        if self.ai.view != AiView::Chapter {
            col = col.push(self.render_coverage(busy));
        }
        col.into()
    }

    fn render_running(&self) -> Element<'_, Message> {
        let status = self.ai.status.clone().unwrap_or_else(|| {
            if self.ai.output.is_empty() {
                "Reading… (this can take a minute on CPU)".into()
            } else {
                "Writing…".into()
            }
        });
        column![
            row![
                muted(status),
                space_fill_x(),
                small_button("Stop", Some(AiMessage::Cancel))
            ]
            .align_y(Alignment::Center),
            output_box(&self.ai.output),
            muted("You can keep reading meanwhile. Each finished chapter is saved.".to_string()),
        ]
        .spacing(8)
        .into()
    }

    fn render_chapter_view(&self, busy: bool) -> Element<'_, Message> {
        let notes = self
            .active_chapter
            .as_ref()
            .and_then(|(chapter, _)| self.ai.notes.get(&chapter.id));
        let action = (!busy).then_some(AiMessage::SummarizeChapter);
        match notes {
            Some(notes) => {
                let mut col = column![output_box(&notes.summary)].spacing(8);
                if self
                    .active_chapter
                    .as_ref()
                    .is_some_and(|(chapter, _)| self.ai.outdated.contains_key(&chapter.id))
                {
                    col = col.push(muted(
                        "These notes are from an older version and may miss characters. \
                         Regenerate to update them."
                            .to_string(),
                    ));
                }
                if !notes.characters.is_empty() {
                    col = col.push(label("IN THIS CHAPTER"));
                    for c in &notes.characters {
                        col = col.push(character_line(&c.name, &c.note));
                    }
                }
                col.push(small_button("Regenerate", action)).into()
            }
            None => column![
                muted("Summarize this chapter and note the characters in it.".to_string()),
                space_y(4.0),
                primary_button("Summarize chapter".into(), action),
            ]
            .spacing(4)
            .into(),
        }
    }

    fn render_book_note_view<'a>(
        &'a self,
        note: Option<&'a BookNote>,
        has_hidden: bool,
        title: &'static str,
        description: &'static str,
        build: AiMessage,
        busy: bool,
    ) -> Element<'a, Message> {
        let action = (!busy).then_some(build);
        match note {
            Some(note) => {
                let up_to = self
                    .read_chapters()
                    .iter()
                    .find(|c| c.id == note.up_to_chapter_id)
                    .map_or_else(String::new, |c| c.title.clone());
                let body = output_box(&note.content);
                column![
                    body,
                    muted(format!(
                        "Up to {up_to}, from {} chapter summaries.",
                        note.chapters_used
                    )),
                    small_button("Update", action),
                ]
                .spacing(8)
                .into()
            }
            None => {
                let hint = if has_hidden {
                    format!(
                        "{description} Your saved {} covers later chapters, so it's hidden here.",
                        title.to_lowercase()
                    )
                } else {
                    description.to_string()
                };
                column![
                    muted(hint),
                    space_y(4.0),
                    primary_button(format!("Build {}", title.to_lowercase()), action),
                ]
                .spacing(4)
                .into()
            }
        }
    }

    /// One line about a character: the who's-who line if it has one, else their latest note.
    fn character_blurb(&self, character: &prompts::MergedCharacter) -> String {
        let key = prompts::normalize_name(&character.name);
        self.spoiler_free(self.ai.characters.as_ref())
            .map(|note| prompts::parse_character_lines(&note.content))
            .and_then(|lines| {
                lines
                    .into_iter()
                    .find(|line| prompts::normalize_name(&line.name) == key)
            })
            .map(|line| line.note)
            .or_else(|| character.notes.last().cloned())
            .unwrap_or_default()
    }

    /// Lists everyone noted so far directly, so nobody depends on the model's who's-who
    /// mentioning them. That text only improves the descriptions.
    fn render_characters_view(&self, busy: bool) -> Element<'_, Message> {
        let characters = prompts::merge_characters(&self.known_entries());
        let scanned = self.read_chapters().len();
        let rescan = small_button(
            &format!("Re-read all {scanned}"),
            (!busy).then_some(AiMessage::RescanChapters),
        );
        if characters.is_empty() {
            let hint = if self.ai.has_earlier_volumes {
                "No characters noted yet. Summarize chapters here, or in earlier volumes of the \
                 series, and they'll be listed here and underlined in the text."
            } else {
                "No characters noted yet. Summarize the chapters you've read and they'll be \
                 listed here and underlined in the text."
            };
            return column![muted(hint.to_string()), rescan].spacing(8).into();
        }
        let lines: Vec<Element<'_, Message>> = characters
            .iter()
            .map(|c| character_line(&c.name, &self.character_blurb(c)))
            .collect();
        let action_label = if self.spoiler_free(self.ai.characters.as_ref()).is_some() {
            "Update descriptions"
        } else {
            "Write descriptions"
        };
        let carried = if !self.ai.earlier_entries.is_empty() {
            " Includes earlier volumes."
        } else if self.ai.has_earlier_volumes {
            " Earlier volumes have no notes yet, so their characters aren't included."
        } else {
            ""
        };
        let mut hidden = column![].spacing(4);
        if !self.ai.ignored.is_empty() {
            hidden = hidden.push(label("HIDDEN"));
            for name in &self.ai.ignored {
                hidden = hidden.push(
                    row![
                        text(name.clone()).size(12).color(theme::TEXT_SLATE_400),
                        space_fill_x(),
                        small_button("Restore", Some(AiMessage::RestoreCharacter(name.clone()))),
                    ]
                    .align_y(Alignment::Center),
                );
            }
        }
        column![
            muted(format!(
                "{} characters so far. Click a name for their summary.{carried}",
                characters.len()
            )),
            scrollable(column![column(lines).spacing(6), hidden].spacing(10))
                .height(Length::Shrink),
            row![
                small_button(action_label, (!busy).then_some(AiMessage::BuildCharacters)),
                rescan,
            ]
            .spacing(8),
        ]
        .spacing(8)
        .into()
    }

    /// The card shown when a character's name is clicked. Everything in it stops at the
    /// reader's position, so it can't spoil later chapters.
    pub(in crate::app) fn render_character_card(
        &self,
        is_mobile: bool,
    ) -> Option<Element<'_, Message>> {
        let name = self.ai.open_character.as_deref()?;
        let key = prompts::normalize_name(name);
        let merged = prompts::merge_characters(&self.known_entries());
        let character = merged
            .into_iter()
            .find(|c| prompts::normalize_name(&c.name) == key)?;

        let busy = self.ai.job.is_some();
        let writing_this = self.ai.writing_profile.as_ref() == Some(&key);
        let profile = self
            .ai
            .profiles
            .get(&key)
            .and_then(|note| self.spoiler_free(Some(note)))
            .or_else(|| self.ai.earlier_profiles.get(&key));

        let summary: Element<'_, Message> = if writing_this {
            let shown = if self.ai.output.is_empty() {
                "Reading the notes…".to_string()
            } else {
                self.ai.output.clone()
            };
            text(shown).size(13).color(theme::TEXT_SLATE_200).into()
        } else {
            let content = match profile {
                Some(note) => note.content.clone(),
                None => self.character_blurb(&character),
            };
            text(content).size(13).color(theme::TEXT_SLATE_200).into()
        };

        let action: Element<'_, Message> = if writing_this {
            small_button("Stop", Some(AiMessage::Cancel))
        } else {
            let label = if profile.is_some() {
                "Update summary"
            } else {
                "Write full summary"
            };
            small_button(
                label,
                (!busy).then(|| AiMessage::WriteProfile(character.name.clone())),
            )
        };

        let mut history = column![label("BY CHAPTER")].spacing(6);
        for (chapter, note) in character.chapters.iter().zip(&character.notes) {
            history = history.push(
                column![
                    text(chapter.clone()).size(11).color(theme::TEXT_SLATE_500),
                    text(note.clone()).size(12).color(theme::TEXT_SLATE_300),
                ]
                .spacing(1),
            );
        }

        let hide = small_button(
            "Not a character",
            Some(AiMessage::IgnoreCharacter(character.name.clone())),
        );
        let mut body = column![summary, row![action, hide].spacing(8)].spacing(10);
        if let Some(error) = &self.ai.error {
            body = body.push(text(error.clone()).size(12).color(theme::ERROR_RED));
        }
        body = body.push(space_y(4.0)).push(history);

        let card = container(
            column![
                row![
                    bold_text(character.name.clone())
                        .size(16)
                        .color(theme::ACCENT_INDIGO_400),
                    space_fill_x(),
                    close_button(AiMessage::CloseCharacter),
                ]
                .align_y(Alignment::Center),
                scrollable(body).height(Length::Shrink),
            ]
            .spacing(10),
        )
        .padding(16)
        .width(if is_mobile {
            Length::Fill
        } else {
            Length::Fixed(420.0)
        })
        .max_height(520.0)
        .style(panel_style);

        Some(
            container(card)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .padding(14)
                .into(),
        )
    }

    fn render_ask_view(&self, busy: bool) -> Element<'_, Message> {
        let input = text_input("Who is…? What happened to…?", &self.ai.question)
            .on_input(|q| Message::Ai(AiMessage::QuestionChanged(q)))
            .on_submit(Message::Ai(AiMessage::Ask))
            .padding(8)
            .size(13);
        let mut col = column![
            row![
                input,
                small_button("Ask", (!busy).then_some(AiMessage::Ask))
            ]
            .spacing(8)
            .align_y(Alignment::Center)
        ]
        .spacing(8);
        if !self.ai.output.is_empty() {
            col = col.push(output_box(&self.ai.output));
        } else {
            col = col.push(muted(
                "Answers use only your chapter summaries, so nothing past this chapter.".into(),
            ));
        }
        col.into()
    }

    /// "12 of 80 chapters summarized" with a catch-up button.
    fn render_coverage(&self, busy: bool) -> Element<'_, Message> {
        let total = self.read_chapters().len();
        let missing = self.chapters_needing_notes().len();
        let mut r = row![muted(format!(
            "{} of {total} chapters read",
            total - missing
        ))]
        .spacing(8)
        .align_y(Alignment::Center);
        if missing > 0 {
            r = r.push(space_fill_x()).push(small_button(
                &format!("Read {missing} now"),
                (!busy).then_some(AiMessage::CatchUp),
            ));
        }
        r.into()
    }

    pub(in crate::app) fn render_ai_settings_card(&self) -> Element<'_, Message> {
        let backend = self.ai.backend;
        let switch = row![
            backend_button(
                Icon::Laptop,
                "On-device",
                backend == AiBackend::Local,
                AiBackend::Local
            ),
            backend_button(
                Icon::Cloud,
                "Cloud",
                backend == AiBackend::Cloud,
                AiBackend::Cloud
            ),
        ]
        .spacing(6);

        let section = match backend {
            AiBackend::Local => self.render_local_settings(),
            AiBackend::Cloud => self.render_cloud_settings(),
        };

        let mut content = column![
            bold_text("Reading assistant")
                .size(17)
                .color(theme::TEXT_SLATE_50),
            muted("Chapter summaries, story recap, characters, Q&A and translation.".into()),
            space_y(8.0),
            switch,
            space_y(8.0),
            section,
        ]
        .spacing(6);
        if let Some(error) = &self.ai.error {
            content = content.push(text(error).size(12).color(theme::ERROR_RED));
        }

        container(content)
            .width(Length::Fill)
            .padding(20)
            .style(theme::card)
            .into()
    }

    fn render_cloud_settings(&self) -> Element<'_, Message> {
        let cloud = &self.ai.cloud;
        let preset = cloud.preset();
        let preset_picker = pick_list(cloud::PRESETS, Some(preset.clone()), |p| {
            Message::Ai(AiMessage::SelectPreset(p))
        })
        .text_size(13)
        .width(Length::Fill);

        let mut col = column![
            muted(
                "Text is sent to the provider you choose: the chapter for summaries, \
                 saved notes for Story, Characters and Ask."
                    .into()
            ),
            label("PROVIDER"),
            preset_picker,
        ]
        .spacing(6);

        if cloud.is_custom() {
            col = col.push(
                text_input("https://your-server/v1", &cloud.custom_base_url)
                    .on_input(|url| Message::Ai(AiMessage::BaseUrlChanged(url)))
                    .padding(8)
                    .size(13),
            );
            col = col.push(muted(
                "Any OpenAI-compatible endpoint, e.g. LM Studio (http://localhost:1234/v1) \
                 or Ollama (http://localhost:11434/v1)."
                    .into(),
            ));
        }

        // API key: never shown once saved.
        col = col.push(label("API KEY"));
        let key_row: Element<'_, Message> = if cloud.api_key.is_some() {
            row![
                row![
                    icon(Icon::Key, 14.0, theme::SUCCESS_GREEN),
                    text("API key saved").size(12).color(theme::TEXT_SLATE_300),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                space_fill_x(),
                small_button("Forget key", Some(AiMessage::ForgetKey)),
            ]
            .align_y(Alignment::Center)
            .into()
        } else {
            let save = (!cloud.key_input.trim().is_empty()).then_some(AiMessage::SaveKey);
            row![
                text_input(
                    if cloud.is_custom() {
                        "Optional for local servers"
                    } else {
                        "Paste your API key"
                    },
                    &cloud.key_input
                )
                .secure(true)
                .on_input(|key| Message::Ai(AiMessage::KeyInputChanged(key)))
                .on_submit(Message::Ai(AiMessage::SaveKey))
                .padding(8)
                .size(13),
                small_button("Save", save),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        };
        col = col.push(key_row);
        if let Some(note) = &cloud.key_note {
            col = col.push(muted(note.clone()));
        } else if !preset.keys_url.is_empty() && cloud.api_key.is_none() {
            col = col.push(muted(format!("Get a key at {}", preset.keys_url)));
        }

        // Model: pick from the provider's list, or type any id.
        col = col.push(label("MODEL"));
        if !cloud.models.is_empty() {
            let selected = cloud.models.iter().find(|m| **m == cloud.model).cloned();
            col = col.push(
                pick_list(cloud.models.as_slice(), selected, |m| {
                    Message::Ai(AiMessage::CloudModelChanged(m))
                })
                .placeholder("Choose a model")
                .text_size(13)
                .width(Length::Fill),
            );
        }
        let fetch_label = if cloud.loading_models {
            "Loading…"
        } else {
            "Fetch models"
        };
        let can_fetch = !cloud.loading_models && !cloud.config().base_url.is_empty();
        col = col.push(
            row![
                text_input("Model id", &cloud.model)
                    .on_input(|m| Message::Ai(AiMessage::CloudModelChanged(m)))
                    .padding(8)
                    .size(13),
                small_button(fetch_label, can_fetch.then_some(AiMessage::FetchModels)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );

        // Speech model for cloud read-aloud (TTS → Cloud).
        col = col.push(label("SPEECH MODEL (READ-ALOUD)"));
        let speech: Vec<String> = speech_models(&cloud.models).cloned().collect();
        if !speech.is_empty() {
            let selected = speech.iter().find(|m| **m == cloud.speech_model).cloned();
            col = col.push(
                pick_list(speech, selected, |m| {
                    Message::Ai(AiMessage::SpeechModelChanged(m))
                })
                .placeholder("Choose a speech model")
                .text_size(13)
                .width(Length::Fill),
            );
        }
        col = col.push(
            text_input("Speech model id, e.g. tts-1", &cloud.speech_model)
                .on_input(|m| Message::Ai(AiMessage::SpeechModelChanged(m)))
                .padding(8)
                .size(13),
        );
        col = col.push(muted(
            "Used when TTS is set to Cloud. Leave empty if your provider has no speech API.".into(),
        ));

        let test_label = if cloud.testing {
            "Testing…"
        } else {
            "Test connection"
        };
        col = col.push(
            row![small_button(
                test_label,
                (!cloud.testing).then_some(AiMessage::TestCloud)
            )]
            .spacing(8),
        );
        match &cloud.test_result {
            Some(Ok(reply)) => {
                col = col.push(
                    text(format!("✓ Connected. The model replied: {reply}"))
                        .size(12)
                        .color(theme::SUCCESS_GREEN),
                )
            }
            Some(Err(e)) => col = col.push(text(e.clone()).size(12).color(theme::ERROR_RED)),
            None => {}
        }
        col.into()
    }

    fn render_local_settings(&self) -> Element<'_, Message> {
        if !ai::local::AVAILABLE {
            return column![
                muted("This build has no on-device assistant.".into()),
                muted(
                    "Choose Cloud above, or build the app with the `local-ai` feature \
                     to run a model on this device."
                        .into()
                ),
            ]
            .spacing(6)
            .into();
        }
        let model = self.ai.model();
        let picker = pick_list(ai::MODELS, Some(model.clone()), |m| {
            Message::Ai(AiMessage::SelectModel(m))
        })
        .text_size(13)
        .width(Length::Fill);

        let status: Element<'_, Message> = if let Some((done, total)) = self.ai.download {
            download_progress(self.ai.downloading.unwrap_or(model), done, total)
        } else if ai::is_model_downloaded(model) {
            let state = match &self.ai.engine {
                Some(engine) => format!("Downloaded · running on {}", engine.acceleration()),
                None if self.ai.loading_engine => "Downloaded · loading…".into(),
                None => "Downloaded · loads when first used".into(),
            };
            muted(state)
        } else {
            row![
                muted("Not downloaded".into()),
                space_fill_x(),
                small_button("Download", Some(AiMessage::Download)),
            ]
            .align_y(Alignment::Center)
            .into()
        };

        let gpu_supported = ai::local::gpu_supported();
        let gpu_toggle = toggler(self.ai.use_gpu && gpu_supported)
            .label(if cfg!(target_os = "macos") {
                "Use GPU (Metal)"
            } else {
                "Use GPU (Vulkan)"
            })
            .text_size(13)
            .on_toggle_maybe(gpu_supported.then_some(|on| Message::Ai(AiMessage::SetGpu(on))));
        let gpu_note = if gpu_supported {
            "Picks the fastest mode for your GPU and falls back to CPU if it can't be used."
        } else if cfg!(target_os = "android") {
            "Runs on the phone's CPU; smaller models answer faster."
        } else if cfg!(target_os = "macos") {
            "This build is CPU-only."
        } else {
            "This build is CPU-only. Build with `--features vulkan` to enable GPU."
        };

        let mut settings = column![
            muted("Runs entirely on this device; nothing leaves it.".into()),
            label("MODEL"),
            picker,
            muted(model.description.into()),
            status,
            space_y(8.0),
        ]
        .spacing(6);
        // Phones have no GPU option to offer, so only the note.
        if gpu_supported || !cfg!(target_os = "android") {
            settings = settings.push(gpu_toggle);
        }
        settings.push(muted(gpu_note.into())).into()
    }
}

// ----------------------------------------------------------------------
// Small view helpers
// ----------------------------------------------------------------------

fn panel_style(_: &iced::Theme) -> container::Style {
    container::Style {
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
    }
}

fn muted<'a>(content: String) -> Element<'a, Message> {
    text(content).size(12).color(theme::TEXT_SLATE_400).into()
}

fn label(content: &str) -> Element<'_, Message> {
    text(content)
        .size(10)
        .color(theme::TEXT_SLATE_400)
        .font(iced::Font {
            weight: iced::font::Weight::Bold,
            ..Default::default()
        })
        .into()
}

fn output_box(content: &str) -> Element<'_, Message> {
    container(
        scrollable(text(content).size(13).color(theme::TEXT_SLATE_200)).height(Length::Shrink),
    )
    .padding(10)
    .width(Length::Fill)
    .max_height(380.0)
    .style(|_| container::Style {
        background: Some(iced::Background::Color(theme::BG_SLATE_900)),
        border: iced::Border {
            radius: 8.0.into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .into()
}

fn character_line<'a>(name: &str, note: &str) -> Element<'a, Message> {
    column![
        button(
            bold_text(name.to_string())
                .size(13)
                .color(theme::ACCENT_INDIGO_400)
        )
        .padding(0)
        .style(|_, _| button::Style::default())
        .on_press(Message::Ai(AiMessage::OpenCharacter(name.to_string()))),
        text(note.to_string()).size(12).color(theme::TEXT_SLATE_300),
    ]
    .spacing(2)
    .into()
}

fn download_progress<'a>(model: &ModelInfo, done: u64, total: u64) -> Element<'a, Message> {
    let gb = |bytes: u64| bytes as f64 / 1e9;
    column![
        muted(format!(
            "Downloading {}… {:.2} / {:.2} GB",
            model.name,
            gb(done),
            gb(total)
        )),
        row![
            progress_bar(0.0..=total.max(1) as f32, done as f32).girth(6),
            small_button("Cancel", Some(AiMessage::CancelDownload)),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    ]
    .spacing(6)
    .into()
}

fn backend_button<'a>(
    which: Icon,
    content: &'a str,
    selected: bool,
    backend: AiBackend,
) -> Element<'a, Message> {
    let color = if selected {
        theme::TEXT_SLATE_50
    } else {
        theme::TEXT_SLATE_400
    };
    button(icon_label(which, content, 13, color))
        .on_press(Message::Ai(AiMessage::SetBackend(backend)))
        .padding([7, 14])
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

/// The × that closes a panel or card.
fn close_button<'a>(on_press: AiMessage) -> Element<'a, Message> {
    button(icon(Icon::Close, 15.0, theme::TEXT_SLATE_400))
        .on_press(Message::Ai(on_press))
        .padding(6)
        .style(theme::ghost_button)
        .into()
}

fn small_button<'a>(content: &str, on_press: Option<AiMessage>) -> Element<'a, Message> {
    let enabled = on_press.is_some();
    button(text(content.to_string()).size(12).color(if enabled {
        theme::TEXT_SLATE_200
    } else {
        theme::TEXT_SLATE_500
    }))
    .on_press_maybe(on_press.map(Message::Ai))
    .padding([5, 10])
    .style(|_, status| button::Style {
        background: Some(iced::Background::Color(
            if status == button::Status::Hovered {
                theme::BG_SLATE_700
            } else {
                theme::BG_SLATE_800
            },
        )),
        border: iced::Border {
            color: theme::BORDER_SLATE_700,
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    })
    .into()
}

fn primary_button<'a>(content: String, on_press: Option<AiMessage>) -> Element<'a, Message> {
    button(bold_text(content).size(13).color(theme::TEXT_SLATE_50))
        .on_press_maybe(on_press.map(Message::Ai))
        .padding([8, 14])
        .style(|_, status| button::Style {
            background: Some(iced::Background::Color(match status {
                button::Status::Hovered => theme::ACCENT_INDIGO_500,
                button::Status::Disabled => theme::BG_SLATE_700,
                _ => theme::ACCENT_INDIGO_600,
            })),
            border: iced::Border {
                radius: 8.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}
