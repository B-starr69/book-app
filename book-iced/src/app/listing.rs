//! Paged search and browse listings on the Discover tab, and the filter
//! controls a source declares for them. Nothing here knows what a filter
//! means: each one is drawn from its declaration and its value is handed back
//! to the source script under the filter's id.

use iced::widget::{
    button, column, container, pick_list, row, scrollable, text, text_input, toggler,
};
use iced::{Alignment, Element, Length, Task};

use book_core::models::{
    Capability, Filter, FilterKind, FilterOption, FilterValue, FilterValues, ResultsPage,
    resolve_filters,
};

use crate::helpers::{bold_text, space_fill_x, space_y};
use crate::theme;

use super::{Message, MyApp};

/// One search or browse listing on the selected source, grown a page at a time.
#[derive(Debug, Clone)]
pub struct Listing {
    pub kind: Capability,
    pub source_id: String,
    /// Empty for browse.
    pub keyword: String,
    /// The resolved filters the listing was started with; "Load more" reuses them.
    pub filters: FilterValues,
    pub results: Vec<book_core::SearchResult>,
    /// The page "Load more" asks for; `None` once the source says there's no more.
    pub next_page: Option<i32>,
    pub loading: bool,
    pub error: Option<String>,
    /// Bumped per listing so pages from an abandoned listing are dropped.
    pub generation: u64,
}

/// `select` options in a `pick_list`, shown by name.
#[derive(Debug, Clone, PartialEq)]
struct Choice(FilterOption);

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.name)
    }
}

impl MyApp {
    /// The user's filter choices for one of the selected source's listings.
    pub(super) fn filter_choices(&self, kind: Capability) -> &FilterValues {
        match kind {
            Capability::Search => &self.search_filters,
            Capability::Browse => &self.browse_filters,
        }
    }

    fn filter_choices_mut(&mut self, kind: Capability) -> &mut FilterValues {
        match kind {
            Capability::Search => &mut self.search_filters,
            Capability::Browse => &mut self.browse_filters,
        }
    }

    /// Starts a listing at page 1, replacing whatever listing was showing.
    pub(super) fn start_listing(&mut self, kind: Capability, keyword: String) -> Task<Message> {
        let Some(source) = self
            .selected_source()
            .filter(|s| s.source.id != "local")
            .cloned()
        else {
            return Task::none();
        };
        if !source.config.supports(kind) {
            let what = match kind {
                Capability::Search => "search",
                Capability::Browse => "browsing",
            };
            self.discover_listing_error(format!("{} doesn't support {what}", source.source.name));
            return Task::none();
        }

        self.listing_generation += 1;
        let filters = resolve_filters(source.config.filters(kind), self.filter_choices(kind));
        self.discover_listing = Some(Listing {
            kind,
            source_id: source.source.id.clone(),
            keyword,
            filters,
            results: Vec::new(),
            next_page: Some(1),
            loading: false,
            error: None,
            generation: self.listing_generation,
        });
        self.load_next_listing_page()
    }

    fn discover_listing_error(&mut self, error: String) {
        self.listing_generation += 1;
        self.discover_listing = Some(Listing {
            kind: Capability::Search,
            source_id: String::new(),
            keyword: String::new(),
            filters: FilterValues::new(),
            results: Vec::new(),
            next_page: None,
            loading: false,
            error: Some(error),
            generation: self.listing_generation,
        });
    }

    fn load_next_listing_page(&mut self) -> Task<Message> {
        let Some(listing) = self.discover_listing.as_mut() else {
            return Task::none();
        };
        let Some(page) = listing.next_page.filter(|_| !listing.loading) else {
            return Task::none();
        };
        let Some(source) = self
            .sources
            .iter()
            .find(|s| s.source.id == listing.source_id)
            .cloned()
        else {
            return Task::none();
        };
        listing.loading = true;
        listing.error = None;

        let (kind, keyword, filters, generation) = (
            listing.kind,
            listing.keyword.clone(),
            listing.filters.clone(),
            listing.generation,
        );
        Task::perform(
            async move {
                match kind {
                    Capability::Search => {
                        book_core::api::search_books(&source, &keyword, &filters, page).await
                    }
                    Capability::Browse => {
                        book_core::api::browse_books(&source, &filters, page).await
                    }
                }
            },
            move |result| Message::ListingPageLoaded(generation, page, result),
        )
    }

    pub(super) fn update_listing(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::OpenBrowse => {
                self.show_filter_panel = false;
                self.start_listing(Capability::Browse, String::new())
            }
            Message::BrowseSection(filters) => {
                // The section's filters replace the user's; the filter sheet shows them.
                self.browse_filters = filters;
                self.show_filter_panel = false;
                self.start_listing(Capability::Browse, String::new())
            }
            Message::ToggleFilterPanel => {
                self.show_filter_panel = !self.show_filter_panel;
                Task::none()
            }
            Message::SetFilter(kind, id, value) => {
                self.filter_choices_mut(kind).insert(id, value);
                // A search option (e.g. "search in: author") reruns the current search.
                match &self.discover_listing {
                    Some(listing) if kind == Capability::Search && listing.kind == kind => {
                        let keyword = listing.keyword.clone();
                        self.start_listing(kind, keyword)
                    }
                    _ => Task::none(),
                }
            }
            Message::ToggleFilterOption(kind, id, value) => {
                let choices = self.filter_choices_mut(kind);
                let mut selected = match choices.remove(&id) {
                    Some(FilterValue::List(list)) => list,
                    _ => Vec::new(),
                };
                if let Some(pos) = selected.iter().position(|v| *v == value) {
                    selected.remove(pos);
                } else {
                    selected.push(value);
                }
                choices.insert(id, FilterValue::List(selected));
                Task::none()
            }
            Message::ResetFilters(kind) => {
                self.filter_choices_mut(kind).clear();
                Task::none()
            }
            Message::LoadMoreListing => self.load_next_listing_page(),
            Message::ListingPageLoaded(generation, page, result) => {
                let Some(listing) = self
                    .discover_listing
                    .as_mut()
                    .filter(|l| l.generation == generation)
                else {
                    return Task::none();
                };
                listing.loading = false;
                match result {
                    Ok(ResultsPage {
                        books,
                        has_next_page,
                    }) => {
                        // Skip books already listed, in case the site's pages overlap.
                        let new: Vec<_> = books
                            .into_iter()
                            .filter(|b| !listing.results.iter().any(|r| r.id == b.id))
                            .collect();
                        // A page that adds nothing would make "Load more" loop forever.
                        listing.next_page = (has_next_page && !new.is_empty()).then_some(page + 1);
                        let cover_tasks = Self::cover_download_tasks(&new);
                        listing.results.extend(new);
                        Task::batch(cover_tasks)
                    }
                    Err(err) => {
                        listing.error = Some(err);
                        Task::none()
                    }
                }
            }
            _ => Task::none(),
        }
    }

    /// Controls for the selected source's search filters, shown under the search bar.
    /// `None` when the source declares none.
    pub(super) fn render_search_filters(&self) -> Option<Element<'_, Message>> {
        let source = self.selected_source()?;
        let filters = source.config.filters(Capability::Search);
        if filters.is_empty() {
            return None;
        }
        let values = resolve_filters(filters, &self.search_filters);
        Some(
            row(filters
                .iter()
                .map(|f| filter_control(Capability::Search, f, &values)))
            .spacing(12)
            .align_y(Alignment::Center)
            .wrap()
            .into(),
        )
    }

    /// The full browse filter sheet, with Reset and Apply.
    pub(super) fn render_browse_filter_panel(&self) -> Element<'_, Message> {
        let Some(source) = self.selected_source() else {
            return text("").into();
        };
        let filters = source.config.filters(Capability::Browse);
        let values = resolve_filters(filters, &self.browse_filters);

        // Single choices sit side by side; option groups (genres...) get full width.
        let (compact, wide): (Vec<&Filter>, Vec<&Filter>) = filters
            .iter()
            .partition(|f| !matches!(f.kind, FilterKind::MultiSelect { .. }));

        let mut panel = column![
            row![
                bold_text(format!("Browse {}", source.source.name))
                    .size(17)
                    .color(theme::TEXT_SLATE_50),
                space_fill_x(),
                secondary_button("Reset", Message::ResetFilters(Capability::Browse)),
                primary_button("Apply", Message::OpenBrowse),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(16);

        if !compact.is_empty() {
            panel = panel.push(
                row(compact
                    .into_iter()
                    .map(|f| filter_control(Capability::Browse, f, &values)))
                .spacing(16)
                .wrap(),
            );
        }
        for f in wide {
            panel = panel.push(filter_control(Capability::Browse, f, &values));
        }

        scrollable(container(panel).padding(4)).into()
    }

    /// Results of the current listing, with its header and "Load more".
    pub(super) fn render_listing<'a>(
        &'a self,
        listing: &'a Listing,
        is_mobile: bool,
    ) -> Element<'a, Message> {
        let header: Element<'a, Message> = match listing.kind {
            Capability::Browse => {
                let summary = self
                    .selected_source()
                    .map(|s| browse_summary(s.config.filters(Capability::Browse), &listing.filters))
                    .unwrap_or_default();
                row![
                    text(summary).size(13).color(theme::TEXT_SLATE_400),
                    space_fill_x(),
                    secondary_button("Filters", Message::ToggleFilterPanel),
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .into()
            }
            Capability::Search => space_y(0.0).into(),
        };

        let footer: Option<Element<'a, Message>> = if listing.loading {
            Some(
                text(if listing.results.is_empty() {
                    "Loading..."
                } else {
                    "Loading more..."
                })
                .size(13)
                .color(theme::TEXT_SLATE_400)
                .into(),
            )
        } else if let Some(err) = &listing.error {
            Some(
                column![
                    bold_text(if listing.results.is_empty() {
                        "Couldn't load results"
                    } else {
                        "Couldn't load more"
                    })
                    .size(15)
                    .color(theme::ERROR_RED),
                    text(err).size(12).color(theme::TEXT_SLATE_300),
                ]
                .spacing(4)
                .into(),
            )
        } else if listing.next_page.is_some() && !listing.results.is_empty() {
            Some(secondary_button("Load more", Message::LoadMoreListing).into())
        } else {
            None
        };

        let body: Element<'a, Message> = if listing.results.is_empty() && footer.is_some() {
            // Nothing yet: show the loading or error state on its own.
            container(footer.unwrap_or_else(|| space_y(0.0).into()))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .into()
        } else {
            self.render_search_results_list(&listing.results, is_mobile, false, footer)
        };

        column![header, body].spacing(10).into()
    }
}

/// "Sorted by Rank · Completed · 2 genres": the non-default browse choices.
fn browse_summary(filters: &[Filter], values: &FilterValues) -> String {
    let mut parts = Vec::new();
    for f in filters {
        let Some(value) = values.get(&f.id) else {
            continue;
        };
        match (&f.kind, value) {
            (FilterKind::Select { options, .. }, FilterValue::Text(v)) => {
                let name = options.iter().find(|o| &o.value == v).map(|o| o.name.as_str());
                let is_first = parts.is_empty();
                match name {
                    // Always name the first select (usually the sort order).
                    Some(name) if is_first => parts.push(format!("{}: {name}", f.name)),
                    Some(name) if *value != f.default_value() => parts.push(name.to_string()),
                    _ => {}
                }
            }
            (FilterKind::MultiSelect { .. }, FilterValue::List(list)) if !list.is_empty() => {
                parts.push(format!("{} {}", list.len(), f.name.to_lowercase()))
            }
            (FilterKind::Toggle { .. }, FilterValue::Bool(true)) => parts.push(f.name.clone()),
            (FilterKind::Text { .. }, FilterValue::Text(t)) if !t.is_empty() => {
                parts.push(format!("{}: {t}", f.name))
            }
            _ => {}
        }
    }
    parts.join(" · ")
}

/// The control for one declared filter, labelled with its name.
fn filter_control<'a>(
    kind: Capability,
    filter: &'a Filter,
    values: &FilterValues,
) -> Element<'a, Message> {
    let id = filter.id.clone();
    let label = text(&filter.name).size(12).color(theme::TEXT_SLATE_400);
    let value = values.get(&filter.id).cloned().unwrap_or_else(|| filter.default_value());

    match &filter.kind {
        FilterKind::Select { options, .. } => {
            let choices: Vec<Choice> = options.iter().cloned().map(Choice).collect();
            let selected = match &value {
                FilterValue::Text(v) => choices.iter().find(|c| &c.0.value == v).cloned(),
                _ => None,
            };
            column![
                label,
                pick_list(choices, selected, move |c: Choice| {
                    Message::SetFilter(kind, id.clone(), FilterValue::Text(c.0.value))
                })
                .text_size(13)
                .padding(8),
            ]
            .spacing(4)
            .into()
        }
        FilterKind::MultiSelect { options, .. } => {
            let selected = match value {
                FilterValue::List(list) => list,
                _ => Vec::new(),
            };
            let chips = row(options.iter().map(|o| {
                let on = selected.contains(&o.value);
                button(text(&o.name).size(12).color(if on {
                    theme::TEXT_SLATE_50
                } else {
                    theme::TEXT_SLATE_300
                }))
                .on_press(Message::ToggleFilterOption(
                    kind,
                    filter.id.clone(),
                    o.value.clone(),
                ))
                .padding([4, 10])
                .style(move |_, status| chip_style(on, status))
                .into()
            }))
            .spacing(6)
            .wrap()
            .vertical_spacing(6);
            let heading = if selected.is_empty() {
                filter.name.clone()
            } else {
                format!("{} ({})", filter.name, selected.len())
            };
            column![text(heading).size(12).color(theme::TEXT_SLATE_400), chips]
                .spacing(6)
                .into()
        }
        FilterKind::Toggle { .. } => {
            let on = matches!(value, FilterValue::Bool(true));
            toggler(on)
                .label(&filter.name)
                .text_size(13)
                .on_toggle(move |on| Message::SetFilter(kind, id.clone(), FilterValue::Bool(on)))
                .into()
        }
        FilterKind::Text { placeholder, .. } => {
            let current = match value {
                FilterValue::Text(t) => t,
                _ => String::new(),
            };
            column![
                label,
                text_input(placeholder.as_deref().unwrap_or(""), &current)
                    .on_input(move |t| Message::SetFilter(kind, id.clone(), FilterValue::Text(t)))
                    .size(13)
                    .padding(8)
                    .width(Length::Fixed(200.0)),
            ]
            .spacing(4)
            .into()
        }
    }
}

fn chip_style(on: bool, status: button::Status) -> button::Style {
    button::Style {
        background: Some(iced::Background::Color(if on {
            theme::ACCENT_INDIGO_600
        } else if status == button::Status::Hovered {
            theme::BG_SLATE_750
        } else {
            theme::BG_SLATE_850
        })),
        border: iced::Border {
            color: if on {
                theme::ACCENT_INDIGO_500
            } else {
                theme::BORDER_SLATE_700
            },
            width: 1.0,
            radius: 14.0.into(),
        },
        ..Default::default()
    }
}

pub(super) fn primary_button(label: &str, on_press: Message) -> button::Button<'_, Message> {
    button(bold_text(label).size(12).color(theme::TEXT_SLATE_50))
        .on_press(on_press)
        .padding([7, 14])
        .style(|_, status| button::Style {
            background: Some(iced::Background::Color(if status == button::Status::Hovered {
                theme::ACCENT_INDIGO_600
            } else {
                theme::ACCENT_INDIGO_500
            })),
            border: iced::Border {
                radius: 6.0.into(),
                ..Default::default()
            },
            ..Default::default()
        })
}

pub(super) fn secondary_button(label: &str, on_press: Message) -> button::Button<'_, Message> {
    button(bold_text(label).size(12).color(theme::TEXT_SLATE_300))
        .on_press(on_press)
        .padding([7, 14])
        .style(|_, status| button::Style {
            background: Some(iced::Background::Color(if status == button::Status::Hovered {
                theme::BG_SLATE_750
            } else {
                theme::BG_SLATE_850
            })),
            border: iced::Border {
                color: theme::BORDER_SLATE_700,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..Default::default()
        })
}
