use iced::widget::{
    Image, button, column, container, pick_list, rich_text, row, scrollable, span, stack, text,
};
use iced::{Alignment, Element, Length, Task};
use std::sync::Arc;

use book_core::models::Book;

use crate::helpers::{bold_text, space_fill_x, space_y};
use crate::theme;

use super::{Message, MyApp, TtsState, same_book};

const READER_SCROLL_ID: &str = "reader_scroll";
const LINE_SCROLL_PX: f32 = 60.0;
/// Leaves a little of the previous page on screen to keep your place.
const PAGE_SCROLL_RATIO: f32 = 0.9;
pub(super) const DEFAULT_FONT_SIZE: f32 = 16.0;
pub(super) const FONT_SIZE_RANGE: std::ops::RangeInclusive<f32> = 12.0..=32.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReaderShortcut {
    PreviousChapter,
    NextChapter,
    Back,
    /// Lines to scroll; negative goes up.
    ScrollLines(f32),
    /// Screens to scroll; negative goes up.
    ScrollPages(f32),
    ScrollToStart,
    ScrollToEnd,
    FontBigger,
    FontSmaller,
}

/// `key` should have keyboard layout and Shift applied, so `+` works on any layout.
fn shortcut_for(
    key: &iced::keyboard::Key,
    modifiers: iced::keyboard::Modifiers,
) -> Option<ReaderShortcut> {
    use iced::keyboard::{Key, key::Named};

    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return None;
    }
    match key.as_ref() {
        Key::Named(Named::ArrowLeft) => Some(ReaderShortcut::PreviousChapter),
        Key::Named(Named::ArrowRight) => Some(ReaderShortcut::NextChapter),
        Key::Named(Named::Escape) => Some(ReaderShortcut::Back),
        Key::Named(Named::ArrowUp) => Some(ReaderShortcut::ScrollLines(-1.0)),
        Key::Named(Named::ArrowDown) => Some(ReaderShortcut::ScrollLines(1.0)),
        Key::Named(Named::PageUp) => Some(ReaderShortcut::ScrollPages(-1.0)),
        Key::Named(Named::PageDown) => Some(ReaderShortcut::ScrollPages(1.0)),
        Key::Named(Named::Space) if modifiers.shift() => Some(ReaderShortcut::ScrollPages(-1.0)),
        Key::Named(Named::Space) => Some(ReaderShortcut::ScrollPages(1.0)),
        Key::Named(Named::Home) => Some(ReaderShortcut::ScrollToStart),
        Key::Named(Named::End) => Some(ReaderShortcut::ScrollToEnd),
        Key::Character("+" | "=") => Some(ReaderShortcut::FontBigger),
        Key::Character("-") => Some(ReaderShortcut::FontSmaller),
        _ => None,
    }
}

/// Listens for reader shortcuts; keys a focused widget (like the AI chat box) used are skipped.
pub(super) fn reader_shortcut_event(
    event: iced::Event,
    status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<Message> {
    match (event, status) {
        (
            iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
                modified_key,
                modifiers,
                ..
            }),
            iced::event::Status::Ignored,
        ) => shortcut_for(&modified_key, modifiers).map(Message::ReaderShortcut),
        _ => None,
    }
}

/// One run of paragraph text; a span naming a character is underlined and clickable.
fn reader_span<'a>(
    source: &crate::html_parser::ReaderSpan,
    character: Option<&str>,
    text_color: iced::Color,
    size: f32,
) -> iced::widget::text::Span<'a, String> {
    use crate::html_parser::ReaderSpan;

    let (content, color, font) = match source {
        ReaderSpan::Text(t) => (t, text_color, iced::Font::default()),
        ReaderSpan::Bold(t) => (
            t,
            theme::TEXT_SLATE_50,
            iced::Font {
                weight: iced::font::Weight::Bold,
                ..Default::default()
            },
        ),
        ReaderSpan::Italic(t) => (
            t,
            text_color,
            iced::Font {
                style: iced::font::Style::Italic,
                ..Default::default()
            },
        ),
        ReaderSpan::BoldItalic(t) => (
            t,
            theme::TEXT_SLATE_50,
            iced::Font {
                weight: iced::font::Weight::Bold,
                style: iced::font::Style::Italic,
                ..Default::default()
            },
        ),
    };
    let piece = span(content.clone()).size(size).font(font);
    match character {
        Some(name) => piece
            .color(theme::ACCENT_INDIGO_400)
            .underline(true)
            .link(name.to_string()),
        None => piece.color(color),
    }
}

fn nav_button<'a>(
    label: &'a str,
    target: Option<&book_core::models::Chapter>,
) -> Element<'a, Message> {
    let enabled = target.is_some();
    button(bold_text(label).size(13).color(if enabled {
        theme::TEXT_SLATE_50
    } else {
        theme::TEXT_SLATE_400
    }))
    .on_press_maybe(target.map(|c| Message::LoadChapter(c.id.clone(), c.title.clone(), false)))
    .padding(iced::Padding {
        top: 10.0,
        right: 14.0,
        bottom: 10.0,
        left: 14.0,
    })
    .style(move |_, status| {
        if enabled {
            button::Style {
                background: Some(iced::Background::Color(
                    if status == button::Status::Hovered {
                        theme::ACCENT_INDIGO_600
                    } else {
                        theme::ACCENT_INDIGO_500
                    },
                )),
                border: iced::Border {
                    radius: 8.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        } else {
            button::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                border: iced::Border {
                    color: theme::BORDER_SLATE_700,
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            }
        }
    })
    .into()
}

impl MyApp {
    /// Which language the open chapter is in, and whether a voice speaks it.
    fn render_chapter_language_hint(&self) -> Option<Element<'_, Message>> {
        let language = self.tts_chapter_language.as_deref()?;
        let name = book_core::tts::language_name(language);
        let offline = self.tts_provider == crate::tts_manager::TtsProvider::OnDevice;
        let has_voice = self
            .tts_voices
            .iter()
            .any(|v| v.language.as_deref() == Some(language));
        let (message, color) = if offline && !has_voice {
            (
                format!(
                    "This chapter looks {name}, and no {name} voice is installed. \
                     Get one in Settings → Read aloud."
                ),
                theme::STAR_AMBER,
            )
        } else {
            (format!("Chapter language: {name}"), theme::TEXT_SLATE_500)
        };
        Some(text(message).size(11).color(color).into())
    }

    /// The chapter `offset` places from the one open in the reader.
    fn adjacent_chapter(&self, offset: isize) -> Option<&book_core::models::Chapter> {
        let (open, _) = self.active_chapter.as_ref()?;
        let chapters = self.viewed_book.as_ref()?.chapters();
        let position = chapters.iter().position(|c| c.id == open.id)?;
        chapters.get(position.checked_add_signed(offset)?)
    }

    /// Mirrors a chapter's reading state into memory, so reopening it (from the book page or
    /// the library) sees what the database has rather than the state at load time.
    fn record_chapter_state(&mut self, chapter_id: &str, progress: f32) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let apply = |book: &mut Book| {
            if let Some(chapter) = book.chapters_mut().iter_mut().find(|c| c.id == chapter_id) {
                chapter.progress = progress;
                chapter.last_read = now;
            }
        };
        if let Some(viewed) = self.viewed_book.as_mut() {
            apply(viewed);
            if let Some(library_copy) = self.books.iter_mut().find(|b| same_book(b, viewed)) {
                apply(library_copy);
            }
        }
    }

    /// Records where the reader is in the open chapter, before leaving it.
    fn record_open_chapter(&mut self) {
        if let Some((chapter, _)) = &self.active_chapter {
            let (id, progress) = (chapter.id.clone(), chapter.progress);
            self.record_chapter_state(&id, progress);
        }
    }

    fn handle_reader_shortcut(&mut self, shortcut: ReaderShortcut) -> Task<Message> {
        use iced::widget::operation::{AbsoluteOffset, RelativeOffset, scroll_by, snap_to};

        let scroll = |y: f32| {
            scroll_by(
                iced::widget::Id::new(READER_SCROLL_ID),
                AbsoluteOffset { x: 0.0, y },
            )
        };
        let snap = |y: f32| {
            snap_to(
                iced::widget::Id::new(READER_SCROLL_ID),
                RelativeOffset { x: 0.0, y },
            )
        };
        let open = |chapter: Option<&book_core::models::Chapter>| match chapter {
            Some(c) => Task::done(Message::LoadChapter(c.id.clone(), c.title.clone(), false)),
            None => Task::none(),
        };

        match shortcut {
            ReaderShortcut::PreviousChapter => open(self.adjacent_chapter(-1)),
            ReaderShortcut::NextChapter => open(self.adjacent_chapter(1)),
            ReaderShortcut::Back => {
                // Close whatever is on top of the text before leaving it.
                if self.ai.open_character.is_some() {
                    self.ai.open_character = None;
                    Task::none()
                } else if self.show_tts_panel {
                    self.show_tts_panel = false;
                    Task::none()
                } else if self.ai.show_panel {
                    self.ai.show_panel = false;
                    Task::none()
                } else {
                    Task::done(Message::CloseReader)
                }
            }
            ReaderShortcut::ScrollLines(lines) => scroll(lines * LINE_SCROLL_PX),
            ReaderShortcut::ScrollPages(pages) => {
                scroll(pages * self.reader_viewport_height * PAGE_SCROLL_RATIO)
            }
            ReaderShortcut::ScrollToStart => snap(0.0),
            ReaderShortcut::ScrollToEnd => snap(1.0),
            ReaderShortcut::FontBigger => self.set_reader_font_size(self.reader_font_size + 1.0),
            ReaderShortcut::FontSmaller => self.set_reader_font_size(self.reader_font_size - 1.0),
        }
    }

    fn set_reader_font_size(&mut self, size: f32) -> Task<Message> {
        let size = size.clamp(*FONT_SIZE_RANGE.start(), *FONT_SIZE_RANGE.end());
        if size == self.reader_font_size {
            return Task::none();
        }
        self.reader_font_size = size;
        self.save_setting(super::settings::SETTING_FONT_SIZE, size.to_string())
    }

    pub(super) fn update_reader(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ReaderShortcut(shortcut) => self.handle_reader_shortcut(shortcut),
            Message::SetReaderFontSize(size) => self.set_reader_font_size(size),
            Message::LoadChapter(chapter_id, _chapter_title, force_refresh) => {
                self.record_open_chapter();
                self.show_book_menu = false;
                if let Some(manager) = &self.tts_manager {
                    manager.stop();
                }
                self.tts_generation = self.tts_generation.wrapping_add(1);
                self.tts_state = TtsState::Stopped;
                self.active_tts_block = None;
                // Save where we were in the chapter we're leaving (web novels and EPUBs alike).
                let save_task = match self.save_reading_progress() {
                    Some(save) => Task::perform(save, |_| Message::DatabaseUpdated),
                    None => Task::none(),
                };
                let book = match &self.viewed_book {
                    Some(book) => book,
                    None => return Task::none(),
                };
                let db = match &self.database {
                    Some(db) => Arc::clone(db),
                    None => return Task::none(),
                };
                let source = self
                    .sources
                    .iter()
                    .find(|s| s.source.id == book.source_id())
                    .cloned();

                if book.is_local() {
                    let book_for_task = book.clone();
                    let book_id = book.id().to_string();
                    let source_id = book.source_id().to_string();
                    self.is_loading_chapter = true;
                    self.load_error = None;
                    self.loading_text = Some("Loading EPUB chapter...".to_string());
                    let local_chapter_id = chapter_id.clone();
                    let load_task = Task::perform(
                        async move {
                            book_core::api::get_local_novel_chapter_for_book(
                                &book_for_task,
                                &local_chapter_id,
                            )
                        },
                        move |result| {
                            Message::ChapterLoaded(book_id, source_id, chapter_id, result)
                        },
                    );
                    return Task::batch(vec![save_task, load_task]);
                }

                if let Some(source) = source {
                    self.is_loading_chapter = true;
                    self.load_error = None;
                    if force_refresh {
                        self.loading_text =
                            Some("Forcing fresh sync of chapter content...".to_string());
                    } else {
                        self.loading_text = Some("Loading chapter content...".to_string());
                    }
                    let book_id = book.id().to_string();
                    let chap_id = chapter_id.clone();

                    let b_id = book_id.clone();
                    let s_id = source.source.id.clone();
                    let c_id = chap_id.clone();
                    let load_task = Task::perform(
                        async move {
                            book_core::api::get_chapter_content(
                                &db,
                                &source,
                                &book_id,
                                &chap_id,
                                force_refresh,
                            )
                            .await
                        },
                        move |res| {
                            Message::ChapterLoaded(b_id.clone(), s_id.clone(), c_id.clone(), res)
                        },
                    );
                    Task::batch(vec![save_task, load_task])
                } else {
                    save_task
                }
            }
            Message::ReaderScrolled(viewport) => {
                self.reader_viewport_height = viewport.bounds().height;
                if let Some((ref mut chapter, _)) = self.active_chapter {
                    chapter.progress = viewport.relative_offset().y;
                }
                Task::none()
            }
            Message::ChapterLoaded(book_id, source_id, chapter_id, result) => {
                self.is_loading_chapter = false;
                match result {
                    Ok(content) => {
                        if let Some(book) = &self.viewed_book
                            && book.id() == book_id
                            && book.source_id() == source_id
                        {
                            let chapter_opt = match book {
                                Book::WebNovel(wn) => {
                                    wn.chapters.iter().find(|c| c.id == chapter_id).cloned()
                                }
                                Book::Novel(novel) => {
                                    novel.chapters.iter().find(|c| c.id == chapter_id).cloned()
                                }
                            };

                            if let Some(chapter) = chapter_opt {
                                let blocks = crate::html_parser::parse_html(&content);
                                self.active_chapter = Some((chapter.clone(), blocks.clone()));
                                self.load_error = None;

                                // Mark chapter as read in DB and locally
                                let db = self.database.as_ref().unwrap().clone();
                                let b_id = book_id.clone();
                                let s_id = source_id.clone();
                                let initial_progress = chapter.progress;
                                self.record_chapter_state(&chapter_id, initial_progress);

                                let task_b_id = b_id.clone();
                                let task_s_id = s_id.clone();
                                let task_c_id = chapter_id.clone();
                                let db_task = Task::perform(
                                    async move {
                                        let _ = db
                                            .update_chapter_progress(
                                                &task_b_id,
                                                &task_s_id,
                                                &task_c_id,
                                                initial_progress,
                                            )
                                            .await;
                                    },
                                    |_| Message::DatabaseUpdated,
                                );

                                // Also when 0: a chapter that loads instantly can reuse the
                                // scrollable of the one before, offset included.
                                let scroll_task = iced::widget::operation::snap_to(
                                    iced::widget::Id::new(READER_SCROLL_ID),
                                    iced::widget::operation::RelativeOffset {
                                        x: 0.0,
                                        y: initial_progress,
                                    },
                                );

                                self.ai.open_character = None;
                                self.refresh_character_links();
                                let mut tasks = vec![
                                    db_task,
                                    scroll_task,
                                    self.load_book_notes(),
                                    self.auto_refresh(),
                                    self.translation_on_chapter_open(),
                                ];

                                for block in &blocks {
                                    if let crate::html_parser::ReaderBlock::Image(url) = block {
                                        let local_path = book_core::storage::webnovel_image_path(
                                            &s_id, &b_id, url,
                                        );
                                        if !local_path.exists() {
                                            let ref_s_id = s_id.clone();
                                            let ref_b_id = b_id.clone();
                                            let img_url = url.clone();
                                            tasks.push(Task::perform(
                                                async move {
                                                    book_core::storage::download_image_if_needed(
                                                        &ref_s_id, &ref_b_id, &img_url,
                                                    )
                                                    .await
                                                },
                                                Message::ImageDownloaded,
                                            ));
                                        }
                                    }
                                }

                                return Task::batch(tasks);
                            }
                        }
                    }
                    Err(err) => {
                        self.load_error = Some(err);
                    }
                }
                Task::none()
            }
            Message::ImageDownloaded(res) => {
                if let Err(e) = res {
                    eprintln!("Error downloading chapter image: {}", e);
                }
                Task::none()
            }
            Message::CloseReader => {
                if let Some(manager) = &self.tts_manager {
                    manager.stop();
                }
                self.tts_generation = self.tts_generation.wrapping_add(1);
                self.tts_state = TtsState::Stopped;
                self.active_tts_block = None;
                self.show_book_menu = false;
                self.show_tts_panel = false;
                self.ai.show_panel = false;
                self.ai.open_character = None;
                self.ai.linked_blocks.clear();
                self.translation_on_reader_close();
                self.record_open_chapter();
                let save = self.save_reading_progress();
                self.active_chapter = None;
                match save {
                    Some(save) => Task::perform(save, |_| Message::DatabaseUpdated),
                    None => Task::none(),
                }
            }
            _ => Task::none(),
        }
    }

    fn render_font_size_controls(&self) -> Element<'_, Message> {
        let size = self.reader_font_size;
        let step = |label: &'static str, target: f32| {
            let enabled = FONT_SIZE_RANGE.contains(&target);
            button(bold_text(label).size(12).color(if enabled {
                theme::TEXT_SLATE_50
            } else {
                theme::TEXT_SLATE_500
            }))
            .on_press_maybe(enabled.then_some(Message::SetReaderFontSize(target)))
            .padding(iced::Padding {
                top: 8.0,
                right: 10.0,
                bottom: 8.0,
                left: 10.0,
            })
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
                    radius: 8.0.into(),
                },
                ..Default::default()
            })
        };
        row![step("A−", size - 1.0), step("A+", size + 1.0)]
            .spacing(4)
            .into()
    }

    pub(super) fn render_reader<'a>(
        &'a self,
        chapter: &'a book_core::models::Chapter,
        blocks: &'a [crate::html_parser::ReaderBlock],
        is_mobile: bool,
        _size: iced::Size,
    ) -> Element<'a, Message> {
        let back_btn_text = if is_mobile {
            "← Back"
        } else {
            "← Back to Book"
        };
        let back_btn = button(
            bold_text(back_btn_text)
                .size(13)
                .color(theme::TEXT_SLATE_50),
        )
        .on_press(Message::CloseReader)
        .style(|_, status| button::Style {
            background: Some(iced::Background::Color(
                if status == button::Status::Hovered {
                    theme::ACCENT_INDIGO_600
                } else {
                    theme::ACCENT_INDIGO_500
                },
            )),
            border: iced::Border {
                radius: 8.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
        .padding(iced::Padding {
            top: 8.0,
            right: 14.0,
            bottom: 8.0,
            left: 14.0,
        });

        let (source_id, book_id) = if let Some(book) = &self.viewed_book {
            (book.source_id().to_string(), book.id().to_string())
        } else {
            (String::new(), String::new())
        };

        let prev_btn = nav_button("← Prev Chapter", self.adjacent_chapter(-1));
        let next_btn = nav_button("Next Chapter →", self.adjacent_chapter(1));

        let nav_row = row![prev_btn, space_fill_x(), next_btn]
            .spacing(12)
            .width(Length::Fill);

        let mut reader_column = column![].spacing(16).width(Length::Fill);
        // Headings and the title grow along with the text.
        let font_delta = self.reader_font_size - DEFAULT_FONT_SIZE;
        let body_size = self.reader_font_size - if is_mobile { 1.0 } else { 0.0 };

        for (idx, block) in blocks.iter().enumerate() {
            let is_active_tts = self.active_tts_block == Some(idx);
            let translated = self.translated_block(idx);
            let block_element: Element<'a, Message> = match block {
                crate::html_parser::ReaderBlock::Paragraph(_)
                | crate::html_parser::ReaderBlock::Heading(..)
                    if translated.is_some() =>
                {
                    // A draft still waiting to be polished shows dimmed.
                    let color = if self.is_draft_block(idx) {
                        theme::TEXT_SLATE_500
                    } else if is_active_tts {
                        theme::TEXT_SLATE_50
                    } else {
                        theme::TEXT_SLATE_200
                    };
                    self.render_translated_block(
                        block,
                        translated.unwrap_or_default(),
                        body_size,
                        color,
                    )
                }
                crate::html_parser::ReaderBlock::Paragraph(spans) => {
                    let text_color = if is_active_tts {
                        theme::TEXT_SLATE_50
                    } else {
                        theme::TEXT_SLATE_200
                    };
                    let linked = self.ai.linked_blocks.get(idx).filter(|l| !l.is_empty());
                    let spans_vec: Vec<iced::widget::text::Span<'_, String>> = match linked {
                        Some(linked) => linked
                            .iter()
                            .map(|l| {
                                reader_span(&l.span, l.character.as_deref(), text_color, body_size)
                            })
                            .collect(),
                        None => spans
                            .iter()
                            .map(|s| reader_span(s, None, text_color, body_size))
                            .collect(),
                    };
                    rich_text(spans_vec)
                        .on_link_click(|name: String| {
                            Message::Ai(super::ai::AiMessage::OpenCharacter(name))
                        })
                        .into()
                }
                crate::html_parser::ReaderBlock::Heading(t, level) => {
                    let size = match (*level, is_mobile) {
                        (1, true) => 20.0,
                        (1, false) => 24.0,
                        (2, true) => 18.0,
                        (2, false) => 21.0,
                        (3, true) => 16.0,
                        (3, false) => 18.0,
                        _ => 16.0,
                    };
                    text(t.clone())
                        .size(size + font_delta)
                        .color(theme::TEXT_SLATE_50)
                        .font(iced::Font {
                            weight: iced::font::Weight::Bold,
                            ..Default::default()
                        })
                        .into()
                }
                crate::html_parser::ReaderBlock::Image(url) => {
                    let local_path =
                        book_core::storage::webnovel_image_path(&source_id, &book_id, url);
                    if local_path.exists() {
                        Image::new(iced::widget::image::Handle::from_path(local_path))
                            .content_fit(iced::ContentFit::Contain)
                            .width(Length::Fill)
                            .into()
                    } else {
                        container(
                            text("📷 Loading Image...")
                                .size(14)
                                .color(theme::TEXT_SLATE_400),
                        )
                        .padding(10)
                        .style(|_| container::Style {
                            background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                            ..Default::default()
                        })
                        .into()
                    }
                }
            };

            if is_active_tts {
                reader_column = reader_column.push(
                    container(block_element)
                        .padding(12)
                        .width(Length::Fill)
                        .style(|_| container::Style {
                            background: Some(iced::Background::Color(theme::BG_SLATE_800)),
                            border: iced::Border {
                                color: theme::ACCENT_INDIGO_500,
                                width: 2.0,
                                radius: 8.0.into(),
                            },
                            ..Default::default()
                        }),
                );
            } else {
                reader_column = reader_column.push(block_element);
            }
        }

        // Build TTS Top Bar Button
        let tts_toggle_btn: Element<'a, Message> = {
            let btn_content: Element<'a, Message> = {
                match &self.tts_state {
                    TtsState::Playing {
                        block_index,
                        total_blocks,
                    } => row![
                        text("🔊").size(14),
                        bold_text(format!(" TTS ({}/{})", block_index + 1, total_blocks))
                            .size(12)
                            .color(theme::TEXT_SLATE_50),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into(),
                    TtsState::Paused {
                        block_index,
                        total_blocks,
                    } => row![
                        text("⏸").size(14),
                        bold_text(format!(" Paused ({}/{})", block_index + 1, total_blocks))
                            .size(12)
                            .color(theme::TEXT_SLATE_300),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into(),
                    TtsState::Stopped => row![
                        text("🎧").size(14),
                        bold_text(" TTS").size(12).color(theme::TEXT_SLATE_50),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .into(),
                }
            };

            let is_playing = matches!(self.tts_state, TtsState::Playing { .. });
            let is_panel_open = self.show_tts_panel;

            button(btn_content)
                .on_press(Message::ToggleTtsPanel)
                .padding(iced::Padding {
                    top: 8.0,
                    right: 12.0,
                    bottom: 8.0,
                    left: 12.0,
                })
                .style(move |_, status| {
                    let base_bg = if is_playing {
                        theme::ACCENT_INDIGO_600
                    } else if is_panel_open {
                        theme::BG_SLATE_700
                    } else {
                        theme::BG_SLATE_800
                    };
                    let bg = if status == button::Status::Hovered {
                        if is_playing {
                            theme::ACCENT_INDIGO_500
                        } else {
                            theme::BG_SLATE_700
                        }
                    } else {
                        base_bg
                    };

                    button::Style {
                        background: Some(iced::Background::Color(bg)),
                        border: iced::Border {
                            color: if is_panel_open || is_playing {
                                theme::ACCENT_INDIGO_500
                            } else {
                                theme::BORDER_SLATE_700
                            },
                            width: 1.0,
                            radius: 8.0.into(),
                        },
                        ..Default::default()
                    }
                })
                .into()
        };

        let title_header = bold_text(&chapter.title)
            .size(if is_mobile { 18.0 } else { 24.0 } + font_delta)
            .color(theme::TEXT_SLATE_50);

        // Center reader text container on PC (optimal reading width max 780px)
        let reader_scroll_body = container(
            column![
                title_header,
                space_y(15.0),
                reader_column,
                space_y(25.0),
                nav_row,
            ]
            .width(Length::Fill),
        )
        .max_width(780.0)
        .width(Length::Fill)
        .padding(if is_mobile { 8 } else { 16 });

        let content_col = column![
            row![
                back_btn,
                space_fill_x(),
                self.render_font_size_controls(),
                self.render_ai_toggle_button(),
                self.render_translate_button(),
                tts_toggle_btn
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            space_y(10.0),
            scrollable(
                container(reader_scroll_body)
                    .width(Length::Fill)
                    .align_x(Alignment::Center)
            )
            .id(iced::widget::Id::new(READER_SCROLL_ID))
            .on_scroll(Message::ReaderScrolled)
            .height(Length::Fill),
        ]
        .spacing(6)
        .padding(if is_mobile { 8 } else { 16 });

        let reader_view = container(content_col)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(iced::Background::Color(theme::BG_SLATE_900)),
                ..Default::default()
            });

        // Always a stack, even with nothing on top: swapping the root widget would discard the
        // reader's scroll position every time a panel or card opens.
        let mut layers = stack![reader_view];
        if self.show_tts_panel {
            let card_header = row![
                row![
                    text("🎧").size(16),
                    bold_text("Text-to-Speech")
                        .size(14)
                        .color(theme::TEXT_SLATE_50),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                space_fill_x(),
                button(bold_text("✕").size(13).color(theme::TEXT_SLATE_400))
                    .on_press(Message::CloseTtsPanel)
                    .padding(iced::Padding {
                        top: 4.0,
                        right: 8.0,
                        bottom: 4.0,
                        left: 8.0
                    })
                    .style(|_, status| button::Style {
                        background: Some(iced::Background::Color(
                            if status == button::Status::Hovered {
                                theme::BG_SLATE_700
                            } else {
                                iced::Color::TRANSPARENT
                            }
                        )),
                        border: iced::Border {
                            radius: 6.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
            ]
            .align_y(Alignment::Center);

            let no_offline_voice = self.tts_provider == crate::tts_manager::TtsProvider::OnDevice
                && self.tts_voices.is_empty();
            let tts_card_body: Element<'a, Message> = if no_offline_voice {
                column![
                    text("No offline voice installed yet.")
                        .size(13)
                        .color(theme::TEXT_SLATE_300),
                    text("Download one in Settings → Read aloud (Piper voices cover about 40 languages), or switch to a cloud voice.")
                        .size(12)
                        .color(theme::TEXT_SLATE_400),
                    space_y(6.0),
                    row![
                        super::listing::primary_button(
                            "Open Settings",
                            Message::TabSelected(super::Tab::Settings)
                        ),
                        super::listing::secondary_button(
                            "Use cloud",
                            Message::SelectTtsProvider(crate::tts_manager::TtsProvider::Cloud)
                        ),
                    ]
                    .spacing(8),
                ]
                .spacing(4)
                .into()
            } else {
                let total_blocks = blocks.len();
                let status_badge = match &self.tts_state {
                    TtsState::Playing {
                        block_index,
                        total_blocks,
                    } => row![
                        text("🔊").size(13),
                        bold_text(format!(
                            "Reading block {} of {}",
                            block_index + 1,
                            total_blocks
                        ))
                        .size(12)
                        .color(theme::ACCENT_INDIGO_400),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    TtsState::Paused {
                        block_index,
                        total_blocks,
                    } => row![
                        text("⏸").size(13),
                        bold_text(format!(
                            "Paused at block {} of {}",
                            block_index + 1,
                            total_blocks
                        ))
                        .size(12)
                        .color(theme::TEXT_SLATE_400),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    TtsState::Stopped => {
                        let cur = self.active_tts_block.map(|b| b + 1).unwrap_or(1);
                        row![
                            text("⏹").size(13),
                            text(format!("Ready at block {} of {}", cur, total_blocks))
                                .size(12)
                                .color(theme::TEXT_SLATE_400),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center)
                    }
                };

                let back_btn = button(bold_text("⏮ Back").size(12).color(theme::TEXT_SLATE_300))
                    .on_press(Message::TtsGoBack)
                    .padding(iced::Padding {
                        top: 8.0,
                        right: 12.0,
                        bottom: 8.0,
                        left: 12.0,
                    })
                    .style(|_, status| button::Style {
                        background: Some(iced::Background::Color(
                            if status == button::Status::Hovered {
                                theme::BG_SLATE_700
                            } else {
                                theme::BG_SLATE_800
                            },
                        )),
                        border: iced::Border {
                            radius: 6.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    });

                let play_pause_btn: Element<'a, Message> = match &self.tts_state {
                    TtsState::Playing { .. } => {
                        button(bold_text("⏸ Pause").size(12).color(theme::TEXT_SLATE_50))
                            .on_press(Message::PauseTts)
                            .padding(iced::Padding {
                                top: 8.0,
                                right: 16.0,
                                bottom: 8.0,
                                left: 16.0,
                            })
                            .style(|_, status| button::Style {
                                background: Some(iced::Background::Color(
                                    if status == button::Status::Hovered {
                                        theme::BG_SLATE_700
                                    } else {
                                        theme::BG_SLATE_800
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
                    TtsState::Paused { .. } => {
                        button(bold_text("▶ Resume").size(12).color(theme::TEXT_SLATE_50))
                            .on_press(Message::ResumeTts)
                            .padding(iced::Padding {
                                top: 8.0,
                                right: 16.0,
                                bottom: 8.0,
                                left: 16.0,
                            })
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
                    TtsState::Stopped => {
                        button(bold_text("▶ Play").size(12).color(theme::TEXT_SLATE_50))
                            .on_press(Message::StartTts)
                            .padding(iced::Padding {
                                top: 8.0,
                                right: 16.0,
                                bottom: 8.0,
                                left: 16.0,
                            })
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
                };

                let forward_btn = button(bold_text("Next ⏭").size(12).color(theme::TEXT_SLATE_300))
                    .on_press(Message::TtsGoForward)
                    .padding(iced::Padding {
                        top: 8.0,
                        right: 12.0,
                        bottom: 8.0,
                        left: 12.0,
                    })
                    .style(|_, status| button::Style {
                        background: Some(iced::Background::Color(
                            if status == button::Status::Hovered {
                                theme::BG_SLATE_700
                            } else {
                                theme::BG_SLATE_800
                            },
                        )),
                        border: iced::Border {
                            radius: 6.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    });

                let stop_btn = button(bold_text("⏹ Stop").size(12).color(theme::TEXT_SLATE_300))
                    .on_press(Message::StopTts)
                    .padding(iced::Padding {
                        top: 8.0,
                        right: 12.0,
                        bottom: 8.0,
                        left: 12.0,
                    })
                    .style(|_, status| button::Style {
                        background: Some(iced::Background::Color(
                            if status == button::Status::Hovered {
                                theme::BG_SLATE_700
                            } else {
                                theme::BG_SLATE_800
                            },
                        )),
                        border: iced::Border {
                            radius: 6.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    });

                let transport_row = row![back_btn, play_pause_btn, forward_btn, stop_btn,]
                    .spacing(8)
                    .align_y(Alignment::Center);

                let speeds = [0.75, 1.0, 1.25, 1.5, 2.0];
                let mut speed_row = row![].spacing(6).align_y(Alignment::Center);
                for s in speeds {
                    let is_selected = (self.selected_tts_speed - s).abs() < 0.01;
                    let btn_text = format!("{:.2}x", s)
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_string()
                        + "x";
                    let speed_btn = button(text(btn_text).size(11).color(if is_selected {
                        theme::TEXT_SLATE_50
                    } else {
                        theme::TEXT_SLATE_400
                    }))
                    .on_press(Message::SelectTtsSpeed(s))
                    .padding(iced::Padding {
                        top: 4.0,
                        right: 8.0,
                        bottom: 4.0,
                        left: 8.0,
                    })
                    .style(move |_, status| button::Style {
                        background: Some(iced::Background::Color(if is_selected {
                            theme::ACCENT_INDIGO_600
                        } else if status == button::Status::Hovered {
                            theme::BG_SLATE_700
                        } else {
                            theme::BG_SLATE_800
                        })),
                        border: iced::Border {
                            radius: 4.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    });
                    speed_row = speed_row.push(speed_btn);
                }

                let voice_picker = pick_list(
                    &self.tts_voices[..],
                    Some(&self.selected_tts_voice),
                    Message::SelectTtsVoice,
                )
                .width(Length::Fill)
                .padding(7);

                let preview_btn =
                    button(bold_text("🔊 Preview").size(12).color(theme::TEXT_SLATE_50))
                        .on_press(Message::TestTtsVoice)
                        .padding(iced::Padding {
                            top: 7.0,
                            right: 10.0,
                            bottom: 7.0,
                            left: 10.0,
                        })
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
                        });

                let is_on_device = self.tts_provider == crate::tts_manager::TtsProvider::OnDevice;
                let is_cloud = self.tts_provider == crate::tts_manager::TtsProvider::Cloud;

                let on_device_btn = button(
                    row![
                        text("💻").size(12),
                        bold_text(" On-Device").size(11).color(if is_on_device {
                            theme::TEXT_SLATE_50
                        } else {
                            theme::TEXT_SLATE_400
                        }),
                    ]
                    .align_y(Alignment::Center),
                )
                .on_press(Message::SelectTtsProvider(
                    crate::tts_manager::TtsProvider::OnDevice,
                ))
                .padding(iced::Padding {
                    top: 5.0,
                    right: 10.0,
                    bottom: 5.0,
                    left: 10.0,
                })
                .style(move |_, status| button::Style {
                    background: Some(iced::Background::Color(if is_on_device {
                        theme::ACCENT_INDIGO_600
                    } else if status == button::Status::Hovered {
                        theme::BG_SLATE_700
                    } else {
                        theme::BG_SLATE_800
                    })),
                    border: iced::Border {
                        color: if is_on_device {
                            theme::ACCENT_INDIGO_500
                        } else {
                            theme::BORDER_SLATE_700
                        },
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..Default::default()
                });

                let cloud_btn = button(
                    row![
                        text("☁️").size(12),
                        bold_text(" Cloud (OpenAI-compatible)")
                            .size(11)
                            .color(if is_cloud {
                                theme::TEXT_SLATE_50
                            } else {
                                theme::TEXT_SLATE_400
                            }),
                    ]
                    .align_y(Alignment::Center),
                )
                .on_press(Message::SelectTtsProvider(
                    crate::tts_manager::TtsProvider::Cloud,
                ))
                .padding(iced::Padding {
                    top: 5.0,
                    right: 10.0,
                    bottom: 5.0,
                    left: 10.0,
                })
                .style(move |_, status| button::Style {
                    background: Some(iced::Background::Color(if is_cloud {
                        theme::ACCENT_INDIGO_600
                    } else if status == button::Status::Hovered {
                        theme::BG_SLATE_700
                    } else {
                        theme::BG_SLATE_800
                    })),
                    border: iced::Border {
                        color: if is_cloud {
                            theme::ACCENT_INDIGO_500
                        } else {
                            theme::BORDER_SLATE_700
                        },
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..Default::default()
                });

                let provider_row = row![on_device_btn, cloud_btn]
                    .spacing(6)
                    .align_y(Alignment::Center);

                column![
                    status_badge,
                    space_y(8.0),
                    transport_row,
                    space_y(10.0),
                    column![
                        text("ENGINE")
                            .size(10)
                            .color(theme::TEXT_SLATE_400)
                            .font(iced::Font {
                                weight: iced::font::Weight::Bold,
                                ..Default::default()
                            }),
                        space_y(3.0),
                        provider_row,
                    ]
                    .spacing(2),
                    space_y(8.0),
                    column![
                        text("SPEED")
                            .size(10)
                            .color(theme::TEXT_SLATE_400)
                            .font(iced::Font {
                                weight: iced::font::Weight::Bold,
                                ..Default::default()
                            }),
                        space_y(3.0),
                        speed_row,
                    ]
                    .spacing(2),
                    space_y(8.0),
                    column![
                        text("VOICE")
                            .size(10)
                            .color(theme::TEXT_SLATE_400)
                            .font(iced::Font {
                                weight: iced::font::Weight::Bold,
                                ..Default::default()
                            }),
                        space_y(3.0),
                        row![voice_picker, preview_btn,]
                            .spacing(8)
                            .align_y(Alignment::Center),
                    ]
                    .spacing(2),
                    self.render_chapter_language_hint(),
                ]
                .spacing(2)
                .into()
            };

            let card_content = column![card_header, space_y(12.0), tts_card_body,].spacing(4);

            let tts_card = container(card_content)
                .width(if is_mobile {
                    Length::Fill
                } else {
                    Length::Fixed(390.0)
                })
                .max_width(390.0)
                .padding(16)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(theme::BG_SLATE_850)),
                    border: iced::Border {
                        color: theme::ACCENT_INDIGO_500,
                        width: 1.5,
                        radius: 12.0.into(),
                    },
                    shadow: iced::Shadow {
                        color: iced::Color {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 0.5,
                        },
                        offset: iced::Vector::new(0.0, 8.0),
                        blur_radius: 20.0,
                    },
                    ..Default::default()
                });

            let overlay_inner: Element<'a, Message> = if is_mobile {
                container(tts_card)
                    .width(Length::Fill)
                    .align_x(Alignment::Center)
                    .into()
            } else {
                row![space_fill_x(), tts_card,].into()
            };

            let card_overlay = container(overlay_inner)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(iced::Padding {
                    top: if is_mobile { 45.0 } else { 55.0 },
                    right: 14.0,
                    bottom: 14.0,
                    left: 14.0,
                });

            layers = layers.push(card_overlay);
        } else if self.ai.show_panel {
            layers = layers.push(self.render_ai_overlay(is_mobile));
        } else if self.translation.show_panel {
            layers = layers.push(self.render_translation_overlay(is_mobile));
        }
        if let Some(card) = self.render_character_card(is_mobile) {
            layers = layers.push(card);
        }
        layers.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use book_core::models::{BaseBook, Chapter, Novel};
    use iced::keyboard::{Key, Modifiers, key::Named};

    fn chapter(id: &str) -> Chapter {
        Chapter {
            id: id.to_string(),
            ..Chapter::default()
        }
    }

    fn epub() -> Book {
        Book::Novel(Novel {
            base: BaseBook {
                id: "book".to_string(),
                source_id: "local".to_string(),
                ..BaseBook::default()
            },
            chapters: vec![chapter("c1"), chapter("c2"), chapter("c3")],
            ..Novel::default()
        })
    }

    fn app_reading(chapter_id: &str) -> MyApp {
        let (mut app, _) = MyApp::new();
        app.viewed_book = Some(epub());
        app.books = vec![epub()];
        app.active_chapter = Some((chapter(chapter_id), Vec::new()));
        app
    }

    #[test]
    fn epub_chapters_have_neighbours() {
        let app = app_reading("c2");
        assert_eq!(app.adjacent_chapter(-1).map(|c| c.id.as_str()), Some("c1"));
        assert_eq!(app.adjacent_chapter(1).map(|c| c.id.as_str()), Some("c3"));

        let first = app_reading("c1");
        assert!(first.adjacent_chapter(-1).is_none());
        let last = app_reading("c3");
        assert!(last.adjacent_chapter(1).is_none());
    }

    #[test]
    fn leaving_a_chapter_remembers_its_progress_everywhere() {
        let mut app = app_reading("c1");
        if let Some((open, _)) = app.active_chapter.as_mut() {
            open.progress = 0.5;
        }
        let _ = app.update_reader(Message::CloseReader);

        assert!(app.active_chapter.is_none());
        for book in [app.viewed_book.as_ref().unwrap(), &app.books[0]] {
            let c1 = &book.chapters()[0];
            assert_eq!(c1.progress, 0.5);
            assert!(c1.last_read > 0);
        }
    }

    #[test]
    fn escape_closes_panels_before_the_reader() {
        let mut app = app_reading("c1");
        app.show_tts_panel = true;
        let _ = app.handle_reader_shortcut(ReaderShortcut::Back);
        assert!(!app.show_tts_panel);
        assert!(app.active_chapter.is_some());
    }

    #[test]
    fn font_size_stays_in_range() {
        let mut app = app_reading("c1");
        app.reader_font_size = *FONT_SIZE_RANGE.end();
        let _ = app.handle_reader_shortcut(ReaderShortcut::FontBigger);
        assert_eq!(app.reader_font_size, *FONT_SIZE_RANGE.end());
    }

    #[test]
    fn shortcuts_follow_keys_but_not_system_chords() {
        let none = Modifiers::empty();
        let space = Key::Named(Named::Space);
        assert_eq!(
            shortcut_for(&space, none),
            Some(ReaderShortcut::ScrollPages(1.0))
        );
        assert_eq!(
            shortcut_for(&space, Modifiers::SHIFT),
            Some(ReaderShortcut::ScrollPages(-1.0))
        );
        let plus = Key::Character("+".into());
        assert_eq!(
            shortcut_for(&plus, Modifiers::SHIFT),
            Some(ReaderShortcut::FontBigger)
        );
        // Ctrl+Left and friends belong to the desktop, not the reader.
        assert_eq!(
            shortcut_for(&Key::Named(Named::ArrowLeft), Modifiers::CTRL),
            None
        );
    }
}
