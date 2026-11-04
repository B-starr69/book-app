use iced::Task;

use super::{Message, MyApp, TtsState};

/// Voice settings a clip was synthesized with.
#[derive(Debug, Clone, PartialEq)]
pub struct TtsRequest {
    pub provider: crate::tts_manager::TtsProvider,
    pub voice: String,
    pub speed: f32,
    /// Speech endpoint for `TtsProvider::Cloud`.
    pub cloud: Option<book_core::ai::cloud::CloudConfig>,
}

#[derive(Debug, Clone)]
pub struct TtsPrefetch {
    pub generation: usize,
    pub block: usize,
    pub request: TtsRequest,
    pub audio: crate::tts_manager::TtsAudio,
}

pub(super) fn tts_block_text(block: &crate::html_parser::ReaderBlock) -> String {
    use crate::html_parser::{ReaderBlock, ReaderSpan};
    match block {
        ReaderBlock::Paragraph(spans) => spans
            .iter()
            .map(|span| match span {
                ReaderSpan::Text(t)
                | ReaderSpan::Bold(t)
                | ReaderSpan::Italic(t)
                | ReaderSpan::BoldItalic(t) => t.as_str(),
            })
            .collect::<String>()
            .trim()
            .to_string(),
        ReaderBlock::Heading(text, _) => text.trim().to_string(),
        ReaderBlock::Image(_) => String::new(),
    }
}

pub(super) const SETTING_TTS_PROVIDER: &str = "tts_provider";
pub(super) const SETTING_TTS_VOICE: &str = "tts_voice";
pub(super) const SETTING_TTS_SPEED: &str = "tts_speed";

fn provider_setting(provider: crate::tts_manager::TtsProvider) -> &'static str {
    match provider {
        crate::tts_manager::TtsProvider::OnDevice => "on_device",
        crate::tts_manager::TtsProvider::Cloud => "cloud",
    }
}

impl MyApp {
    /// Switches provider and voice list, selecting that provider's first voice.
    pub(super) fn apply_tts_provider(&mut self, provider: crate::tts_manager::TtsProvider) {
        self.tts_provider = provider;
        if let Some(manager) = &self.tts_manager {
            self.tts_voices = manager.voices_for_provider(provider);
            if let Some(v) = self.tts_voices.first() {
                self.selected_tts_voice = v.clone();
            }
        } else {
            self.tts_voices = match provider {
                crate::tts_manager::TtsProvider::Cloud => crate::tts_manager::cloud_voice_options(),
                crate::tts_manager::TtsProvider::OnDevice => vec![
                    crate::tts_manager::TtsVoiceOption {
                        id: "af_heart".to_string(),
                        name: "❤️ Heart (US Female - Best)".to_string(),
                    },
                    crate::tts_manager::TtsVoiceOption {
                        id: "am_michael".to_string(),
                        name: "⭐ Michael (US Male - Best)".to_string(),
                    },
                ],
            };
            if let Some(v) = self.tts_voices.first() {
                self.selected_tts_voice = v.clone();
            }
        }
    }

    /// Restores saved voice settings; the engine itself still loads on first use.
    pub(super) fn apply_saved_tts(
        &mut self,
        provider: Option<&str>,
        voice: Option<String>,
        speed: Option<f32>,
    ) {
        use crate::tts_manager::{TtsProvider, TtsVoiceOption};
        match provider {
            Some("cloud") => self.apply_tts_provider(TtsProvider::Cloud),
            Some("on_device") => self.apply_tts_provider(TtsProvider::OnDevice),
            _ => {}
        }
        if let Some(id) = voice {
            self.selected_tts_voice = self
                .tts_voices
                .iter()
                .find(|v| v.id == id)
                .cloned()
                // Named properly once the engine has loaded its full voice list.
                .unwrap_or(TtsVoiceOption {
                    name: id.clone(),
                    id,
                });
        }
        if let Some(speed) = speed.filter(|s| (0.25..=4.0).contains(s)) {
            self.selected_tts_speed = speed;
        }
    }

    pub(super) fn update_tts(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::InitTts => {
                if self.tts_manager.is_some() {
                    return Task::none();
                }
                self.is_tts_loading = true;
                let provider = self.tts_provider;
                Task::perform(
                    async move {
                        match crate::tts_manager::TtsManager::new().await {
                            Ok(manager) => {
                                let voices = manager.voices_for_provider(provider);
                                Ok((manager, voices))
                            }
                            Err(e) => Err(e.to_string()),
                        }
                    },
                    Message::TtsInitialized,
                )
            }
            Message::TtsInitialized(res) => {
                self.is_tts_loading = false;
                match res {
                    Ok((manager, voices)) => {
                        // The voice chosen earlier, if this engine still offers it.
                        if let Some(v) = voices
                            .iter()
                            .find(|v| v.id == self.selected_tts_voice.id)
                            .or_else(|| {
                                voices
                                    .iter()
                                    .find(|v| v.id == "af_heart" || v.id == "alloy")
                            })
                            .or_else(|| voices.first())
                        {
                            self.selected_tts_voice = v.clone();
                        }
                        self.tts_voices = voices;
                        self.tts_manager = Some(manager);
                    }
                    Err(e) => {
                        eprintln!("Failed to init TTS: {}", e);
                    }
                }
                Task::none()
            }
            Message::SelectTtsProvider(provider) => {
                self.apply_tts_provider(provider);
                Task::batch([
                    self.save_setting(SETTING_TTS_PROVIDER, provider_setting(provider).to_string()),
                    self.save_setting(SETTING_TTS_VOICE, self.selected_tts_voice.id.clone()),
                ])
            }
            Message::SelectTtsVoice(voice) => {
                self.selected_tts_voice = voice;
                self.save_setting(SETTING_TTS_VOICE, self.selected_tts_voice.id.clone())
            }
            Message::SelectTtsSpeed(speed) => {
                self.selected_tts_speed = speed;
                self.save_setting(SETTING_TTS_SPEED, speed.to_string())
            }
            Message::TestTtsVoice => {
                let test_phrase = "Linley took a deep breath--his journey had just begun. Ah! Tsk, no way was he giving up!";
                if let Some(manager) = self.tts_manager.clone() {
                    let voice_id = self.selected_tts_voice.id.clone();
                    let speed = self.selected_tts_speed;
                    let provider = self.tts_provider;
                    let cloud = self.ai.cloud.speech_config();

                    return Task::perform(
                        async move {
                            match manager
                                .synthesize(
                                    provider,
                                    test_phrase.to_string(),
                                    voice_id,
                                    speed,
                                    cloud.as_ref(),
                                )
                                .await
                            {
                                Ok(audio) => {
                                    // A preview doesn't need to know when playback ends.
                                    drop(manager.play(audio));
                                }
                                Err(e) => eprintln!("TTS preview error: {}", e),
                            }
                        },
                        |_| Message::DatabaseUpdated,
                    );
                }
                Task::none()
            }
            Message::ToggleTtsPanel => {
                self.show_tts_panel = !self.show_tts_panel;
                if self.show_tts_panel {
                    self.ai.show_panel = false;
                }
                if self.show_tts_panel && self.tts_manager.is_none() && !self.is_tts_loading {
                    return Task::done(Message::InitTts);
                }
                Task::none()
            }
            Message::CloseTtsPanel => {
                self.show_tts_panel = false;
                Task::none()
            }
            Message::StartTts => {
                if self.tts_manager.is_none() {
                    if !self.is_tts_loading {
                        return Task::done(Message::InitTts);
                    }
                    return Task::none();
                }
                let total_blocks = self
                    .active_chapter
                    .as_ref()
                    .map(|(_, b)| b.len())
                    .unwrap_or(0);
                if total_blocks == 0 {
                    return Task::none();
                }
                let start_idx = self
                    .active_tts_block
                    .unwrap_or(0)
                    .min(total_blocks.saturating_sub(1));
                self.tts_generation = self.tts_generation.wrapping_add(1);
                let generation = self.tts_generation;
                self.tts_state = TtsState::Playing {
                    block_index: start_idx,
                    total_blocks,
                };
                self.active_tts_block = Some(start_idx);
                Task::done(Message::SpeakNextBlock(generation, start_idx))
            }
            Message::PauseTts => {
                if let Some(manager) = &self.tts_manager {
                    manager.pause();
                }
                if let TtsState::Playing {
                    block_index,
                    total_blocks,
                } = self.tts_state
                {
                    self.tts_state = TtsState::Paused {
                        block_index,
                        total_blocks,
                    };
                }
                Task::none()
            }
            Message::ResumeTts => {
                if let Some(manager) = &self.tts_manager {
                    manager.resume();
                }
                if let TtsState::Paused {
                    block_index,
                    total_blocks,
                } = self.tts_state
                {
                    self.tts_state = TtsState::Playing {
                        block_index,
                        total_blocks,
                    };
                }
                Task::none()
            }
            Message::StopTts => {
                if let Some(manager) = &self.tts_manager {
                    manager.stop();
                }
                self.tts_generation = self.tts_generation.wrapping_add(1);
                self.tts_state = TtsState::Stopped;
                Task::none()
            }
            Message::TtsGoBack => {
                let total_blocks = self
                    .active_chapter
                    .as_ref()
                    .map(|(_, b)| b.len())
                    .unwrap_or(0);
                if total_blocks == 0 {
                    return Task::none();
                }
                let current_idx = match self.tts_state {
                    TtsState::Playing { block_index, .. }
                    | TtsState::Paused { block_index, .. } => block_index,
                    TtsState::Stopped => self.active_tts_block.unwrap_or(0),
                };
                let new_idx = current_idx.saturating_sub(1);
                self.active_tts_block = Some(new_idx);

                if let Some(manager) = &self.tts_manager {
                    manager.stop();
                }
                self.tts_generation = self.tts_generation.wrapping_add(1);
                let generation = self.tts_generation;

                match self.tts_state {
                    TtsState::Playing { .. } => {
                        self.tts_state = TtsState::Playing {
                            block_index: new_idx,
                            total_blocks,
                        };
                        Task::done(Message::SpeakNextBlock(generation, new_idx))
                    }
                    TtsState::Paused { .. } => {
                        // Queue the new block paused, so Resume picks up from it.
                        if let Some(manager) = &self.tts_manager {
                            manager.pause();
                        }
                        self.tts_state = TtsState::Paused {
                            block_index: new_idx,
                            total_blocks,
                        };
                        Task::done(Message::SpeakNextBlock(generation, new_idx))
                    }
                    TtsState::Stopped => Task::none(),
                }
            }
            Message::TtsGoForward => {
                let total_blocks = self
                    .active_chapter
                    .as_ref()
                    .map(|(_, b)| b.len())
                    .unwrap_or(0);
                if total_blocks == 0 {
                    return Task::none();
                }
                let current_idx = match self.tts_state {
                    TtsState::Playing { block_index, .. }
                    | TtsState::Paused { block_index, .. } => block_index,
                    TtsState::Stopped => self.active_tts_block.unwrap_or(0),
                };
                let new_idx = if current_idx + 1 < total_blocks {
                    current_idx + 1
                } else {
                    current_idx
                };
                self.active_tts_block = Some(new_idx);

                if let Some(manager) = &self.tts_manager {
                    manager.stop();
                }
                self.tts_generation = self.tts_generation.wrapping_add(1);
                let generation = self.tts_generation;

                match self.tts_state {
                    TtsState::Playing { .. } => {
                        self.tts_state = TtsState::Playing {
                            block_index: new_idx,
                            total_blocks,
                        };
                        Task::done(Message::SpeakNextBlock(generation, new_idx))
                    }
                    TtsState::Paused { .. } => {
                        // Queue the new block paused, so Resume picks up from it.
                        if let Some(manager) = &self.tts_manager {
                            manager.pause();
                        }
                        self.tts_state = TtsState::Paused {
                            block_index: new_idx,
                            total_blocks,
                        };
                        Task::done(Message::SpeakNextBlock(generation, new_idx))
                    }
                    TtsState::Stopped => Task::none(),
                }
            }
            Message::SpeakNextBlock(generation, idx) => {
                if generation != self.tts_generation || self.tts_state == TtsState::Stopped {
                    return Task::none();
                }
                let blocks = match &self.active_chapter {
                    Some((_, b)) => b,
                    None => {
                        self.tts_state = TtsState::Stopped;
                        self.active_tts_block = None;
                        return Task::none();
                    }
                };

                if idx >= blocks.len() {
                    self.tts_state = TtsState::Stopped;
                    self.active_tts_block = None;
                    return Task::none();
                }

                let text = tts_block_text(&blocks[idx]);
                if text.is_empty() {
                    return Task::done(Message::SpeakNextBlock(generation, idx + 1));
                }

                let total_blocks = blocks.len();
                let next = (idx + 1..total_blocks)
                    .map(|i| (i, tts_block_text(&blocks[i])))
                    .find(|(_, t)| !t.is_empty());

                self.active_tts_block = Some(idx);
                // The player holds the clip while paused, so keep the paused state.
                self.tts_state = if matches!(self.tts_state, TtsState::Paused { .. }) {
                    TtsState::Paused {
                        block_index: idx,
                        total_blocks,
                    }
                } else {
                    TtsState::Playing {
                        block_index: idx,
                        total_blocks,
                    }
                };

                let manager = match self.tts_manager.clone() {
                    Some(m) => m,
                    None => return Task::none(),
                };
                let request = TtsRequest {
                    provider: self.tts_provider,
                    voice: self.selected_tts_voice.id.clone(),
                    speed: self.selected_tts_speed,
                    cloud: self.ai.cloud.speech_config(),
                };
                // Reuse the prefetched audio only if it was made for this exact block and voice.
                let prefetched = self
                    .tts_prefetch
                    .take()
                    .filter(|p| {
                        p.generation == generation && p.block == idx && p.request == request
                    })
                    .map(|p| p.audio);

                Task::perform(
                    async move {
                        let audio = match prefetched {
                            Some(audio) => Ok(audio),
                            None => {
                                manager
                                    .synthesize(
                                        request.provider,
                                        text,
                                        request.voice.clone(),
                                        request.speed,
                                        request.cloud.as_ref(),
                                    )
                                    .await
                            }
                        };
                        let audio = match audio {
                            Ok(audio) => audio,
                            Err(e) => {
                                eprintln!("TTS synthesis error: {}", e);
                                tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                                return Message::TtsBlockFinished {
                                    generation,
                                    block: idx,
                                    completed: true,
                                    prefetch: None,
                                };
                            }
                        };

                        let finished = manager.play(audio);

                        // Synthesize the next block while this one plays, so there's no gap.
                        let prefetch_job = next.map(|(next_idx, next_text)| {
                            let manager = manager.clone();
                            let request = request.clone();
                            tokio::spawn(async move {
                                let audio = manager
                                    .synthesize(
                                        request.provider,
                                        next_text,
                                        request.voice.clone(),
                                        request.speed,
                                        request.cloud.as_ref(),
                                    )
                                    .await
                                    .ok()?;
                                Some(TtsPrefetch {
                                    generation,
                                    block: next_idx,
                                    request,
                                    audio,
                                })
                            })
                        });

                        let completed = finished.await.is_ok();
                        let prefetch = match prefetch_job {
                            Some(job) if completed => job.await.ok().flatten(),
                            Some(job) => {
                                job.abort();
                                None
                            }
                            None => None,
                        };
                        Message::TtsBlockFinished {
                            generation,
                            block: idx,
                            completed,
                            prefetch,
                        }
                    },
                    |msg| msg,
                )
            }
            Message::TtsBlockFinished {
                generation,
                block,
                completed,
                prefetch,
            } => {
                // A clip that was cut short (stop, skip, chapter change) must not advance playback.
                if generation != self.tts_generation || !completed {
                    return Task::none();
                }
                self.tts_prefetch = prefetch;
                Task::done(Message::SpeakNextBlock(generation, block + 1))
            }
            _ => Task::none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tts_block_text;
    use crate::html_parser::{ReaderBlock, ReaderSpan};

    #[test]
    fn joins_styled_spans_and_trims() {
        let block = ReaderBlock::Paragraph(vec![
            ReaderSpan::Text("  He said ".into()),
            ReaderSpan::Bold("no".into()),
            ReaderSpan::Italic(", twice.  ".into()),
        ]);
        assert_eq!(tts_block_text(&block), "He said no, twice.");
    }

    #[test]
    fn images_have_no_text() {
        assert_eq!(tts_block_text(&ReaderBlock::Image("x.png".into())), "");
        assert_eq!(
            tts_block_text(&ReaderBlock::Heading(" Chapter 1 ".into(), 1)),
            "Chapter 1"
        );
    }
}
