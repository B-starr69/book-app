use super::view::time_left;
use super::*;
use crate::html_parser::ReaderSpan;
use book_core::models::{BaseBook, Book, Chapter, Novel};

fn reading_app() -> MyApp {
    let (mut app, _) = MyApp::new();
    let chapter = Chapter {
        id: "c1".to_string(),
        ..Chapter::default()
    };
    app.viewed_book = Some(Book::Novel(Novel {
        base: BaseBook {
            id: "book".to_string(),
            source_id: "local".to_string(),
            ..BaseBook::default()
        },
        chapters: vec![chapter.clone()],
        ..Novel::default()
    }));
    app.active_chapter = Some((
        chapter,
        vec![
            ReaderBlock::Heading("第一章".to_string(), 1),
            ReaderBlock::Image("map.png".to_string()),
            ReaderBlock::Paragraph(vec![ReaderSpan::Text("林雷举起木剑。".to_string())]),
        ],
    ));
    app.translation.target = "en".to_string();
    app
}

fn key() -> ChapterKey {
    (
        "local".to_string(),
        "book".to_string(),
        "c1".to_string(),
        "en".to_string(),
    )
}

#[test]
fn progress_fills_in_blocks_and_read_aloud_follows_the_mode() {
    let mut app = reading_app();
    let _ = app.update_translation(TranslationMessage::Loaded(
        key(),
        Some(ChapterTranslation::new(3, "qwen")),
    ));
    assert_eq!(app.translation_progress(), (0, 2));
    assert!(!app.showing_translation());

    let _ = app.update_translation(TranslationMessage::Progress(
        key(),
        vec![(2, "Linley raised the wooden sword.".to_string())],
    ));
    assert_eq!(app.translation_progress(), (1, 2));
    assert!(app.showing_translation());
    assert_eq!(
        app.translated_block(2),
        Some("Linley raised the wooden sword.")
    );
    assert_eq!(app.spoken_block_text(2), "Linley raised the wooden sword.");
    // Not translated yet: read in the original.
    assert_eq!(app.spoken_block_text(0), "第一章");

    let _ = app.update_translation(TranslationMessage::SetMode(ShowMode::Original));
    assert_eq!(app.translated_block(2), None);
    assert_eq!(app.spoken_block_text(2), "林雷举起木剑。");
}

#[test]
fn results_for_another_chapter_or_language_are_ignored() {
    let mut app = reading_app();
    let mut other = key();
    other.3 = "fr".to_string();
    let _ = app.update_translation(TranslationMessage::Loaded(
        other.clone(),
        Some(ChapterTranslation {
            blocks: vec![None, None, Some("Linley leva l'épée.".into())],
            engine_id: "qwen".into(),
        }),
    ));
    assert!(app.translation.current.is_none());
    let _ = app.update_translation(TranslationMessage::Progress(
        other,
        vec![(2, "Linley leva l'épée.".to_string())],
    ));
    assert_eq!(app.translated_block(2), None);
}

#[test]
fn a_finished_cache_shows_without_translating_again() {
    let mut app = reading_app();
    app.translation
        .auto_books
        .insert(book_setting_key("local", "book"));
    let complete = ChapterTranslation {
        blocks: vec![
            Some("Chapter One".into()),
            None,
            Some("Linley raised it.".into()),
        ],
        engine_id: "qwen".into(),
    };
    assert!(app.is_complete(&complete));
    let _ = app.update_translation(TranslationMessage::Loaded(key(), Some(complete)));
    assert!(app.translation.job.is_none());
    assert!(app.translation.error.is_none());
    assert_eq!(app.translated_block(0), Some("Chapter One"));
}

#[test]
fn an_unset_cloud_provider_explains_what_to_set_up() {
    let mut app = reading_app();
    app.ai.backend = AiBackend::Cloud;
    let _ = app.update_translation(TranslationMessage::Translate);
    assert!(app.translation.job.is_none());
    let error = app.translation.error.clone().unwrap_or_default();
    assert!(error.starts_with("Cloud translation: "), "{error}");
}

#[test]
fn drafts_show_dimmed_until_polished_and_go_when_stopped() {
    let mut app = reading_app();
    let _ = app.update_translation(TranslationMessage::Loaded(
        key(),
        Some(ChapterTranslation::new(3, "pipeline")),
    ));
    app.translation.drafts = Some((key(), HashMap::new()));
    let _ = app.update_translation(TranslationMessage::Drafted(
        key(),
        vec![
            (0, "Chapter one".to_string()),
            (2, "Linley lifted the sword.".to_string()),
        ],
    ));
    assert!(app.showing_translation());
    assert_eq!(app.translated_block(2), Some("Linley lifted the sword."));
    assert!(app.is_draft_block(2));
    // Drafts aren't finished translation.
    assert_eq!(app.translation_progress(), (0, 2));

    let _ = app.update_translation(TranslationMessage::Progress(
        key(),
        vec![(2, "Linley raised the wooden sword.".to_string())],
    ));
    assert_eq!(
        app.translated_block(2),
        Some("Linley raised the wooden sword.")
    );
    assert!(!app.is_draft_block(2));
    assert!(app.is_draft_block(0));

    let _ = app.update_translation(TranslationMessage::Finished(
        key(),
        Err(book_core::ai::Cancelled.to_string()),
    ));
    assert_eq!(app.translated_block(0), None, "an unpolished draft goes");
    assert_eq!(
        app.translated_block(2),
        Some("Linley raised the wooden sword.")
    );
    assert!(app.translation.error.is_none());
}

#[test]
fn only_a_downloaded_model_drafts() {
    let model = NllbModel {
        id: "nllb-test",
        name: "NLLB Test",
        files: &[("model.bin", 1)],
        ..nllb::MODELS[0].clone()
    };
    let models: &'static [NllbModel] = Box::leak(Box::new([model]));
    assert_eq!(draft_model(models), None);
    if let Some(model) = draft_model(nllb::MODELS) {
        assert!(nllb::is_downloaded(model));
    }
}

async fn temp_db(path: &str) -> Arc<book_core::Database> {
    let _ = std::fs::remove_file(path);
    Arc::new(
        book_core::Database::new(book_core::DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap(),
    )
}

#[tokio::test]
async fn a_glossary_from_before_languages_moves_into_the_current_one() {
    let path = "glossary-migrate-test.db";
    let db = temp_db(path).await;
    let old_key = format!("{GLOSSARY_PREFIX}{}", book_setting_key("src", "book"));
    db.set_setting(&old_key, "林雷 = Linley\n德林 = Doehring")
        .await
        .unwrap();
    let key = ("src".to_string(), "book".to_string(), "en".to_string());
    let entries = load_glossary_entries(&db, &key).await;
    let terms: Vec<_> = entries
        .iter()
        .map(|e| (e.term.as_str(), e.edited))
        .collect();
    assert_eq!(terms, [("林雷", true), ("德林", true)]);
    // Moved, not copied: another language starts empty.
    assert_eq!(db.get_setting(&old_key).await.unwrap(), None);
    let french = ("src".to_string(), "book".to_string(), "fr".to_string());
    assert!(load_glossary_entries(&db, &french).await.is_empty());
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn names_already_in_the_targets_letters_fill_without_the_assistant() {
    use book_core::ai::prompts::{Gender, MergedCharacter};
    let path = "glossary-fill-test.db";
    let db = temp_db(path).await;
    let characters = [MergedCharacter {
        name: "Lin Lei".into(),
        notes: vec!["a boy".into()],
        chapters: Vec::new(),
        original: "林雷".into(),
        gender: Gender::Male,
    }];
    let key = ("src".to_string(), "book".to_string(), "en".to_string());
    let update = translate::glossary_update(&characters, &[], "", "en");
    let saved = fill_glossary(
        db.clone(),
        None,
        key.clone(),
        update,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .unwrap();
    assert_eq!(saved, 1);
    let entries = load_glossary_entries(&db, &key).await;
    assert_eq!(translate::format_glossary(&entries), "林雷 = Lin Lei (he)");
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn time_left_follows_the_pace_so_far() {
    use std::time::Duration;
    assert_eq!(time_left(Duration::from_secs(30), 0, 10), None);
    assert_eq!(time_left(Duration::from_secs(30), 10, 0), None);
    assert_eq!(
        time_left(Duration::from_secs(10), 10, 20).as_deref(),
        Some("less than a minute left")
    );
    assert_eq!(
        time_left(Duration::from_secs(60), 5, 15).as_deref(),
        Some("about 3 min left")
    );
}

#[test]
fn the_chapter_translated_ahead_carries_on_when_opened() {
    let mut app = reading_app();
    let open = app.chapter_key().unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    app.translation.ahead = Some(Job {
        key: open.clone(),
        cancel: cancel.clone(),
    });
    let _ = app.translation_on_chapter_open();
    assert!(app.translation.ahead.is_none());
    assert_eq!(app.translation.job.as_ref().map(|j| &j.key), Some(&open));
    assert!(!cancel.load(Ordering::Relaxed));
    // Progress from it now shows.
    let _ = app.update_translation(TranslationMessage::Progress(
        open.clone(),
        vec![(0, "Bonjour.".into())],
    ));
    assert_eq!(app.translated_block(0), Some("Bonjour."));

    // Opening any other chapter stops it.
    let other = Arc::new(AtomicBool::new(false));
    let mut elsewhere = open;
    elsewhere.2 = "some-other-chapter".into();
    app.translation.ahead = Some(Job {
        key: elsewhere,
        cancel: other.clone(),
    });
    let _ = app.translation_on_chapter_open();
    assert!(app.translation.ahead.is_none());
    assert!(other.load(Ordering::Relaxed));
}

#[test]
fn a_finished_job_translated_ahead_leaves_the_shown_one_alone() {
    let mut app = reading_app();
    let open = app.chapter_key().unwrap();
    let mut next = open.clone();
    next.2 = "next".into();
    app.translation.job = Some(Job {
        key: open.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
    });
    app.translation.ahead = Some(Job {
        key: next.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
    });
    let _ = app.update_translation(TranslationMessage::Finished(next, Err("boom".into())));
    assert!(app.translation.ahead.is_none());
    assert!(app.translation.job.is_some());
    // Its failure isn't the open chapter's.
    assert!(app.translation.error.is_none());
}

#[test]
fn a_books_instructions_go_with_its_translations_only() {
    let mut app = reading_app();
    app.translation.instructions_saved = "Formal.".into();
    let key = app.book_instructions_key().unwrap();
    // Another book's, arriving late, are ignored.
    let _ = app.update_translation(TranslationMessage::BookInstructionsLoaded(
        "translation.book_instructions:local\tother".into(),
        "Casual.".into(),
    ));
    assert_eq!(app.translation_instructions(), "Formal.");
    let _ = app.update_translation(TranslationMessage::BookInstructionsLoaded(
        key,
        "Keep -san.".into(),
    ));
    assert_eq!(
        app.translation_instructions(),
        "Formal.\nFor this book in particular:\nKeep -san."
    );
    // Opening another book drops them until its own arrive.
    app.viewed_book = None;
    assert_eq!(app.translation_instructions(), "Formal.");
}

#[test]
fn saving_the_glossary_editor_keeps_unsaved_text_until_saved() {
    let mut app = reading_app();
    let key = (
        "local".to_string(),
        "book".to_string(),
        app.translation.target.clone(),
    );
    let stored = translate::parse_glossary("林雷 = Linley");
    let _ = app.update_translation(TranslationMessage::GlossaryLoaded(
        key.clone(),
        stored.clone(),
    ));
    assert_eq!(app.translation.glossary.text().trim(), "林雷 = Linley");
    app.translation.glossary = text_editor::Content::with_text("林雷 = Lin Lei");
    app.translation.glossary_dirty = true;
    // A fill finishing in the background doesn't wipe what's being typed.
    let _ = app.update_translation(TranslationMessage::GlossaryLoaded(key, stored));
    assert_eq!(app.translation.glossary.text().trim(), "林雷 = Lin Lei");
}

#[test]
fn glossary_seeds_and_saves_as_clean_lines() {
    let mut app = reading_app();
    app.translation.glossary = text_editor::Content::with_text("林雷=Linley\n\n# note");
    assert_eq!(
        app.glossary_entries(),
        [GlossaryEntry {
            term: "林雷".into(),
            translation: "Linley".into(),
            ..Default::default()
        }]
    );
}

#[test]
fn old_translations_are_told_apart_from_ones_with_context() {
    assert!(!has_context("qwen2.5-3b-instruct"));
    assert!(!has_context("nllb-600m"));
    let id = format!("{PIPELINE_V1}nllb-600m+openai:gpt-5");
    assert!(has_context(&id));
    assert_eq!(engine_label(&id), "NLLB 600M + openai:gpt-5");
    assert_eq!(engine_label("qwen2.5-3b-instruct"), "qwen2.5-3b-instruct");
    let direct = format!("{PIPELINE_V1}{DIRECT}+cloudflare:@cf/google/gemma-4-26b-a4b-it");
    assert!(has_context(&direct));
    assert_eq!(
        engine_label(&direct),
        "cloudflare:@cf/google/gemma-4-26b-a4b-it"
    );
}

#[test]
fn retranslating_without_an_assistant_keeps_the_old_translation() {
    let mut app = reading_app();
    app.ai.backend = AiBackend::Cloud;
    let old = ChapterTranslation {
        blocks: vec![
            Some("Chapter One".into()),
            None,
            Some("Linley raised it.".into()),
        ],
        engine_id: "qwen".into(),
    };
    let _ = app.update_translation(TranslationMessage::Loaded(key(), Some(old)));
    let _ = app.update_translation(TranslationMessage::Retranslate);
    assert_eq!(app.translated_block(2), Some("Linley raised it."));
    let error = app.translation.error.clone().unwrap_or_default();
    assert!(error.starts_with("Cloud translation: "), "{error}");
}

#[test]
fn a_cloud_assistant_translates_without_a_draft_model() {
    let mut app = reading_app();
    app.ai.backend = AiBackend::Cloud;
    app.ai.cloud.preset_id = book_core::ai::cloud::PRESETS
        .iter()
        .find(|p| p.base_url.is_empty())
        .unwrap()
        .id
        .to_string();
    app.ai.cloud.custom_base_url = "http://127.0.0.1:9/v1".into();
    app.ai.cloud.model = "some-model".into();
    // Whether or not an NLLB model is downloaded here, a cloud assistant doesn't need one.
    assert_eq!(app.translation_blocker(), None);
}

#[test]
fn entries_the_assistant_added_wait_to_be_checked_unless_the_reader_is_editing() {
    let mut app = reading_app();
    let added = |term: &str, translation: &str| GlossaryEntry {
        term: term.into(),
        translation: translation.into(),
        unchecked: true,
        context: format!("A line with {term}."),
        ..GlossaryEntry::default()
    };
    app.translation.glossary_stored = vec![
        added("od", "الأود"),
        // Removed by the reader: nothing to check.
        GlossaryEntry {
            term: "slum".into(),
            edited: true,
            unchecked: true,
            ..GlossaryEntry::default()
        },
        GlossaryEntry {
            term: "Felt".into(),
            translation: "فيلت".into(),
            ..GlossaryEntry::default()
        },
    ];
    let terms: Vec<&str> = app
        .unchecked_glossary()
        .iter()
        .map(|e| e.term.as_str())
        .collect();
    assert_eq!(terms, ["od"]);
    assert!(app.render_unchecked_glossary().is_some());

    app.translation.glossary_dirty = true;
    assert!(app.render_unchecked_glossary().is_none());

    app.translation.glossary_dirty = false;
    app.translation.glossary_stored[0].unchecked = false;
    assert!(app.render_unchecked_glossary().is_none());
}

#[test]
fn the_on_device_assistant_drafts_first_only_with_nllb_built_in() {
    let mut app = reading_app();
    app.ai.backend = AiBackend::Local;
    assert_eq!(app.drafts_first(), nllb::BUILT_IN);
    app.ai.backend = AiBackend::Cloud;
    assert!(!app.drafts_first());
}

/// The whole pipeline on the real models: the reading assistant reads the chapter, fills
/// the glossary, and polishes NLLB's drafts. Needs the default assistant model and an NLLB
/// model downloaded; run with `--ignored --nocapture`.
#[cfg(feature = "local-mt")]
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_pipeline_translates_a_chapter() {
    let path = "pipeline-live-test.db";
    let db = temp_db(path).await;
    let llm_path = book_core::ai::model_path(&book_core::ai::MODELS[0]);
    let llm =
        tokio::task::spawn_blocking(move || book_core::ai::local::LocalLlm::load(&llm_path, true))
            .await
            .unwrap()
            .unwrap();
    let paragraphs: Vec<(usize, String)> = [
        "林雷走进房间，德林看着他说：“你来了。”",
        "林雷点点头，把剑递给了德林。",
        "德林笑了，他告诉林雷明天再来。",
    ]
    .iter()
    .enumerate()
    .map(|(i, t)| (i, t.to_string()))
    .collect();
    let mut chapter_key = key();
    chapter_key.3 = "fr".to_string();
    let job = TranslationJob {
        engine: Engine::Local(Arc::new(llm)),
        size: BatchSize::LOCAL,
        learn_terms: false,
        checks: true,
        instructions: String::new(),
        drafter: Some(Drafter {
            engine: Arc::new(nllb::NllbEngine::new()),
            model: draft_model(nllb::MODELS).expect("an NLLB model"),
        }),
        db: Some(db.clone()),
        from: Some("zh".into()),
        key: chapter_key.clone(),
        translation: ChapterTranslation::new(3, "pipeline:test"),
        paragraphs: paragraphs.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
        chapter_title: "第一章".into(),
        chapter_text: paragraphs
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n\n"),
        notes_model_id: "test".into(),
        story: StoryContext::default(),
        glossary: Vec::new(),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = job.run(tx).await;
    while let Ok(message) = rx.try_recv() {
        match message {
            TranslationMessage::Stage(_, stage) => eprintln!("stage: {stage:?}"),
            TranslationMessage::NotesSaved { notes, .. } => {
                eprintln!("notes: {notes:?}")
            }
            TranslationMessage::Drafted(_, d) => eprintln!("drafts: {d:?}"),
            TranslationMessage::Progress(_, d) => eprintln!("polished: {d:?}"),
            _ => {}
        }
    }
    let glossary = db.get_glossary("local", "book", "fr").await.unwrap();
    eprintln!("glossary: {}", translate::format_glossary(&glossary));
    let glossary = glossary.clone();
    let stored = db
        .get_translation("local", "book", "c1", "fr")
        .await
        .unwrap()
        .unwrap();
    drop(db);
    let _ = std::fs::remove_file(path);
    eprintln!("result: {result:?}");
    // A paragraph the small model didn't polish usably keeps its draft and is reported.
    if let Err(e) = &result {
        assert!(e.contains("couldn't be polished"), "{e}");
    }
    assert_eq!(stored.done_count(), 3, "{stored:?}");
    assert!(glossary.iter().all(|e| !e.translation.contains('=')));
}

/// The cloud path on a real Workers AI model: the assistant reads the chapter, fills the
/// glossary and translates directly, with no draft. Needs `CF_ACCOUNT_ID` and `CF_API_TOKEN`;
/// run with `--ignored --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn live_cloud_translates_a_chapter_directly() {
    let account = std::env::var("CF_ACCOUNT_ID").expect("CF_ACCOUNT_ID");
    let config = book_core::ai::cloud::CloudConfig {
        base_url: format!("https://api.cloudflare.com/client/v4/accounts/{account}/ai/v1"),
        model: "@cf/google/gemma-4-26b-a4b-it".into(),
        api_key: Some(std::env::var("CF_API_TOKEN").expect("CF_API_TOKEN")),
    };
    let path = "cloud-live-test.db";
    let db = temp_db(path).await;
    let paragraphs: Vec<(usize, String)> = [
        "Felt fixed on the bag with her eyes like a curious cat, as Rom wordlessly \
         reprimanded her. Elsa placed her white fingers on top of the bag.",
        "“I didn’t say anything. If you want to celebrate, then celebrate. As long as I get \
         my money, I’m happy,” said Felt.",
        "Rom took his giant callused hand and roughly patted Subaru on the head.",
    ]
    .iter()
    .enumerate()
    .map(|(i, t)| (i, t.to_string()))
    .collect();
    let mut chapter_key = key();
    chapter_key.3 = "ar".to_string();
    let job = TranslationJob {
        engine: Engine::Cloud(config),
        size: BatchSize::CLOUD,
        learn_terms: true,
        checks: true,
        instructions: String::new(),
        drafter: None,
        db: Some(db.clone()),
        from: Some("en".into()),
        key: chapter_key,
        translation: ChapterTranslation::new(3, "pipeline:test"),
        paragraphs: paragraphs.clone(),
        cancel: Arc::new(AtomicBool::new(false)),
        chapter_title: "Chapter 2".into(),
        chapter_text: paragraphs
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n\n"),
        notes_model_id: "test".into(),
        story: StoryContext::default(),
        glossary: Vec::new(),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = job.run(tx).await;
    let mut drafted = false;
    while let Ok(message) = rx.try_recv() {
        match message {
            TranslationMessage::NotesSaved { notes, .. } => eprintln!("notes: {notes:?}"),
            TranslationMessage::Drafted(..) => drafted = true,
            TranslationMessage::Progress(_, done) => eprintln!("translated: {done:?}"),
            _ => {}
        }
    }
    let glossary = db.get_glossary("local", "book", "ar").await.unwrap();
    eprintln!("glossary: {}", translate::format_glossary(&glossary));
    let stored = db
        .get_translation("local", "book", "c1", "ar")
        .await
        .unwrap()
        .unwrap();
    drop(db);
    let _ = std::fs::remove_file(path);
    result.unwrap();
    assert!(!drafted, "a cloud assistant translates without drafts");
    assert_eq!(stored.done_count(), 3, "{stored:?}");
    for text in stored.blocks.iter().flatten() {
        assert!(!text.contains("(she)") && !text.contains("(he)"), "{text}");
    }
}
