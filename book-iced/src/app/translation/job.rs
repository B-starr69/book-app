//! A chapter's translation, run off the UI thread: the story so far, the glossary, then the
//! translating itself, batch by batch.

use super::*;

/// Runs `job` in the background, reporting as `TranslationMessage`s.
pub(super) fn run_job(job: TranslationJob, key: ChapterKey) -> Task<Message> {
    Task::run(
        iced::stream::channel(32, async move |mut out| {
            use iced::futures::SinkExt;
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let work = tokio::spawn(job.run(tx));
            while let Some(message) = rx.recv().await {
                let _ = out.send(message).await;
            }
            let result = work.await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = out.send(TranslationMessage::Finished(key, result)).await;
        }),
        Message::Translation,
    )
}

/// The offline model that drafts paragraphs for the on-device assistant.
#[derive(Clone)]
pub(super) struct Drafter {
    pub(super) engine: Arc<nllb::NllbEngine>,
    pub(super) model: &'static NllbModel,
}

/// The draft model: the largest of `models` that's downloaded.
pub(in crate::app) fn draft_model(models: &'static [NllbModel]) -> Option<&'static NllbModel> {
    models
        .iter()
        .filter(|model| nllb::is_downloaded(model))
        .max_by_key(|model| model.size_bytes())
}

/// How many polished paragraphs before a batch the assistant sees.
const PREVIOUS_PARAGRAPHS: usize = 3;

/// What the assistant knows about the story when it polishes this chapter.
struct ChapterStory {
    /// The recap so far, then this chapter's summary.
    summary: String,
    characters: Vec<MergedCharacter>,
}

/// One chapter's translation, run off the UI thread.
pub(super) struct TranslationJob {
    /// The reading assistant, which reads the chapter and polishes the drafts.
    pub(super) engine: Engine,
    pub(super) size: BatchSize,
    /// Whether the assistant adds the chapter's world terms to the glossary.
    pub(super) learn_terms: bool,
    /// Whether each translated paragraph is checked and asked again when it fails.
    pub(super) checks: bool,
    /// The reader's own instructions, added to every translation prompt.
    pub(super) instructions: String,
    /// Makes the drafts the on-device assistant polishes; a cloud one translates directly.
    pub(super) drafter: Option<Drafter>,
    pub(super) db: Option<Arc<book_core::Database>>,
    pub(super) from: Option<String>,
    pub(super) key: ChapterKey,
    pub(super) translation: ChapterTranslation,
    pub(super) paragraphs: Vec<(usize, String)>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) chapter_title: String,
    pub(super) chapter_text: String,
    /// Stored with chapter notes the job writes.
    pub(super) notes_model_id: String,
    pub(super) story: StoryContext,
    /// The glossary to use when there's no database to keep one in.
    pub(super) glossary: Vec<GlossaryEntry>,
}

impl TranslationJob {
    /// Gets the story so far, brings the glossary up to date, then drafts and polishes batch by
    /// batch, saving and reporting after each.
    pub(super) async fn run(
        mut self,
        tx: UnboundedSender<TranslationMessage>,
    ) -> Result<(), String> {
        let story = self.chapter_story(&tx).await?;
        let glossary = self.update_glossary(&story.characters, &tx).await?;
        let glossary = self.learn_terms(&story.characters, glossary, &tx).await?;
        self.draft_and_polish(&story, &glossary, &tx).await
    }

    fn stage(&self, tx: &UnboundedSender<TranslationMessage>, stage: Stage) {
        let _ = tx.send(TranslationMessage::Stage(self.key.clone(), stage));
    }

    /// The characters and summary to translate with. The open chapter's notes are read first
    /// when it has none, or only ones from before notes recorded gender and spelling.
    async fn chapter_story(
        &self,
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<ChapterStory, String> {
        let (source, book, chapter_id, _) = &self.key;
        let mut stored = None;
        if let Some(db) = &self.db {
            let outdated = db
                .get_outdated_note_chapters(source, book, prompts::NOTES_VERSION)
                .await
                .map_err(|e| e.to_string())?;
            if !outdated.contains_key(chapter_id) {
                stored = db
                    .get_chapter_notes(source, book)
                    .await
                    .map_err(|e| e.to_string())?
                    .remove(chapter_id);
            }
        }
        let notes = match stored {
            Some(notes) => notes,
            None if self.chapter_text.trim().is_empty() => ChapterNotes::default(),
            None => self.read_chapter(tx).await?,
        };

        let mut entries = self.story.entries_before.clone();
        entries.push(ChapterNotesEntry {
            chapter_title: self.chapter_title.clone(),
            notes: notes.clone(),
        });
        let entries = prompts::without_ignored(entries, &self.story.ignored);
        let summary = [
            self.story.recap.clone().unwrap_or_default(),
            notes.summary.trim().to_string(),
        ]
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
        Ok(ChapterStory {
            summary,
            characters: prompts::merge_characters(&entries),
        })
    }

    /// Has the assistant read the open chapter, and saves its notes as the assistant's own.
    async fn read_chapter(
        &self,
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<ChapterNotes, String> {
        self.stage(tx, Stage::Reading(String::new()));
        let (ai_tx, mut ai_rx) = tokio::sync::mpsc::unbounded_channel();
        let forward = {
            let (tx, key) = (tx.clone(), self.key.clone());
            tokio::spawn(async move {
                while let Some(message) = ai_rx.recv().await {
                    if let AiMessage::Status(progress) = message {
                        let _ = tx.send(TranslationMessage::Stage(
                            key.clone(),
                            Stage::Reading(progress),
                        ));
                    }
                }
            })
        };
        let label = format!("Reading {}", self.chapter_title);
        let notes = crate::app::ai::read_chapter(
            self.engine.clone(),
            &self.chapter_title,
            &label,
            &self.chapter_text,
            self.cancel.clone(),
            ai_tx,
        )
        .await;
        let _ = forward.await;
        let notes = notes?;
        if let Some(db) = &self.db {
            let (source, book, chapter_id, _) = &self.key;
            let book = (source.clone(), book.clone());
            crate::app::ai::save_chapter_notes(db, &book, chapter_id, &self.notes_model_id, &notes)
                .await?;
            let _ = tx.send(TranslationMessage::NotesSaved {
                book,
                chapter_id: chapter_id.clone(),
                notes: notes.clone(),
            });
        }
        Ok(notes)
    }

    /// Adds the characters' names the glossary lacks, and returns the glossary to use.
    async fn update_glossary(
        &self,
        characters: &[MergedCharacter],
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<Vec<GlossaryEntry>, String> {
        let Some(db) = &self.db else {
            return Ok(self.glossary.clone());
        };
        let (source, book, _, to) = &self.key;
        let stored = db
            .get_glossary(source, book, to)
            .await
            .map_err(|e| e.to_string())?;
        let update = translate::glossary_update(characters, &stored, &self.chapter_text, to);
        if update.ready.is_empty() && update.to_translate.is_empty() {
            return Ok(stored);
        }
        self.stage(tx, Stage::Glossary);
        let glossary_key = (source.clone(), book.clone(), to.clone());
        let saved = fill_glossary(
            db.clone(),
            Some(self.engine.clone()),
            glossary_key.clone(),
            update,
            self.cancel.clone(),
        )
        .await?;
        if saved > 0 {
            let _ = tx.send(TranslationMessage::GlossaryFilled(glossary_key, Ok(saved)));
        }
        db.get_glossary(source, book, to)
            .await
            .map_err(|e| e.to_string())
    }

    /// Adds the chapter's recurring terms that aren't names (places, ranks, invented words) to
    /// the glossary, so they read the same in every chapter. Only with a cloud assistant: the
    /// small on-device one is too slow and unreliable for it. A failure here only means no new
    /// terms; translation goes on.
    async fn learn_terms(
        &self,
        characters: &[MergedCharacter],
        glossary: Vec<GlossaryEntry>,
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<Vec<GlossaryEntry>, String> {
        let Some(db) = &self.db else {
            return Ok(glossary);
        };
        if !self.learn_terms || self.chapter_text.trim().is_empty() {
            return Ok(glossary);
        }
        self.stage(tx, Stage::Glossary);
        let (source, book, _, to) = &self.key;
        // Long chapters go part by part; each part knows the terms the ones before it found.
        let mut known = glossary.clone();
        let mut terms: Vec<GlossaryEntry> = Vec::new();
        for part in book_core::ai::prompts::split_chapter(&self.chapter_text) {
            if terms.len() >= translate::TERMS_PER_CHAPTER {
                break;
            }
            let prompt = translate::terms_prompt(part, &known, characters, to);
            let reply = match generate_text(self.engine.clone(), prompt, self.cancel.clone()).await
            {
                Ok(reply) => reply,
                Err(error) if error.contains(&book_core::ai::Cancelled.to_string()) => {
                    return Err(error);
                }
                Err(_) => break,
            };
            let found = translate::parse_terms(&reply, part, &known, characters, to);
            known.extend(found.iter().cloned());
            terms.extend(found);
        }
        terms.truncate(translate::TERMS_PER_CHAPTER);
        if terms.is_empty() {
            return Ok(glossary);
        }
        db.save_glossary_entries(source, book, to, &terms)
            .await
            .map_err(|e| e.to_string())?;
        let glossary_key = (source.clone(), book.clone(), to.clone());
        let _ = tx.send(TranslationMessage::GlossaryFilled(
            glossary_key,
            Ok(terms.len()),
        ));
        db.get_glossary(source, book, to)
            .await
            .map_err(|e| e.to_string())
    }

    /// Drafts each batch with NLLB, shows the drafts, and replaces them with the assistant's
    /// polished version. A paragraph the assistant didn't return usably keeps its draft.
    async fn draft_and_polish(
        &mut self,
        story: &ChapterStory,
        glossary: &[GlossaryEntry],
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<(), String> {
        let Some(drafter) = self.drafter.clone() else {
            return self.translate_directly(story, glossary, tx).await;
        };
        self.stage(tx, Stage::Translating);
        let to = self.key.3.clone();
        let paragraphs = std::mem::take(&mut self.paragraphs);
        let mut unpolished = 0;
        for batch in translate::batches(&paragraphs, self.size) {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(book_core::ai::Cancelled.to_string());
            }
            let texts: Vec<String> = batch.iter().map(|(_, text)| text.clone()).collect();
            let from = self
                .from
                .clone()
                .or_else(|| detect_language(&texts.join(" ")).map(str::to_string))
                .unwrap_or_else(|| "en".to_string());
            let translated = {
                let (nllb, model) = (drafter.engine.clone(), drafter.model);
                let cancel = self.cancel.clone();
                let (glossary, from, to) = (glossary.to_vec(), from.clone(), to.clone());
                tokio::task::spawn_blocking(move || {
                    nllb.translate(model, &texts, &glossary, &from, &to, &cancel)
                        .map_err(|e| format!("{e:#}"))
                })
                .await
                .map_err(|e| e.to_string())??
            };
            let drafts: Vec<translate::DraftParagraph> = batch
                .iter()
                .zip(translated)
                .map(|((index, source), draft)| translate::DraftParagraph {
                    index: *index,
                    source: source.clone(),
                    draft: draft.text,
                    missing_names: draft.missing_names,
                })
                .collect();
            let shown = drafts
                .iter()
                .filter(|d| !d.draft.is_empty())
                .map(|d| (d.index, d.draft.clone()))
                .collect();
            let _ = tx.send(TranslationMessage::Drafted(self.key.clone(), shown));

            let mut finished = self.polish(&drafts, story, glossary, &from).await?;
            // A small model may lose its place in a batch; what it got wrong gets a second go
            // on its own.
            if drafts.len() > 1 {
                for slot in finished.iter_mut().filter(|p| !p.cleaned) {
                    let alone: Vec<translate::DraftParagraph> = drafts
                        .iter()
                        .filter(|d| d.index == slot.index)
                        .cloned()
                        .collect();
                    if let Some(again) = self.polish(&alone, story, glossary, &from).await?.pop()
                        && again.cleaned
                    {
                        *slot = again;
                    }
                }
            }
            unpolished += finished.iter().filter(|p| !p.cleaned).count();
            let done = finished
                .into_iter()
                .filter(|p| !p.text.is_empty())
                .map(|p| (p.index, p.text))
                .collect();
            self.record(done, tx).await?;
        }
        if unpolished > 0 {
            return Err(format!(
                "{unpolished} paragraph{} couldn't be polished and show the offline draft. \
                 Translate again to retry.",
                if unpolished == 1 { "" } else { "s" },
            ));
        }
        Ok(())
    }

    /// The assistant translates each batch itself, with the story context. A paragraph a batch
    /// reply skipped or left in the original is asked again on its own.
    async fn translate_directly(
        &mut self,
        story: &ChapterStory,
        glossary: &[GlossaryEntry],
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<(), String> {
        self.stage(tx, Stage::Translating);
        let paragraphs = std::mem::take(&mut self.paragraphs);
        let mut failed = 0;
        for batch in translate::batches(&paragraphs, self.size) {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(book_core::ai::Cancelled.to_string());
            }
            let texts: Vec<&str> = batch.iter().map(|(_, text)| text.as_str()).collect();
            let from = self
                .from
                .clone()
                .or_else(|| detect_language(&texts.join(" ")).map(str::to_string))
                .unwrap_or_else(|| "en".to_string());
            let mut done = self
                .translate_batch(&batch, story, glossary, &from, &[])
                .await?;
            if batch.len() > 1 {
                for paragraph in &batch {
                    if let std::collections::hash_map::Entry::Vacant(slot) = done.entry(paragraph.0)
                    {
                        // A paragraph that fails again on its own only counts as failed;
                        // stopping is the only error that ends the chapter here.
                        let alone = std::slice::from_ref(paragraph);
                        match self
                            .translate_batch(alone, story, glossary, &from, &[])
                            .await
                        {
                            Ok(mut retried) => {
                                if let Some(text) = retried.remove(&paragraph.0) {
                                    slot.insert(text);
                                }
                            }
                            Err(error) if error.contains(&book_core::ai::Cancelled.to_string()) => {
                                return Err(error);
                            }
                            Err(_) => {}
                        }
                    }
                }
            }
            // Checks, and one more try on its own for each paragraph that fails them, kept
            // only if it does better.
            let problems = if self.checks {
                translate::translation_problems(&batch, &done, glossary)
            } else {
                HashMap::new()
            };
            for (index, notes) in problems {
                let alone: Vec<(usize, String)> =
                    batch.iter().filter(|(i, _)| *i == index).cloned().collect();
                match self
                    .translate_batch(&alone, story, glossary, &from, &notes)
                    .await
                {
                    Ok(mut retried) => {
                        let better = retried.remove(&index).filter(|text| {
                            translate::retry_is_better(&batch, &done, glossary, index, text)
                        });
                        if let Some(text) = better {
                            done.insert(index, text);
                        }
                    }
                    Err(error) if error.contains(&book_core::ai::Cancelled.to_string()) => {
                        return Err(error);
                    }
                    Err(_) => {}
                }
            }
            failed += batch.len() - done.len();
            self.record(done.into_iter().collect(), tx).await?;
        }
        if failed > 0 {
            return Err(format!(
                "{failed} paragraph{} couldn't be translated and show the original. Translate \
                 again to retry.",
                if failed == 1 { "" } else { "s" },
            ));
        }
        Ok(())
    }

    /// One request to the assistant to translate `batch` with the story context, told about
    /// `problems` an earlier attempt had.
    async fn translate_batch(
        &self,
        batch: &[(usize, String)],
        story: &ChapterStory,
        glossary: &[GlossaryEntry],
        from: &str,
        problems: &[String],
    ) -> Result<HashMap<usize, String>, String> {
        let to = &self.key.3;
        let previous = self.polished_before(batch[0].0);
        let context = translate::CleanupContext {
            summary: &story.summary,
            previous: &previous,
            characters: &story.characters,
            glossary,
            instructions: &self.instructions,
        };
        let prompt = translate::with_problems(
            translate::context_translation_prompt(batch, Some(from), to, &context, self.size),
            problems,
        );
        let reply = generate_text(self.engine.clone(), prompt, self.cancel.clone()).await?;
        Ok(translate::parse_direct(&reply, batch, to))
    }

    /// One request to the assistant to polish `drafts`.
    async fn polish(
        &self,
        drafts: &[translate::DraftParagraph],
        story: &ChapterStory,
        glossary: &[GlossaryEntry],
        from: &str,
    ) -> Result<Vec<translate::FinishedParagraph>, String> {
        let to = &self.key.3;
        let previous = self.polished_before(drafts[0].index);
        let context = translate::CleanupContext {
            summary: &story.summary,
            previous: &previous,
            characters: &story.characters,
            glossary,
            instructions: &self.instructions,
        };
        let prompt = translate::cleanup_prompt(drafts, Some(from), to, &context, self.size);
        let reply = generate_text(self.engine.clone(), prompt, self.cancel.clone()).await?;
        Ok(translate::parse_cleanup(&reply, drafts, to))
    }

    /// The last few translated paragraphs before block `index`, oldest first.
    fn polished_before(&self, index: usize) -> Vec<String> {
        let mut previous: Vec<String> = self.translation.blocks
            [..index.min(self.translation.blocks.len())]
            .iter()
            .rev()
            .flatten()
            .take(PREVIOUS_PARAGRAPHS)
            .cloned()
            .collect();
        previous.reverse();
        previous
    }

    /// Saves the translation so far and reports the newly translated blocks.
    async fn record(
        &mut self,
        done: Vec<(usize, String)>,
        tx: &UnboundedSender<TranslationMessage>,
    ) -> Result<(), String> {
        let (source, book, chapter, to) = &self.key;
        for (index, text) in &done {
            if let Some(slot) = self.translation.blocks.get_mut(*index) {
                *slot = Some(text.clone());
            }
        }
        if let Some(db) = &self.db {
            db.save_translation(source, book, chapter, to, &self.translation)
                .await
                .map_err(|e| e.to_string())?;
        }
        let _ = tx.send(TranslationMessage::Progress(self.key.clone(), done));
        Ok(())
    }
}
