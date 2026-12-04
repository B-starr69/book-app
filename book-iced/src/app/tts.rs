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
/// JSON map of language code → offline voice id.
pub(super) const SETTING_TTS_VOICES_BY_LANGUAGE: &str = "tts_voices_by_language";

fn provider_setting(provider: crate::tts_manager::TtsProvider) -> &'static str {
    match provider {
        crate::tts_manager::TtsProvider::OnDevice => "on_device",
        crate::tts_manager::TtsProvider::Cloud => "cloud",
    }
}

/// Enough of a chapter to tell its language.
fn sample_text(blocks: &[crate::html_parser::ReaderBlock]) -> String {
    let mut sample = String::new();
    for block in blocks {
        sample.push_str(&tts_block_text(block));
        sample.push(' ');
        if sample.len() > 2000 {
            break;
        }
    }
    sample
}

impl MyApp {
    /// The audio player, started on first use.
    pub(super) fn tts(&mut self) -> crate::tts_manager::TtsManager {
        self.tts_manager
            .get_or_insert_with(crate::tts_manager::TtsManager::new)
            .clone()
    }

    /// Re-reads the voice list (after installing or removing a pack) and keeps
    /// the current voice if it's still there.
    pub(super) fn refresh_tts_voices(&mut self) {
        self.tts_voices = crate::tts_manager::voices_for_provider(self.tts_provider);
        let current = self.selected_tts_voice.id.clone();
        self.select_voice_by_id(&current);
    }

    /// Selects `id` if offered, otherwise falls back to the first voice.
    fn select_voice_by_id(&mut self, id: &str) {
        if let Some(v) = self
            .tts_voices
            .iter()
            .find(|v| v.id == id)
            .or_else(|| self.tts_voices.first())
        {
            self.selected_tts_voice = v.clone();
        }
    }

    /// Switches provider and voice list.
    pub(super) fn apply_tts_provider(&mut self, provider: crate::tts_manager::TtsProvider) {
        self.tts_provider = provider;
        self.refresh_tts_voices();
    }

    /// Restores saved voice settings.
    pub(super) fn apply_saved_tts(
        &mut self,
        provider: Option<&str>,
        voice: Option<String>,
        speed: Option<f32>,
        voices_by_language: Option<String>,
    ) {
        use crate::tts_manager::TtsProvider;
        if let Some(map) = voices_by_language.and_then(|json| serde_json::from_str(&json).ok()) {
            self.tts_voices_by_language = map;
        }
        match provider {
            Some("cloud") => self.apply_tts_provider(TtsProvider::Cloud),
            Some("on_device") => self.apply_tts_provider(TtsProvider::OnDevice),
            _ => {}
        }
        if let Some(id) = voice {
            self.select_voice_by_id(&id);
        }
        if let Some(speed) = speed.filter(|s| (0.25..=4.0).contains(s)) {
            self.selected_tts_speed = speed;
        }
    }

    /// Picks the voice for the open chapter's language: the one last chosen for
    /// that language, else any installed voice speaking it.
    fn match_voice_to_chapter(&mut self) {
        let Some((_, blocks)) = &self.active_chapter else {
            return;
        };
        // When a translation is shown, read-aloud speaks it, so match its language.
        let sample = if self.showing_translation() {
            (0..blocks.len().min(40))
                .map(|i| self.spoken_block_text(i))
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            sample_text(blocks)
        };
        let language = book_core::tts::detect_language(&sample).map(str::to_string);
        self.tts_chapter_language = language.clone();
        if self.tts_provider != crate::tts_manager::TtsProvider::OnDevice {
            return;
        }
        let Some(language) = language else {
            return;
        };
        if self.selected_tts_voice.language.as_deref() == Some(language.as_str()) {
            return;
        }
        let remembered = self.tts_voices_by_language.get(&language);
        if let Some(voice) = self
            .tts_voices
            .iter()
            .find(|v| Some(&v.id) == remembered)
            .or_else(|| {
                self.tts_voices
                    .iter()
                    .find(|v| v.language.as_deref() == Some(language.as_str()))
            })
        {
            self.selected_tts_voice = voice.clone();
        }
    }

    fn save_voice_choice(&mut self) -> Task<Message> {
        let voice = &self.selected_tts_voice;
        let mut tasks = vec![self.save_setting(SETTING_TTS_VOICE, voice.id.clone())];
        if let Some(language) = voice.language.clone() {
            self.tts_voices_by_language
                .insert(language, voice.id.clone());
            if let Ok(json) = serde_json::to_string(&self.tts_voices_by_language) {
                tasks.push(self.save_setting(SETTING_TTS_VOICES_BY_LANGUAGE, json));
            }
        }
        Task::batch(tasks)
    }

    pub(super) fn update_tts(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SelectTtsProvider(provider) => {
                self.apply_tts_provider(provider);
                Task::batch([
                    self.save_setting(SETTING_TTS_PROVIDER, provider_setting(provider).to_string()),
                    self.save_voice_choice(),
                ])
            }
            Message::SelectTtsVoice(voice) => {
                self.selected_tts_voice = voice;
                self.save_voice_choice()
            }
            Message::SelectTtsSpeed(speed) => {
                self.selected_tts_speed = speed;
                self.save_setting(SETTING_TTS_SPEED, speed.to_string())
            }
            Message::TestTtsVoice => {
                let test_phrase = crate::tts_manager::sample_sentence(
                    self.selected_tts_voice.language.as_deref(),
                );
                let manager = self.tts();
                let voice_id = self.selected_tts_voice.id.clone();
                let speed = self.selected_tts_speed;
                let provider = self.tts_provider;
                let cloud = self.ai.cloud.speech_config();
                Task::perform(
                    async move {
                        let audio = manager
                            .synthesize(
                                provider,
                                test_phrase.to_string(),
                                voice_id,
                                speed,
                                cloud.as_ref(),
                            )
                            .await
                            .map_err(|e| format!("Couldn't play the voice: {e:#}"))?;
                        // A preview doesn't need to know when playback ends.
                        drop(manager.play(audio));
                        Ok(())
                    },
                    |result| Message::Voices(super::voices::VoiceMessage::Status(result.err())),
                )
            }
            Message::ToggleTtsPanel => {
                self.show_tts_panel = !self.show_tts_panel;
                if self.show_tts_panel {
                    self.show_reader_settings = false;
                    self.ai.show_panel = false;
                    self.translation.show_panel = false;
                    self.refresh_tts_voices();
                    self.match_voice_to_chapter();
                }
                Task::none()
            }
            Message::CloseTtsPanel => {
                self.show_tts_panel = false;
                Task::none()
            }
            Message::StartTts => {
                self.tts();
                self.match_voice_to_chapter();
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

                let text = self.spoken_block_text(idx);
                if text.is_empty() {
                    return Task::done(Message::SpeakNextBlock(generation, idx + 1));
                }

                let total_blocks = blocks.len();
                let next = (idx + 1..total_blocks)
                    .map(|i| (i, self.spoken_block_text(i)))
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
