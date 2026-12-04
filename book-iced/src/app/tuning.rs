//! How the assistant translates: a preset for small or large models, the values it sets that
//! the reader may change (how much text one request carries, how much story context goes with
//! it, learning new terms, checking each paragraph), and the reader's own instructions, which
//! are added to every translation prompt.

use book_core::translate::BatchSize;
use iced::widget::{column, row, text, text_editor, toggler};
use iced::{Alignment, Element, Task};
use serde::{Deserialize, Serialize};

use crate::helpers::{bold_text, space_fill_x};
use crate::theme;

use super::ai::AiBackend;
use super::listing::{primary_button, secondary_button};
use super::translation::{TranslationMessage, choice_button};
use super::{Message, MyApp};

pub(super) const SETTING_TUNING: &str = "translation.tuning";
pub(super) const SETTING_INSTRUCTIONS: &str = "translation.instructions";
/// Followed by the book's source and id.
const BOOK_INSTRUCTIONS_PREFIX: &str = "translation.book_instructions:";

/// Which kind of model the values are for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    /// Small for the on-device assistant, large for a cloud one.
    #[default]
    Auto,
    Small,
    Large,
    /// The largest models, which do best with a whole chapter at once.
    #[serde(rename = "very_large")]
    VeryLarge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Amount {
    Low,
    Medium,
    High,
    /// The whole chapter in one request, or all the story context there is.
    All,
}

/// The reader's choices, as saved. A value left `None` follows the preset.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Tuning {
    pub preset: Preset,
    pub batch: Option<Amount>,
    pub context: Option<Amount>,
    pub learn_terms: Option<bool>,
    pub checks: Option<bool>,
}

/// What a translation job uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resolved {
    pub size: BatchSize,
    /// Whether the assistant adds the chapter's world terms to the glossary. Small models add
    /// many wrong ones, so the small preset leaves it to the reader.
    pub learn_terms: bool,
    /// Whether each paragraph is checked and asked again when it fails.
    pub checks: bool,
}

impl Tuning {
    pub fn is_small(&self, backend: AiBackend) -> bool {
        match self.preset {
            Preset::Auto => backend == AiBackend::Local,
            Preset::Small => true,
            Preset::Large | Preset::VeryLarge => false,
        }
    }

    fn amounts(&self, backend: AiBackend) -> (Amount, Amount) {
        let usual = if self.preset == Preset::VeryLarge {
            Amount::All
        } else if self.is_small(backend) {
            Amount::Low
        } else {
            Amount::High
        };
        (self.batch.unwrap_or(usual), self.context.unwrap_or(usual))
    }

    pub fn resolve(&self, backend: AiBackend) -> Resolved {
        let (batch, context) = self.amounts(backend);
        let pick =
            |amount, low: BatchSize, high: BatchSize, pick: fn(BatchSize) -> usize| match amount {
                Amount::Low => pick(low),
                Amount::Medium => (pick(low) + pick(high)) / 2,
                Amount::High => pick(high),
                Amount::All => pick(BatchSize::WHOLE),
            };
        let (small, large) = (BatchSize::LOCAL, BatchSize::CLOUD);
        Resolved {
            size: BatchSize {
                chars: pick(batch, small, large, |s| s.chars),
                context_chars: pick(context, small, large, |s| s.context_chars),
            },
            learn_terms: self.learn_terms.unwrap_or(!self.is_small(backend)),
            checks: self.checks.unwrap_or(true),
        }
    }

    fn is_changed(&self) -> bool {
        self.batch.is_some()
            || self.context.is_some()
            || self.learn_terms.is_some()
            || self.checks.is_some()
    }

    /// Reads the saved JSON; anything unreadable gives the defaults.
    pub fn from_setting(json: &str) -> Self {
        serde_json::from_str(json).unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub enum TuneMessage {
    ToggleShown,
    SetPreset(Preset),
    SetBatch(Amount),
    SetContext(Amount),
    SetLearnTerms(bool),
    SetChecks(bool),
    /// Back to the preset's values.
    Reset,
    EditInstructions(text_editor::Action),
    SaveInstructions,
    EditBookInstructions(text_editor::Action),
    SaveBookInstructions,
}

impl MyApp {
    pub(super) fn update_tuning(&mut self, message: TuneMessage) -> Task<Message> {
        let state = &mut self.translation;
        let tuning = &mut state.tuning;
        match message {
            TuneMessage::ToggleShown => {
                state.show_tuning = !state.show_tuning;
                return Task::none();
            }
            TuneMessage::SetPreset(preset) => {
                *tuning = Tuning {
                    preset,
                    ..Tuning::default()
                }
            }
            TuneMessage::SetBatch(amount) => tuning.batch = Some(amount),
            TuneMessage::SetContext(amount) => tuning.context = Some(amount),
            TuneMessage::SetLearnTerms(on) => tuning.learn_terms = Some(on),
            TuneMessage::SetChecks(on) => tuning.checks = Some(on),
            TuneMessage::Reset => {
                *tuning = Tuning {
                    preset: tuning.preset,
                    ..Tuning::default()
                }
            }
            TuneMessage::EditInstructions(action) => {
                state.instructions.perform(action);
                return Task::none();
            }
            TuneMessage::SaveInstructions => {
                let text = state.instructions.text().trim().to_string();
                state.instructions_saved = text.clone();
                return self.save_setting(SETTING_INSTRUCTIONS, text);
            }
            TuneMessage::EditBookInstructions(action) => {
                state.book_instructions.perform(action);
                return Task::none();
            }
            TuneMessage::SaveBookInstructions => {
                let Some(key) = state.book_instructions_key.clone() else {
                    return Task::none();
                };
                let text = state.book_instructions.text().trim().to_string();
                state.book_instructions_saved = text.clone();
                return self.save_setting(key, text);
            }
        }
        let json = serde_json::to_string(&*tuning).unwrap_or_default();
        self.save_setting(SETTING_TUNING, json)
    }

    /// The reader's instructions as last saved, which translations use: those for every book,
    /// then the open book's own, which come later so they win where the two disagree.
    pub(super) fn translation_instructions(&self) -> String {
        let state = &self.translation;
        let book = match &state.book_instructions_key {
            Some(key) if self.book_instructions_key().as_ref() == Some(key) => {
                state.book_instructions_saved.as_str()
            }
            _ => "",
        };
        combined_instructions(&state.instructions_saved, book)
    }

    /// The setting the open book's instructions are saved under.
    pub(super) fn book_instructions_key(&self) -> Option<String> {
        let book = self.viewed_book.as_ref()?;
        Some(format!(
            "{BOOK_INSTRUCTIONS_PREFIX}{}\t{}",
            book.source_id(),
            book.id()
        ))
    }

    /// Reads the open book's instructions, unless they're the ones already shown.
    pub(super) fn load_book_instructions(&mut self) -> Task<Message> {
        let Some(key) = self.book_instructions_key() else {
            return Task::none();
        };
        if self.translation.book_instructions_key.as_ref() == Some(&key) {
            return Task::none();
        }
        // Until they arrive, nothing of another book's shows or goes into a prompt.
        self.translation.book_instructions = text_editor::Content::new();
        self.translation.book_instructions_saved.clear();
        self.translation.book_instructions_key = None;
        let Some(db) = self.database.clone() else {
            return Task::none();
        };
        Task::perform(
            async move {
                let text = db
                    .get_setting(&key)
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                Message::Translation(TranslationMessage::BookInstructionsLoaded(key, text))
            },
            |message| message,
        )
    }

    pub(super) fn render_tuning(&self) -> Element<'_, Message> {
        let state = &self.translation;
        let tuning = &state.tuning;
        let backend = self.ai.backend;
        let tune = |m| Message::Translation(TranslationMessage::Tune(m));
        let kind = if tuning.preset == Preset::VeryLarge {
            "very large model"
        } else if tuning.is_small(backend) {
            "small model"
        } else {
            "large model"
        };
        let summary = match tuning.preset {
            Preset::Auto => format!("Settings for a {kind} (automatic)"),
            _ => format!("Settings for a {kind}"),
        };
        let header = row![
            bold_text("Assistant").size(12).color(theme::TEXT_SLATE_300),
            text(summary).size(11).color(theme::TEXT_SLATE_500),
            space_fill_x(),
            secondary_button(
                if state.show_tuning { "Hide" } else { "Change" },
                tune(TuneMessage::ToggleShown),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if !state.show_tuning {
            return header.into();
        }

        let label = |s: &'static str| text(s).size(11).color(theme::TEXT_SLATE_400);
        let preset_button = |name, preset| {
            choice_button(
                name,
                tuning.preset == preset,
                tune(TuneMessage::SetPreset(preset)),
            )
        };
        let presets = row![
            preset_button("Automatic", Preset::Auto),
            preset_button("Small model", Preset::Small),
            preset_button("Large model", Preset::Large),
            preset_button("Very large model", Preset::VeryLarge),
        ]
        .spacing(6);

        let (batch, context) = tuning.amounts(backend);
        let resolved = tuning.resolve(backend);
        let amount_row =
            |names: [&'static str; 4], current: Amount, on: fn(Amount) -> TuneMessage| {
                let [low, medium, high, all] = names;
                row![
                    choice_button(low, current == Amount::Low, tune(on(Amount::Low))),
                    choice_button(medium, current == Amount::Medium, tune(on(Amount::Medium))),
                    choice_button(high, current == Amount::High, tune(on(Amount::High))),
                    choice_button(all, current == Amount::All, tune(on(Amount::All))),
                ]
                .spacing(6)
            };
        let mut advanced = column![
            label("Text per request: small models lose track of long requests."),
            amount_row(
                ["Little", "Some", "A lot", "Whole chapter"],
                batch,
                TuneMessage::SetBatch
            ),
            label("Story context sent along: helps large models, can confuse small ones."),
            amount_row(
                ["Short", "Medium", "Long", "Everything"],
                context,
                TuneMessage::SetContext
            ),
            toggler(resolved.learn_terms)
                .label("Add the chapter's world terms to the glossary")
                .text_size(12)
                .size(16)
                .on_toggle(move |on| tune(TuneMessage::SetLearnTerms(on))),
            toggler(resolved.checks)
                .label("Check each paragraph and ask again when one falls short")
                .text_size(12)
                .size(16)
                .on_toggle(move |on| tune(TuneMessage::SetChecks(on))),
        ]
        .spacing(6);
        if tuning.is_changed() {
            advanced = advanced.push(secondary_button(
                "Use the preset's values",
                tune(TuneMessage::Reset),
            ));
        }

        let editor = text_editor(&state.instructions)
            .placeholder("For example: use a formal register; keep honorifics like -san")
            .on_action(move |a| tune(TuneMessage::EditInstructions(a)))
            .height(60)
            .size(12);
        let mut instructions = column![
            bold_text("Your instructions")
                .size(12)
                .color(theme::TEXT_SLATE_300),
            label("Added to every translation request, for every book."),
            editor,
        ]
        .spacing(4);
        if state.instructions.text().trim() != state.instructions_saved {
            instructions = instructions.push(primary_button(
                "Save instructions",
                tune(TuneMessage::SaveInstructions),
            ));
        }

        let mut body = column![header, presets, advanced, instructions].spacing(8);
        if state.book_instructions_key.is_some() {
            let editor = text_editor(&state.book_instructions)
                .placeholder("For example: Sunny thinks in short, blunt sentences")
                .on_action(move |a| tune(TuneMessage::EditBookInstructions(a)))
                .height(60)
                .size(12);
            let mut book = column![
                bold_text("This book's instructions")
                    .size(12)
                    .color(theme::TEXT_SLATE_300),
                label("Added after yours, only for this book; they win where the two disagree."),
                editor,
            ]
            .spacing(4);
            if state.book_instructions.text().trim() != state.book_instructions_saved {
                book = book.push(primary_button(
                    "Save this book's instructions",
                    tune(TuneMessage::SaveBookInstructions),
                ));
            }
            body = body.push(book);
        }
        body.into()
    }
}

/// The reader's general instructions and a book's own, as one text for the prompt.
fn combined_instructions(general: &str, book: &str) -> String {
    match (general.trim(), book.trim()) {
        (general, "") => general.to_string(),
        ("", book) => book.to_string(),
        (general, book) => format!("{general}\nFor this book in particular:\n{book}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_books_instructions_follow_the_general_ones() {
        assert_eq!(combined_instructions("", ""), "");
        assert_eq!(combined_instructions(" Formal. ", ""), "Formal.");
        assert_eq!(combined_instructions("", "Keep -san."), "Keep -san.");
        assert_eq!(
            combined_instructions("Formal.", "Keep -san."),
            "Formal.\nFor this book in particular:\nKeep -san."
        );
    }

    #[test]
    fn presets_follow_the_assistant_and_the_readers_changes_win() {
        let auto = Tuning::default();
        assert_eq!(auto.resolve(AiBackend::Local).size, BatchSize::LOCAL);
        assert!(!auto.resolve(AiBackend::Local).learn_terms);
        assert_eq!(auto.resolve(AiBackend::Cloud).size, BatchSize::CLOUD);
        assert!(auto.resolve(AiBackend::Cloud).learn_terms);

        let small = Tuning {
            preset: Preset::Small,
            context: Some(Amount::High),
            checks: Some(false),
            ..Tuning::default()
        };
        let resolved = small.resolve(AiBackend::Cloud);
        assert_eq!(resolved.size.chars, BatchSize::LOCAL.chars);
        assert_eq!(resolved.size.context_chars, BatchSize::CLOUD.context_chars);
        assert!(!resolved.checks && !resolved.learn_terms);

        let medium = Tuning {
            batch: Some(Amount::Medium),
            ..Tuning::default()
        };
        let chars = medium.resolve(AiBackend::Cloud).size.chars;
        assert!(BatchSize::LOCAL.chars < chars && chars < BatchSize::CLOUD.chars);
    }

    #[test]
    fn the_very_large_preset_sends_whole_chapters() {
        let huge = Tuning {
            preset: Preset::VeryLarge,
            ..Tuning::default()
        };
        for backend in [AiBackend::Local, AiBackend::Cloud] {
            let resolved = huge.resolve(backend);
            assert_eq!(resolved.size, BatchSize::WHOLE);
            assert!(resolved.learn_terms && resolved.checks);
        }
        let json = serde_json::to_string(&huge).unwrap();
        assert!(json.contains("very_large"));
        assert_eq!(Tuning::from_setting(&json), huge);
    }

    #[test]
    fn saved_settings_read_back_and_nonsense_gives_defaults() {
        let tuning = Tuning {
            preset: Preset::Large,
            learn_terms: Some(false),
            ..Tuning::default()
        };
        let json = serde_json::to_string(&tuning).unwrap();
        assert_eq!(Tuning::from_setting(&json), tuning);
        assert_eq!(
            Tuning::from_setting("{\"preset\":\"huge\"}"),
            Tuning::default()
        );
        assert_eq!(Tuning::from_setting("not json"), Tuning::default());
    }
}
