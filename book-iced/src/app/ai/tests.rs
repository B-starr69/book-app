use super::*;
use book_core::ai::prompts::{CharacterNote, MergedCharacter};
use book_core::models::{BaseBook, Novel};

fn chapter(id: &str) -> Chapter {
    Chapter {
        id: id.to_string(),
        title: id.to_uppercase(),
        ..Chapter::default()
    }
}

fn notes(name: &str) -> ChapterNotes {
    ChapterNotes {
        summary: String::new(),
        characters: vec![CharacterNote {
            name: name.to_string(),
            note: format!("{name} note"),
            ..Default::default()
        }],
    }
}

/// Reading c1 of c1..c2, with Emilia noted in c1 and Felt only in the unread c2.
fn app_with_notes() -> MyApp {
    let (mut app, _) = MyApp::new();
    let book = Book::Novel(Novel {
        base: BaseBook {
            id: "book".to_string(),
            source_id: "local".to_string(),
            ..BaseBook::default()
        },
        chapters: vec![chapter("c1"), chapter("c2")],
        ..Novel::default()
    });
    app.ai.notes_book = Some(("local".to_string(), "book".to_string()));
    app.ai.notes.insert("c1".to_string(), notes("Emilia"));
    app.ai.notes.insert("c2".to_string(), notes("Felt"));
    app.viewed_book = Some(book);
    let paragraph = ReaderBlock::Paragraph(vec![
        ReaderSpan::Text("Emilia saw ".to_string()),
        ReaderSpan::Bold("Felt run".to_string()),
    ]);
    app.active_chapter = Some((chapter("c1"), vec![paragraph]));
    app
}

#[test]
fn links_names_without_changing_the_text() {
    let index = prompts::CharacterIndex::new(&[MergedCharacter {
        name: "Emilia".to_string(),
        notes: Vec::new(),
        chapters: Vec::new(),
        original: String::new(),
        gender: prompts::Gender::Unknown,
    }])
    .unwrap();
    let spans = [
        ReaderSpan::Text("Then Emilia, and ".to_string()),
        ReaderSpan::Italic("Emilia".to_string()),
    ];
    let linked = link_spans(&spans, &index);
    assert_eq!(linked.len(), 4);
    let joined: String = linked.iter().map(|l| tts_span_text(&l.span)).collect();
    assert_eq!(joined, "Then Emilia, and Emilia");
    assert_eq!(linked[1].character.as_deref(), Some("Emilia"));
    assert!(matches!(linked[3].span, ReaderSpan::Italic(_)));

    assert!(link_spans(&[ReaderSpan::Text("Nobody".to_string())], &index).is_empty());
}

fn tts_span_text(span: &ReaderSpan) -> &str {
    match span {
        ReaderSpan::Text(t)
        | ReaderSpan::Bold(t)
        | ReaderSpan::Italic(t)
        | ReaderSpan::BoldItalic(t) => t,
    }
}

#[test]
fn only_characters_met_so_far_are_linked() {
    let mut app = app_with_notes();
    app.refresh_character_links();
    let linked: Vec<_> = app.ai.linked_blocks[0]
        .iter()
        .filter_map(|l| l.character.as_deref())
        .collect();
    assert_eq!(linked, ["Emilia"]);
}

#[test]
fn card_opens_for_known_characters_and_not_for_future_ones() {
    let mut app = app_with_notes();
    app.ai.open_character = Some("Emilia".to_string());
    assert!(app.render_character_card(false).is_some());
    app.ai.open_character = Some("Felt".to_string());
    assert!(app.render_character_card(false).is_none());
}

fn earlier_volume_with(name: &str) -> EarlierVolumes {
    EarlierVolumes {
        exist: true,
        entries: vec![ChapterNotesEntry {
            chapter_title: "Vol. 1 · Chapter 9".to_string(),
            notes: notes(name),
        }],
        profiles: vec![BookNote {
            source_id: "local".to_string(),
            book_id: "vol-1".to_string(),
            kind: format!("{KIND_PROFILE_PREFIX}{}", name.to_lowercase()),
            up_to_chapter_id: "other-volume-chapter".to_string(),
            chapters_used: 1,
            content: "written in vol 1".to_string(),
        }],
    }
}

fn load_earlier(app: &mut MyApp, earlier: EarlierVolumes) {
    let _ = app.update_ai(AiMessage::NotesLoaded(Box::new(LoadedNotes {
        book: ("local".to_string(), "book".to_string()),
        notes: app.ai.notes.clone(),
        outdated: HashMap::new(),
        ignored: Vec::new(),
        story: None,
        characters: None,
        profiles: Vec::new(),
        earlier,
    })));
}

#[test]
fn characters_from_earlier_volumes_are_linked_and_openable() {
    let mut app = app_with_notes();
    // "Felt" is only known from an earlier volume and from this book's unread chapter 2.
    load_earlier(&mut app, earlier_volume_with("Felt"));

    let linked: Vec<_> = app.ai.linked_blocks[0]
        .iter()
        .filter_map(|l| l.character.as_deref())
        .collect();
    assert_eq!(linked, ["Emilia", "Felt"]);

    app.ai.open_character = Some("Felt".to_string());
    assert!(app.render_character_card(false).is_some());
    // Their earlier profile counts, although it covers no chapter of this book.
    let earlier_profile = app.ai.earlier_profiles.get("felt").unwrap();
    assert_eq!(earlier_profile.content, "written in vol 1");
}

#[test]
fn earlier_volumes_add_to_characters_but_not_to_this_books_recap() {
    let mut app = app_with_notes();
    load_earlier(&mut app, earlier_volume_with("Puck"));
    assert_eq!(app.known_entries().len(), 2);
    assert_eq!(app.read_entries().len(), 1);
    // Earlier first, so "latest note" and reading order stay right.
    assert_eq!(app.known_entries()[0].chapter_title, "Vol. 1 · Chapter 9");
}

/// An OpenAI-style server answering each request with the next reply, in order.
async fn fake_ai(replies: &[&str]) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let responses: Vec<String> = replies
        .iter()
        .map(|reply| {
            let reply = reply.replace('\n', "\\n");
            let content = format!(r#"{{"choices":[{{"delta":{{"content":"{reply}"}}}}]}}"#);
            let body = format!("data: {content}\n\ndata: [DONE]\n\n");
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        })
        .collect();
    tokio::spawn(async move {
        for response in responses {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = vec![0u8; 256 * 1024];
            let _ = socket.read(&mut request).await;
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.flush().await.unwrap();
        }
    });
    format!("http://{addr}/v1")
}

#[tokio::test]
async fn everything_is_built_from_freshly_read_chapter_notes() {
    let path = "notes-pipeline-test.db";
    let _ = std::fs::remove_file(path);
    let db = Arc::new(
        Database::new(book_core::database::DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap(),
    );
    let key = ("local".to_string(), "book".to_string());
    // A recap left over from the old notes.
    let stale = |content: &str| BookNote {
        source_id: key.0.clone(),
        book_id: key.1.clone(),
        kind: KIND_STORY.to_string(),
        up_to_chapter_id: "c2".to_string(),
        chapters_used: 2,
        content: content.to_string(),
    };
    db.save_book_note(&stale("old recap")).await.unwrap();

    let base_url = fake_ai(&[
        "SUMMARY:\nFelt stole a badge.\n\nCHARACTERS:\n- Felt: a thief.\n- Rom: her guardian.\n- If: a girl.",
        "The fresh recap.",
    ])
    .await;
    let plan = NotesPlan {
        engine: Engine::Cloud(CloudConfig {
            base_url,
            model: "test".to_string(),
            api_key: None,
        }),
        db: db.clone(),
        book: Book::Novel(Novel::default()),
        key: key.clone(),
        source: None,
        model_id: "test".to_string(),
        // c1's notes are current; c2's are the outdated ones with nobody in them.
        todo: vec![("c2".to_string(), "Chapter 2".to_string())],
        chapters: vec![
            ("c1".to_string(), "Chapter 1".to_string()),
            ("c2".to_string(), "Chapter 2".to_string()),
        ],
        notes: HashMap::from([
            ("c1".to_string(), notes("Emilia")),
            ("c2".to_string(), ChapterNotes::default()),
        ]),
        refilter_from: HashMap::new(),
        ignored: Vec::new(),
        earlier: Vec::new(),
        canned_text: HashMap::from([(
            "c2".to_string(),
            "If so, then Felt ran, and if asked, Felt told Rom and Rom agreed.".to_string(),
        )]),
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = Arc::new(AtomicBool::new(false));
    write_book_note(plan, KIND_STORY, cancel, tx).await.unwrap();

    // The re-read chapter's characters are stored, with no version left to redo.
    let stored = db.get_chapter_notes(&key.0, &key.1).await.unwrap();
    let names: Vec<_> = stored["c2"].characters.iter().map(|c| &c.name).collect();
    assert_eq!(names, ["Felt", "Rom"]);
    assert!(
        db.get_outdated_note_chapters(&key.0, &key.1, prompts::NOTES_VERSION)
            .await
            .unwrap()
            .is_empty()
    );

    // The recap was rebuilt on top of them, replacing the stale one.
    let recap = db
        .get_book_note(&key.0, &key.1, KIND_STORY)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(recap.content, "The fresh recap.");
    assert_eq!(recap.up_to_chapter_id, "c2");
    assert_eq!(recap.chapters_used, 2);

    // And the app is told in that order, so the UI stays in step.
    let mut order = Vec::new();
    while let Ok(message) = rx.try_recv() {
        match message {
            AiMessage::ChapterNotesSaved { .. } => order.push("notes"),
            AiMessage::BookNoteSaved(_) => order.push("recap"),
            _ => {}
        }
    }
    assert_eq!(order, ["notes", "recap"]);

    drop(db);
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn notes_read_whole_are_refiltered_without_asking_the_model() {
    let path = "notes-refilter-test.db";
    let _ = std::fs::remove_file(path);
    let db = Arc::new(
        Database::new(book_core::database::DatabaseMode::Local {
            path: path.to_string(),
        })
        .await
        .unwrap(),
    );
    let existing = ChapterNotes {
        summary: "Kept summary.".to_string(),
        characters: ["Felt", "If"]
            .map(|name| CharacterNote {
                name: name.to_string(),
                note: "x".to_string(),
                ..Default::default()
            })
            .to_vec(),
    };
    let plan = NotesPlan {
        // Nothing listens here, so reaching the model at all would fail the job.
        engine: Engine::Cloud(CloudConfig {
            base_url: "http://127.0.0.1:9/v1".to_string(),
            model: "test".to_string(),
            api_key: None,
        }),
        db: db.clone(),
        book: Book::Novel(Novel::default()),
        key: ("local".to_string(), "book".to_string()),
        source: None,
        model_id: "test".to_string(),
        todo: vec![("c1".to_string(), "Chapter 1".to_string())],
        chapters: vec![("c1".to_string(), "Chapter 1".to_string())],
        notes: HashMap::from([("c1".to_string(), existing)]),
        refilter_from: HashMap::from([("c1".to_string(), prompts::FIRST_WHOLE_CHAPTER_VERSION)]),
        ignored: Vec::new(),
        earlier: Vec::new(),
        canned_text: HashMap::from([(
            "c1".to_string(),
            "If so, then Felt ran, and if asked, Felt agreed.".to_string(),
        )]),
    };
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let entries = plan
        .read_missing(&Arc::new(AtomicBool::new(false)), &tx)
        .await
        .unwrap();
    assert_eq!(entries[0].notes.summary, "Kept summary.");
    let names: Vec<_> = entries[0]
        .notes
        .characters
        .iter()
        .map(|c| &c.name)
        .collect();
    assert_eq!(names, ["Felt"]);

    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn hidden_characters_leave_every_list_until_restored() {
    let mut app = app_with_notes();
    app.refresh_character_links();
    assert!(!app.ai.linked_blocks.is_empty());

    app.ai.open_character = Some("Emilia".to_string());
    let _ = app.update_ai(AiMessage::IgnoreCharacter("Emilia".to_string()));
    assert!(app.ai.open_character.is_none());
    assert!(prompts::merge_characters(&app.known_entries()).is_empty());
    assert!(app.ai.linked_blocks.is_empty());
    // Hiding is about the list: the chapter's own notes stay.
    assert_eq!(app.read_entries()[0].notes.characters.len(), 1);

    let _ = app.update_ai(AiMessage::RestoreCharacter("Emilia".to_string()));
    assert_eq!(prompts::merge_characters(&app.known_entries()).len(), 1);
    assert!(!app.ai.linked_blocks.is_empty());
}

#[test]
fn outdated_notes_need_reading_until_replaced() {
    let mut app = app_with_notes();
    assert!(app.chapters_needing_notes().is_empty());

    app.ai.outdated.insert("c1".to_string(), 0);
    assert_eq!(app.chapters_needing_notes().len(), 1);
    // Still shown meanwhile: old notes beat no notes.
    assert_eq!(app.read_entries().len(), 1);

    let _ = app.update_ai(AiMessage::ChapterNotesSaved {
        book: ("local".to_string(), "book".to_string()),
        chapter_id: "c1".to_string(),
        notes: notes("Puck"),
    });
    assert!(app.chapters_needing_notes().is_empty());
}

#[test]
fn new_chapter_notes_discard_what_was_built_from_the_old_ones() {
    let mut app = app_with_notes();
    let built = |kind: &str| BookNote {
        source_id: "local".to_string(),
        book_id: "book".to_string(),
        kind: kind.to_string(),
        up_to_chapter_id: "c1".to_string(),
        chapters_used: 1,
        content: "text".to_string(),
    };
    app.ai.story = Some(built(KIND_STORY));
    app.ai.characters = Some(built(KIND_CHARACTERS));
    let _ = app.update_ai(AiMessage::ChapterNotesSaved {
        book: ("local".to_string(), "book".to_string()),
        chapter_id: "c1".to_string(),
        notes: notes("Puck"),
    });
    assert!(app.ai.story.is_none());
    assert!(app.ai.characters.is_none());
}

fn app_on_tab(view: AiView) -> MyApp {
    let mut app = app_with_notes();
    app.ai.show_panel = true;
    app.ai.view = view;
    app.ai.outdated.insert("c1".to_string(), 0);
    app
}

#[test]
fn tabs_bring_themselves_up_to_date() {
    assert!(matches!(
        app_on_tab(AiView::Characters).auto_action(),
        Some(AiMessage::CatchUp)
    ));
    assert!(matches!(
        app_on_tab(AiView::Story).auto_action(),
        Some(AiMessage::BuildStory)
    ));
    // Summarizing a chapter or asking stays something you ask for.
    assert!(app_on_tab(AiView::Chapter).auto_action().is_none());
    assert!(app_on_tab(AiView::Ask).auto_action().is_none());
}

#[test]
fn nothing_starts_unasked_after_stopping_or_on_a_paid_provider() {
    let mut stopped = app_on_tab(AiView::Characters);
    let _ = stopped.update_ai(AiMessage::Cancel);
    assert!(stopped.auto_action().is_none());

    let mut failed = app_on_tab(AiView::Characters);
    let _ = failed.update_ai(AiMessage::JobFinished(Err("offline".to_string())));
    assert!(failed.auto_action().is_none());

    let mut cloud = app_on_tab(AiView::Characters);
    cloud.ai.backend = AiBackend::Cloud;
    assert!(cloud.auto_action().is_none());

    let mut closed = app_on_tab(AiView::Characters);
    closed.ai.show_panel = false;
    assert!(closed.auto_action().is_none());
}

#[test]
fn story_goes_stale_when_reading_moves_on() {
    let mut app = app_with_notes();
    assert!(app.story_is_stale());
    let story = |up_to: &str| BookNote {
        source_id: "local".to_string(),
        book_id: "book".to_string(),
        kind: KIND_STORY.to_string(),
        up_to_chapter_id: up_to.to_string(),
        chapters_used: 1,
        content: "recap".to_string(),
    };
    app.ai.story = Some(story("c1"));
    assert!(!app.story_is_stale());

    // Now on c2, with its notes ready: the recap ending at c1 is behind.
    app.active_chapter = Some((chapter("c2"), Vec::new()));
    assert!(app.story_is_stale());
}

#[test]
fn finishing_a_profile_clears_the_writing_state() {
    let mut app = app_with_notes();
    app.ai.writing_profile = Some("emilia".to_string());
    app.ai.job = Some(AiJob::Profile);
    let _ = app.update_ai(AiMessage::JobFinished(Err("offline".to_string())));
    assert!(app.ai.writing_profile.is_none());
    assert_eq!(app.ai.error.as_deref(), Some("offline"));
}

#[test]
fn saved_profiles_for_later_chapters_stay_hidden() {
    let mut app = app_with_notes();
    let profile = |up_to: &str| BookNote {
        source_id: "local".to_string(),
        book_id: "book".to_string(),
        kind: format!("{KIND_PROFILE_PREFIX}emilia"),
        up_to_chapter_id: up_to.to_string(),
        chapters_used: 1,
        content: "text".to_string(),
    };
    let _ = app.update_ai(AiMessage::BookNoteSaved(profile("c2")));
    let stored = app.ai.profiles.get("emilia");
    assert!(stored.is_some());
    assert!(app.spoiler_free(stored).is_none());
    let _ = app.update_ai(AiMessage::BookNoteSaved(profile("c1")));
    assert!(app.spoiler_free(app.ai.profiles.get("emilia")).is_some());
}
