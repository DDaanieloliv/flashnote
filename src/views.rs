//! Maud templates for every page.

use chrono::{Datelike, Local, TimeZone};
use maud::{html, Html, DOCTYPE};

use crate::db::GlobalStats;
use crate::fsrs::Rating;
use crate::i18n::{format_duration, plural, Lang};
use crate::models::{
    Deck, DeckCounts, Media, Note, NoteContent, NoteListItem, NoteType, OcclusionMode, Shape,
    ShapeKind,
};
use crate::storage::BackupInfo;

// ---------------------------------------------------------------------------
// Shared view models
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ImageView {
    pub url: String,
    pub width: i64,
    pub height: i64,
}

pub enum ReviewContent {
    Basic {
        front: String,
        back: String,
    },
    ImageQa {
        question: String,
        question_image: Option<ImageView>,
        answer: String,
        answer_image: Option<ImageView>,
    },
    Occlusion {
        header: String,
        extra: String,
        image: ImageView,
        shapes: Vec<Shape>,
        mode: OcclusionMode,
        active_id: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub struct DeckFormValues {
    pub name: String,
    pub description: String,
    pub desired_retention: String,
    pub new_per_day: String,
    pub max_reviews_per_day: String,
    pub learning_steps: String,
    pub relearning_steps: String,
}

impl DeckFormValues {
    pub fn from_deck(d: &Deck) -> Self {
        Self {
            name: d.name.clone(),
            description: d.description.clone(),
            desired_retention: format!("{:.2}", d.desired_retention),
            new_per_day: d.new_per_day.to_string(),
            max_reviews_per_day: d.max_reviews_per_day.to_string(),
            learning_steps: d.learning_steps.clone(),
            relearning_steps: d.relearning_steps.clone(),
        }
    }
}

pub struct DeckDetailData {
    pub deck: Deck,
    pub counts: DeckCounts,
    pub notes: Vec<NoteListItem>,
    pub query: String,
    pub note_total: i64,
    pub settings_open: bool,
    pub settings_error: Option<String>,
    pub settings: DeckFormValues,
    pub now: i64,
}

pub struct ChooseTypeData {
    pub deck: Deck,
}

pub enum NoteViewerContent {
    Basic {
        front: String,
        back: String,
    },
    ImageQa {
        question: String,
        question_image: Option<Media>,
        answer: String,
        answer_image: Option<Media>,
    },
    Occlusion {
        header: String,
        extra: String,
        image: Option<Media>,
        mode: OcclusionMode,
        shape_count: usize,
    },
    Raw(String),
}

pub struct NoteViewerData {
    pub deck: Deck,
    pub total: usize,
    pub position: usize,
    pub note: Option<Note>,
    pub content: Option<NoteViewerContent>,
    pub card_count: i64,
    pub prev_id: Option<i64>,
    pub next_id: Option<i64>,
}

pub enum NoteEditorKind {
    Basic {
        front: String,
        back: String,
    },
    ImageQa {
        question: String,
        question_image: Option<Media>,
        answer: String,
        answer_image: Option<Media>,
    },
    Occlusion {
        image: Option<Media>,
        mode: OcclusionMode,
        header: String,
        extra: String,
        shapes: Vec<Shape>,
    },
}

pub struct NoteEditorData {
    pub deck_id: i64,
    pub deck_name: String,
    pub note_id: Option<i64>,
    pub note_type: NoteType,
    pub kind: NoteEditorKind,
    pub tags: String,
    pub error: Option<String>,
}

pub struct ReviewData {
    pub card_id: i64,
    pub deck_id: i64,
    pub deck_name: String,
    pub content: ReviewContent,
    pub show_answer: bool,
    pub previews: Vec<(Rating, String)>,
    pub counts: DeckCounts,
    pub can_undo: bool,
}

pub struct DoneData {
    pub deck_id: i64,
    pub deck_name: String,
    pub can_undo: bool,
    pub next_due: Option<i64>,
    pub now: i64,
    pub limit_new: bool,
    pub limit_reviews: bool,
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn truncate(s: &str, max: usize) -> String {
    let clean: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max {
        clean
    } else {
        let mut t: String = clean.chars().take(max).collect();
        t.push('…');
        t
    }
}

/// Relative due label ("Due now", "Due in 3 d", "Learning · due in 10 min").
pub fn due_label(lang: Lang, due: i64, now: i64, has_learning: bool) -> String {
    if due <= now {
        if has_learning {
            lang.t("card_state_learning_now").to_string()
        } else {
            lang.t("card_state_due_now").to_string()
        }
    } else {
        let d = format_duration(lang, due - now);
        if has_learning {
            format!("{} {}", lang.t("card_state_learning_in"), d)
        } else {
            format!("{} {}", lang.t("card_state_due_in"), d)
        }
    }
}

fn note_due_text(lang: Lang, item: &NoteListItem, now: i64) -> String {
    match item.next_due {
        Some(due) => due_label(lang, due, now, item.has_learning),
        None if item.has_new => lang.t("card_state_new").to_string(),
        None => "—".to_string(),
    }
}

fn note_preview(note: &Note, lang: Lang) -> (String, String) {
    match note.content() {
        Some(NoteContent::Basic(f)) => (truncate(&f.front, 140), truncate(&f.back, 100)),
        Some(NoteContent::ImageQa(f)) => {
            let q = if f.question.trim().is_empty() {
                lang.t("field_question_image").to_string()
            } else {
                truncate(&f.question, 140)
            };
            let a = if f.answer.trim().is_empty() {
                if f.answer_image.is_some() {
                    lang.t("field_answer_image").to_string()
                } else {
                    String::new()
                }
            } else {
                truncate(&f.answer, 100)
            };
            (q, a)
        }
        Some(NoteContent::Occlusion(f)) => {
            let n = plural(lang, f.shapes.len() as i64, "word_shape", "word_shapes");
            let q = if f.header.trim().is_empty() {
                format!("{} · {}", lang.t(f.mode.title_key()), n)
            } else {
                truncate(&f.header, 140)
            };
            (q, truncate(&f.extra, 100))
        }
        None => (note.note_type.as_str().to_string(), String::new()),
    }
}

// ---------------------------------------------------------------------------
// Open-book layout
// ---------------------------------------------------------------------------

/// A two-page spread (verso + recto) with an optional fold-out plate below.
/// Every screen of the program is composed as a leaf of one book:
/// verso carries the running title, recto carries the chapter, and both pages
/// have typed folios. A single-leaf spread is used for error pages.
pub struct BookSpread {
    pub chapter: String,
    pub folio: (&'static str, &'static str),
    pub left: Html,
    pub right: Html,
    pub plate: Option<Html>,
    pub owner: Option<Html>,
    pub deck: Option<String>,
    pub single: bool,
    pub cls: Option<&'static str>,
}

impl BookSpread {
    pub fn spread(chapter: impl Into<String>, folio: (&'static str, &'static str), left: Html, right: Html) -> Self {
        Self {
            chapter: chapter.into(),
            folio,
            left,
            right,
            plate: None,
            owner: None,
            deck: None,
            single: false,
            cls: None,
        }
    }

    pub fn single(chapter: impl Into<String>, content: Html) -> Self {
        Self {
            chapter: chapter.into(),
            folio: ("—", "—"),
            left: content,
            right: html! {},
            plate: None,
            owner: None,
            deck: None,
            single: true,
            cls: None,
        }
    }

    pub fn with_plate(mut self, plate: Html) -> Self {
        self.plate = Some(plate);
        self
    }

    pub fn with_owner(mut self, owner: Html) -> Self {
        self.owner = Some(owner);
        self
    }

    pub fn with_deck(mut self, deck_id: i64) -> Self {
        self.deck = Some(deck_id.to_string());
        self
    }

    pub fn with_class(mut self, class: &'static str) -> Self {
        self.cls = Some(class);
        self
    }
}

/// Ordered leaves of the volume, matching the typed folios (01–16).
/// Deck-scoped leaves (slots 1..=4) are skipped when there is no deck in context,
/// so from `/decks` the next edge turns straight to `/stats` (several leaves ahead).
const LEAF_SLOTS: usize = 8;

fn leaf_slot(path: &str) -> Option<usize> {
    let (path_only, query) = match path.split_once('?') {
        Some((p, q)) => (p, q),
        None => (path, ""),
    };
    let parts: Vec<&str> = path_only.split('/').filter(|s| !s.is_empty()).collect();
    match parts.as_slice() {
        ["decks"] => Some(0),
        ["decks", _] => Some(1),
        ["decks", _, "notes", "new"] => Some(if query.contains("type=") { 3 } else { 2 }),
        ["decks", _, "notes"] => Some(1),
        ["decks", _, "download"] => Some(1),
        ["decks", _, "review"] => Some(4),
        ["review", ..] => Some(4),
        ["notes", _, "edit"] => Some(3),
        ["stats"] => Some(5),
        ["storage", ..] => Some(6),
        ["import"] => Some(7),
        _ => None,
    }
}

fn deck_from_path(path: &str) -> Option<String> {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match parts.as_slice() {
        ["decks", id, ..] => Some((*id).to_string()),
        _ => None,
    }
}

fn leaf_url(slot: usize, deck: Option<&str>) -> Option<String> {
    match slot {
        0 => Some("/decks".to_string()),
        1..=4 => deck.map(|d| match slot {
            1 => format!("/decks/{d}"),
            2 => format!("/decks/{d}/notes/new"),
            3 => format!("/decks/{d}/notes/new?type=basic"),
            4 => format!("/decks/{d}/review"),
            _ => unreachable!(),
        }),
        5 => Some("/stats".to_string()),
        6 => Some("/storage".to_string()),
        7 => Some("/import".to_string()),
        _ => None,
    }
}

fn ordered_leaves(deck: Option<&str>) -> Vec<(usize, String)> {
    (0..LEAF_SLOTS)
        .filter(|slot| !(1..=4).contains(slot) || deck.is_some())
        .filter_map(|slot| leaf_url(slot, deck).map(|url| (slot, url)))
        .collect()
}

fn encode_leaves(leaves: &[(usize, String)]) -> String {
    leaves
        .iter()
        .map(|(slot, url)| format!("{slot}:{url}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Internet Archive BookReader-style leaf edges: vertical fore-edge strips flanking
/// the open spread, as wide as the thickness of the pages still unturned on that
/// side. Hovering reveals a hairline and a "Page N" label; clicking anywhere along
/// the strip jumps directly to the leaf under the cursor.
fn leaf_edge(lang: Lang, left: bool, leaves: &[(usize, String)], current: Option<usize>) -> Html {
    let side = if left { "left" } else { "right" };
    let covered: Vec<&(usize, String)> = match current {
        Some(slot) if left => leaves.iter().filter(|(s, _)| *s < slot).collect(),
        Some(slot) => leaves.iter().filter(|(s, _)| *s > slot).collect(),
        None => Vec::new(),
    };
    let count = covered.len();
    let widths = format!("--edge-leaves: {count};");
    if count == 0 || current.is_none() {
        return html! {
            div class=(format!("book-leaf-edge book-leaf-edge-{side}")) style=(widths) aria-hidden="true" {}
        };
    }
    let slots = covered
        .iter()
        .map(|(slot, _)| slot.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let urls = covered
        .iter()
        .map(|(_, url)| url.as_str())
        .collect::<Vec<_>>()
        .join(",");
    let nearest = if left {
        covered.last().unwrap()
    } else {
        covered.first().unwrap()
    };
    let distance = nearest.0.abs_diff(current.unwrap());
    let label = lang.t(if left { "book_prev_leaf" } else { "book_next_leaf" });
    html! {
        a class=(format!("book-leaf-edge book-leaf-edge-{side} is-turnable")) href=(nearest.1.as_str()) title=(label) aria-label=(label) data-book-edge=(if left { "prev" } else { "next" }) data-turn-distance=(distance) data-edge-slots=(slots) data-edge-urls=(urls) style=(widths) {
            div class="br-leaf-edges__bar" aria-hidden="true" {}
            div class="br-leaf-edges__label" aria-hidden="true" { (lang.t("book_edge_page")) }
        }
    }
}

fn running_head(lang: Lang, chapter: &str, recto: bool) -> Html {
    html! {
        div class="page-running-head" {
            @if recto {
                span class="running-chapter" { (chapter) }
                span class="running-rule" {}
                span class="running-title" title=(lang.t("app_tagline")) { "FlashNote" }
            } @else {
                span class="running-title" title=(lang.t("app_tagline")) { "FlashNote" }
                span class="running-rule" {}
                span class="running-chapter" { (chapter) }
            }
        }
    }
}

fn folio(number: &str, recto: bool) -> Html {
    html! {
        div class=(if recto { "page-folio is-recto" } else { "page-folio is-verso" }) aria-hidden="true" {
            "— " (number) " —"
        }
    }
}

pub fn layout(
    lang: Lang,
    title: &str,
    active: &str,
    next: &str,
    flash: Option<&str>,
    spread: BookSpread,
) -> Html {
    let next_enc = enc(next);
    let flash_msg = flash.and_then(|code| lang.flash(code));
    let chapter = spread.chapter;
    let deck = spread.deck.or_else(|| deck_from_path(next));
    let deck_ref = deck.as_deref();
    let slot = leaf_slot(next);
    let leaves = ordered_leaves(deck_ref);
    let prev_edge = leaf_edge(lang, true, &leaves, slot);
    let next_edge = leaf_edge(lang, false, &leaves, slot);
    let left_count = slot.map(|s| leaves.iter().filter(|(n, _)| *n < s).count()).unwrap_or(0);
    let right_count = slot.map(|s| leaves.iter().filter(|(n, _)| *n > s).count()).unwrap_or(0);
    let book_style = format!(
        "--edge-left-w: calc(var(--leaf-thickness) * {left_count}); --edge-right-w: calc(var(--leaf-thickness) * {right_count});"
    );
    let slot_str = slot.map(|s| s.to_string()).unwrap_or_default();
    let nav_distance = |target: &str| {
        slot.and_then(|s| leaf_slot(target).map(|t| s.abs_diff(t)))
            .unwrap_or(0)
    };
    let d_decks = nav_distance("/decks");
    let d_stats = nav_distance("/stats");
    let d_storage = nav_distance("/storage");
    let leaves_encoded = encode_leaves(&leaves);
    let book_class = match (spread.single, spread.cls) {
        (true, Some(c)) => format!("book is-single-leaf {c}"),
        (true, None) => "book is-single-leaf".to_string(),
        (false, Some(c)) => format!("book {c}"),
        (false, None) => "book".to_string(),
    };
    let book = if spread.single {
        html! {
            div class=(book_class) data-book-leaf=("") data-book-leaves=(leaves_encoded) style=(book_style) {
                (prev_edge)
                div class="book-spread is-single" {
                    section class="book-page is-verso is-single-page" {
                        (running_head(lang, &chapter, false))
                        div class="page-body" { (spread.left) }
                        (folio(spread.folio.0, false))
                    }
                }
                (next_edge)
            }
        }
    } else {
        html! {
            div class=(book_class) data-book-leaf=(slot_str) data-book-leaves=(leaves_encoded) style=(book_style) {
                (prev_edge)
                div class="book-spread" {
                    section class="book-page is-verso" {
                        (running_head(lang, &chapter, false))
                        div class="page-body" { (spread.left) }
                        (folio(spread.folio.0, false))
                    }
                    div class="book-spine" aria-hidden="true" {}
                    section class="book-page is-recto" {
                        (running_head(lang, &chapter, true))
                        div class="page-body" { (spread.right) }
                        (folio(spread.folio.1, true))
                    }
                    @if let Some(plate) = spread.plate {
                        div class="book-plate" {
                            (running_head(lang, &chapter, true))
                            div class="page-body" { (plate) }
                            (folio("PL. I", true))
                        }
                    }
                }
                (next_edge)
            }
        }
    };
    html! {
        (DOCTYPE)
        html lang=(lang.code()) {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                title { (title) " · FlashNote" }
                script { (Html::from_already_escaped("(function(){var t='light';try{var s=localStorage.getItem('fn-theme');if(s==='dark'||s==='light'){t=s;}else if(window.matchMedia&&window.matchMedia('(prefers-color-scheme: dark)').matches){t='dark';}}catch(e){}document.documentElement.setAttribute('data-theme',t);})();".to_string())) }
                link rel="stylesheet" href="/static/app.css";
                link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='6' fill='%231f1f1f'/%3E%3Cpath d='M8 9h16M8 16h16M8 23h10' stroke='%23ececec' stroke-width='2' stroke-linecap='round'/%3E%3C/svg%3E";
                script { (Html::from_already_escaped(format!("window.FN_I18N = {};", js_i18n(lang)))) }
                script src="/static/app.js" defer {}
            }
            body {
                header class="topbar" {
                    div class="topbar-inner" {
                        a class="brand" href="/decks" aria-label="FlashNote" {
                            span class="brand-mark" aria-hidden="true" {
                                svg viewBox="0 0 32 32" width="20" height="20" {
                                    path d="M7 8h18M7 16h18M7 24h12" stroke="currentColor" stroke-width="2.4" fill="none" stroke-linecap="round" {}
                                }
                            }
                            span class="brand-name" { "FlashNote" }
                            span class="brand-caret" aria-hidden="true" { "_" }
                        }
                        nav class="main-nav" aria-label="Main" {
                            a href="/decks" class=(if active == "decks" { "nav-link is-active" } else { "nav-link" }) data-turn-distance=(d_decks) { (lang.t("nav_decks")) }
                            a href="/stats" class=(if active == "stats" { "nav-link is-active" } else { "nav-link" }) data-turn-distance=(d_stats) { (lang.t("nav_stats")) }
                            a href="/storage" class=(if active == "storage" { "nav-link is-active" } else { "nav-link" }) data-turn-distance=(d_storage) { (lang.t("nav_storage")) }
                        }
                        div class="topbar-actions" {
                            button class="theme-toggle" type="button" data-theme-toggle aria-label=(lang.t("theme_toggle_hint")) title=(lang.t("theme_toggle_hint")) aria-pressed="false" {
                                svg class="theme-icon theme-icon-moon" viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
                                    path d="M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5z" {}
                                }
                                svg class="theme-icon theme-icon-sun" viewBox="0 0 24 24" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true" {
                                    circle cx="12" cy="12" r="4" {}
                                    path d="M12 2v2M12 20v2M4.93 4.93l1.41 1.41M17.66 17.66l1.41 1.41M2 12h2M20 12h2M4.93 19.07l1.41-1.41M17.66 6.34l1.41-1.41" {}
                                }
                                span class="theme-toggle-label theme-label-dark" { (lang.t("theme_dark")) }
                                span class="theme-toggle-label theme-label-light" { (lang.t("theme_light")) }
                            }
                            div class="lang-switch" aria-label=(lang.t("lang_label")) {
                                a href=(format!("/lang/en?next={}", next_enc)) class=(if lang == Lang::En { "lang-link is-active" } else { "lang-link" }) lang="en" { "EN" }
                                span class="lang-sep" { "/" }
                                a href=(format!("/lang/pt?next={}", next_enc)) class=(if lang == Lang::Pt { "lang-link is-active" } else { "lang-link" }) lang="pt-BR" { "PT" }
                            }
                        }
                    }
                }
                main class="page" {
                    @if let Some(msg) = flash_msg {
                        div class="alert alert-success" role="status" { (msg) }
                    }
                    @if let Some(owner) = spread.owner {
                        (owner)
                    }
                    (book)
                }
                footer class="site-footer" {
                    p { (lang.t("footer_line")) }
                }
            }
        }
    }
}

pub fn error_page(lang: Lang, next: &str, title: &str, message: &str) -> Html {
    let content = html! {
        section class="error-page card" {
            div class="error-code" { "!" }
            h1 { (title) }
            p class="sub" { (message) }
            a class="btn btn-primary" href="/decks" { (lang.t("go_home")) }
        }
    };
    layout(lang, title, "", next, None, BookSpread::single(lang.t("error"), content))
}

// ---------------------------------------------------------------------------
// Icons
// ---------------------------------------------------------------------------

fn icon_cards() -> Html {
    html! {
        svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
            rect x="7" y="3" width="12" height="15" rx="2" transform="rotate(8 13 10)" {}
            rect x="4" y="6" width="12" height="15" rx="2" {}
        }
    }
}

fn icon_image() -> Html {
    html! {
        svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
            rect x="3" y="4" width="18" height="16" rx="2" {}
            circle cx="8.5" cy="9.5" r="1.5" {}
            path d="M21 15l-5-5L5 20" {}
        }
    }
}

fn icon_occlusion() -> Html {
    html! {
        svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
            rect x="3" y="4" width="18" height="16" rx="2" {}
            rect x="6" y="8" width="6" height="5" rx="1" fill="currentColor" stroke="none" {}
            path d="M13 16l3-3 4 4" {}
        }
    }
}

fn type_icon(ty: NoteType) -> Html {
    match ty {
        NoteType::Basic => icon_cards(),
        NoteType::BasicReversed => html! {
            svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
                path d="M4 8h14M14 4l4 4-4 4M20 16H6M10 12l-4 4 4 4" {}
            }
        },
        NoteType::ImageQa => icon_image(),
        NoteType::ImageOcclusion => icon_occlusion(),
    }
}

fn tool_icon(name: &str) -> Html {
    match name {
        "select" => html! {
            svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
                path d="M5 3l14 8-6 2-2 6z" {}
            }
        },
        "rect" => html! {
            svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true" {
                rect x="4" y="6" width="16" height="12" rx="1.5" {}
            }
        },
        "ellipse" => html! {
            svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true" {
                ellipse cx="12" cy="12" rx="8" ry="6" {}
            }
        },
        "polygon" => html! {
            svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round" aria-hidden="true" {
                polygon points="12 3 21 9 18 19 6 19 3 9" {}
            }
        },
        "undo" => html! {
            svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
                path d="M9 14L4 9l5-5M4 9h10a6 6 0 010 12h-3" {}
            }
        },
        "trash" => html! {
            svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
                path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v6M14 11v6" {}
            }
        },
        _ => html! {
            svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true" {
                path d="M5 5l14 14M19 5L5 19" {}
            }
        },
    }
}

// ---------------------------------------------------------------------------
// Occlusion SVG
// ---------------------------------------------------------------------------

fn coord(v: f64) -> String {
    let n = (v.clamp(0.0, 1.0) * 1000.0).round();
    format!("{:.0}", n)
}

fn shape_element(shape: &Shape, class: &str) -> Html {
    match shape.kind {
        ShapeKind::Rect => {
            let (x, y, w, h) = (shape.x.unwrap_or(0.0), shape.y.unwrap_or(0.0), shape.w.unwrap_or(0.0), shape.h.unwrap_or(0.0));
            html! { rect class=(class) x=(coord(x)) y=(coord(y)) width=(coord(w)) height=(coord(h)) vector-effect="non-scaling-stroke" {} }
        }
        ShapeKind::Ellipse => {
            let (x, y, w, h) = (shape.x.unwrap_or(0.0), shape.y.unwrap_or(0.0), shape.w.unwrap_or(0.0), shape.h.unwrap_or(0.0));
            html! {
                ellipse class=(class)
                    cx=(coord(x + w / 2.0)) cy=(coord(y + h / 2.0))
                    rx=(coord(w / 2.0)) ry=(coord(h / 2.0))
                    vector-effect="non-scaling-stroke" {}
            }
        }
        ShapeKind::Polygon => {
            let pts = shape
                .points
                .as_ref()
                .map(|pts| {
                    pts.iter()
                        .map(|p| format!("{},{}", coord(p[0]), coord(p[1])))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            html! { polygon class=(class) points=(pts) vector-effect="non-scaling-stroke" {} }
        }
    }
}

/// Review SVG overlay. `revealed = false` hides regions; `true` shows outlines only.
pub fn occlusion_svg(
    shapes: &[Shape],
    mode: OcclusionMode,
    active_id: Option<&str>,
    revealed: bool,
) -> Html {
    html! {
        svg class=(if revealed { "occl-svg is-revealed" } else { "occl-svg is-hidden" })
            viewBox="0 0 1000 1000" preserveAspectRatio="none" aria-hidden="true" {
            @for shape in shapes {
                @let is_active = active_id == Some(shape.id.as_str());
                @if !revealed {
                    @match mode {
                        OcclusionMode::HideAllGuessOne => {
                            @if is_active {
                                (shape_element(shape, "occl-shape occl-mask is-active"))
                            } @else {
                                (shape_element(shape, "occl-shape occl-mask"))
                            }
                        }
                        OcclusionMode::HideOneGuessOne => {
                            @if is_active {
                                (shape_element(shape, "occl-shape occl-mask is-active"))
                            }
                        }
                        OcclusionMode::HideAllRevealAll => {
                            (shape_element(shape, "occl-shape occl-mask"))
                        }
                    }
                } @else {
                    @match mode {
                        OcclusionMode::HideAllGuessOne => {
                            @if is_active {
                                (shape_element(shape, "occl-shape occl-outline is-active"))
                            } @else {
                                (shape_element(shape, "occl-shape occl-outline is-muted"))
                            }
                        }
                        OcclusionMode::HideOneGuessOne => {
                            @if is_active {
                                (shape_element(shape, "occl-shape occl-outline is-active"))
                            }
                        }
                        OcclusionMode::HideAllRevealAll => {
                            (shape_element(shape, "occl-shape occl-outline"))
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Decks list
// ---------------------------------------------------------------------------

pub fn decks_page(
    lang: Lang,
    next: &str,
    flash: Option<&str>,
    decks: &[(Deck, DeckCounts)],
    form_name: &str,
    form_description: &str,
    error: Option<&str>,
) -> Html {
    let left = html! {
        div class="page-head" {
            div {
                h1 { (lang.t("decks_title")) }
                p class="sub" { (lang.t("decks_subtitle")) }
            }
            a class="deck-download" href="/import" { (lang.t("import_link")) }
        }
        @if let Some(err) = error {
            div class="alert alert-error" role="alert" { (err) }
        }
        @if decks.is_empty() {
            section class="empty-state card" {
                div class="empty-icon" { (icon_cards()) }
                h2 { (lang.t("no_decks_title")) }
                p { (lang.t("no_decks_body")) }
            }
        } @else {
            div class="deck-grid" {
                @for (deck, counts) in decks {
                    article class="deck-card card" {
                        div class="deck-card-head" {
                            h3 { a href=(format!("/decks/{}", deck.id)) { (deck.name) } }
                            @if counts.total > 0 && counts.due_now() == 0 {
                                span class="pill pill-calm" { (lang.t("all_caught_up")) }
                            }
                        }
                        @if !deck.description.is_empty() {
                            p class="deck-desc" { (truncate(&deck.description, 140)) }
                        }
                        div class="badge-row" {
                            span class="badge badge-new" title=(lang.t("deck_due_count_hint")) {
                                span class="badge-dot" {} (lang.t("badge_new")) strong { (counts.new_available) }
                            }
                            span class="badge badge-learning" title=(lang.t("deck_due_count_hint")) {
                                span class="badge-dot" {} (lang.t("badge_learning")) strong { (counts.learning_due) }
                            }
                            span class="badge badge-due" title=(lang.t("deck_due_count_hint")) {
                                span class="badge-dot" {} (lang.t("badge_due")) strong { (counts.review_due) }
                            }
                        }
                        div class="deck-card-foot" {
                            a class="btn btn-primary btn-sm" href=(format!("/decks/{}/review", deck.id)) { (lang.t("study")) }
                            a class="btn btn-ghost btn-sm" href=(format!("/decks/{}", deck.id)) { (lang.t("open_deck")) }
                            span class="deck-total" { (plural(lang, counts.total, "word_card", "word_cards")) }
                        }
                    }
                }
            }
        }
    };
    let right = html! {
        div class="margin-label" { (lang.t("book_contents")) }
        section class="panel new-deck-panel" id="new-deck" {
            div class="panel-head" {
                h2 { (lang.t("new_deck")) }
            }
            form method="post" action="/decks" class="form-grid" {
                div class="field" {
                    label for="deck-name" { (lang.t("deck_name")) }
                    input id="deck-name" name="name" type="text" value=(form_name) placeholder=(lang.t("deck_name_placeholder")) maxlength="120" required autocomplete="off";
                }
                div class="field" {
                    label for="deck-description" { (lang.t("deck_description")) }
                    textarea id="deck-description" name="description" rows="3" placeholder=(lang.t("deck_description_placeholder")) maxlength="2000" { (form_description) }
                }
                div class="form-actions" {
                    button class="btn btn-primary" type="submit" { (lang.t("create_deck")) }
                }
            }
        }
        section class="typed-note" {
            h3 { (lang.t("book_ledger")) }
            p { (lang.t("deck_due_count_hint")) " · " (lang.t("badge_new")) " / " (lang.t("badge_learning")) " / " (lang.t("badge_due")) }
        }
    };
    layout(lang, lang.t("decks_title"), "decks", next, flash,
        BookSpread::spread(lang.t("nav_decks"), ("01", "02"), left, right))
}

// ---------------------------------------------------------------------------
// Deck detail
// ---------------------------------------------------------------------------

fn note_row(lang: Lang, item: &NoteListItem, now: i64) -> Html {
    let note = &item.note;
    let (primary, secondary) = note_preview(note, lang);
    let tags = note.tag_list();
    let due_text = note_due_text(lang, item, now);
    html! {
        li class="note-row" {
            div class="note-main" {
                div class="note-top" {
                    span class="type-chip" { (note.note_type_title(lang)) }
                    span class="note-meta" {
                        (plural(lang, item.card_count, "word_card", "word_cards"))
                        " · " (lang.t("next_due_label")) ": " (due_text)
                    }
                }
                p class="note-primary" { (primary) }
                @if !secondary.is_empty() {
                    p class="note-secondary" { (secondary) }
                }
                @if !tags.is_empty() {
                    div class="tag-row" {
                        @for tag in &tags {
                            span class="tag" { "#" (tag) }
                        }
                    }
                }
            }
            div class="note-actions" {
                a class="btn btn-ghost btn-sm" href=(format!("/decks/{}/notes?note={}", note.deck_id, note.id)) { (lang.t("view_note")) }
                a class="btn btn-ghost btn-sm" href=(format!("/notes/{}/edit", note.id)) { (lang.t("edit_note")) }
                form method="post" action=(format!("/notes/{}/delete", note.id)) data-confirm=(lang.t("confirm_delete_note")) {
                    button class="btn btn-danger-ghost btn-sm" type="submit" { (lang.t("delete")) }
                }
            }
        }
    }
}

impl Note {
    fn note_type_title(&self, lang: Lang) -> &'static str {
        lang.t(self.note_type.title_key())
    }
}

pub fn deck_detail_page(
    lang: Lang,
    next: &str,
    flash: Option<&str>,
    data: &DeckDetailData,
) -> Html {
    let deck = &data.deck;
    let counts = &data.counts;
    let q = data.query.trim();
    let settings = &data.settings;
    let left = html! {
        a class="crumb" href="/decks" { "← " (lang.t("nav_decks")) }
        section class="deck-hero card" {
            div class="deck-hero-main" {
                div class="deck-hero-text" {
                    h1 { (deck.name) }
                    @if !deck.description.is_empty() {
                        p class="sub" { (deck.description) }
                    }
                }
                div class="deck-actions" {
                    a class="btn btn-primary" href=(format!("/decks/{}/review", deck.id)) {
                        (icon_review()) (lang.t("study_now"))
                    }
                    @if data.note_total > 0 {
                        a class="btn btn-outline" href=(format!("/decks/{}/notes", deck.id)) {
                            (icon_view()) (lang.t("view_notes"))
                        }
                    }
                    a class="btn btn-outline" href=(format!("/decks/{}/notes/new", deck.id)) { "+ " (lang.t("add_note")) }
                }
            }
            div class="stat-strip" {
                div class="stat stat-new" { span class="stat-num" { (counts.new_available) } span class="stat-label" { (lang.t("badge_new")) } }
                div class="stat stat-learning" { span class="stat-num" { (counts.learning_due) } span class="stat-label" { (lang.t("badge_learning")) } }
                div class="stat stat-due" { span class="stat-num" { (counts.review_due) } span class="stat-label" { (lang.t("badge_due")) } }
                div class="stat" { span class="stat-num" { (counts.total) } span class="stat-label" { (lang.t("badge_total")) } }
            }
            div class="deck-hero-foot" {
                a class="deck-download" href=(format!("/decks/{}/download", deck.id)) download title=(lang.t("deck_download_hint")) {
                    "↓ " (lang.t("deck_download"))
                }
                span class="deck-hero-sep" aria-hidden="true" { "·" }
                a class="deck-download" href=(format!("/import?deck={}", deck.id)) { (lang.t("import_merge_button")) }
            }
        }

        details class="panel settings-panel" id="settings" open[data.settings_open] {
            summary {
                span class="settings-summary-title" { (lang.t("deck_settings")) }
                span class="settings-chevron" aria-hidden="true" { "⌄" }
            }
            div class="details-body" {
                @if let Some(err) = &data.settings_error {
                    div class="alert alert-error" role="alert" { (err) }
                }
                form method="post" action=(format!("/decks/{}/edit", deck.id)) class="form-grid" {
                    div class="form-row two-col" {
                        div class="field" {
                            label for="set-name" { (lang.t("setting_name")) }
                            input id="set-name" name="name" type="text" value=(settings.name) maxlength="120" required;
                        }
                        div class="field" {
                            label for="set-desc" { (lang.t("setting_description")) }
                            input id="set-desc" name="description" type="text" value=(settings.description) maxlength="2000";
                        }
                    }
                    fieldset class="fieldset" {
                        legend { (lang.t("fsrs_section")) }
                        div class="form-row three-col" {
                            div class="field" {
                                label for="set-retention" { (lang.t("setting_retention")) }
                                input id="set-retention" name="desired_retention" type="number" min="0.70" max="0.99" step="0.01" value=(settings.desired_retention) required;
                                p class="help" { (lang.t("setting_retention_help")) }
                            }
                            div class="field" {
                                label for="set-new" { (lang.t("setting_new_per_day")) }
                                input id="set-new" name="new_per_day" type="number" min="0" max="9999" value=(settings.new_per_day) required;
                            }
                            div class="field" {
                                label for="set-reviews" { (lang.t("setting_reviews_per_day")) }
                                input id="set-reviews" name="max_reviews_per_day" type="number" min="0" max="99999" value=(settings.max_reviews_per_day) required;
                            }
                        }
                        div class="form-row two-col" {
                            div class="field" {
                                label for="set-learning" { (lang.t("setting_learning_steps")) }
                                input id="set-learning" name="learning_steps" type="text" value=(settings.learning_steps) required pattern="[0-9]+( *, *[0-9]+)*";
                                p class="help" { (lang.t("setting_learning_steps_help")) }
                            }
                            div class="field" {
                                label for="set-relearning" { (lang.t("setting_relearning_steps")) }
                                input id="set-relearning" name="relearning_steps" type="text" value=(settings.relearning_steps) required pattern="[0-9]+( *, *[0-9]+)*";
                                p class="help" { (lang.t("setting_relearning_steps_help")) }
                            }
                        }
                    }
                    div class="form-actions" {
                        button class="btn btn-primary" type="submit" { (lang.t("save_settings")) }
                    }
                }
                div class="danger-zone" {
                    h3 { (lang.t("danger_zone")) }
                    form method="post" action=(format!("/decks/{}/delete", deck.id)) data-confirm=(lang.t("confirm_delete_deck")) {
                        button class="btn btn-danger" type="submit" { (lang.t("delete_deck")) }
                    }
                }
            }
        }
    };
    let right = html! {
        div class="margin-label" { (lang.t("notes_section")) }
        section class="panel notes-panel" id="notes" {
            div class="panel-head" {
                h2 { (lang.t("notes_section")) }
                span class="count-pill" { (data.note_total) }
            }
            form class="search-bar" method="get" action=(format!("/decks/{}", deck.id)) {
                input type="search" name="q" value=(q) placeholder=(lang.t("search_notes_placeholder")) aria-label=(lang.t("search_notes_placeholder"));
                button class="btn btn-outline btn-sm" type="submit" { (lang.t("search")) }
                @if !q.is_empty() {
                    a class="btn btn-ghost btn-sm" href=(format!("/decks/{}", deck.id)) { (lang.t("cancel")) }
                }
            }
            @if data.notes.is_empty() {
                @if data.note_total == 0 {
                    div class="empty-state small" {
                        h3 { (lang.t("no_notes_title")) }
                        p { (lang.t("no_notes_body")) }
                        a class="btn btn-primary btn-sm" href=(format!("/decks/{}/notes/new", deck.id)) { "+ " (lang.t("add_note")) }
                    }
                } @else {
                    div class="empty-state small" { p { (lang.t("no_search_results")) } }
                }
            } @else {
                ul class="note-list" {
                    @for item in &data.notes {
                        (note_row(lang, item, data.now))
                    }
                }
            }
        }
    };
    layout(lang, &deck.name, "decks", next, flash,
        BookSpread::spread(&deck.name, ("03", "04"), left, right))
}

fn viewer_text_or_dash(text: &str) -> Html {
    if text.trim().is_empty() {
        html! { span class="viewer-empty" { "—" } }
    } else {
        html! { (text) }
    }
}

fn viewer_block(label: &str, text: &str) -> Html {
    html! {
        div class="viewer-block" {
            span class="viewer-kicker" { (label) }
            div class="viewer-text" { (viewer_text_or_dash(text)) }
        }
    }
}

fn viewer_title(lang: Lang, note: &Note) -> String {
    let (primary, _) = note_preview(note, lang);
    if primary.trim().is_empty() {
        note.note_type_title(lang).to_string()
    } else {
        truncate(&primary, 80)
    }
}

fn viewer_image_block(
    lang: Lang,
    label: &str,
    image: Option<&Media>,
    download_href: Option<String>,
    download_label: &str,
    empty_text: &str,
    extra_hint: Option<&str>,
) -> Html {
    html! {
        div class="viewer-image-block" {
            div class="viewer-image-head" {
                div class="viewer-image-title" {
                    @if !label.is_empty() {
                        span class="viewer-kicker" { (label) }
                    }
                    @if let Some(m) = image {
                        span class="viewer-image-meta" { (m.width) " × " (m.height) }
                    }
                }
                @if image.is_some() {
                    @if let Some(href) = download_href {
                        a class="btn btn-outline btn-sm" href=(href) download { (download_label) }
                    }
                }
            }
            @if let Some(m) = image {
                figure class="viewer-figure" {
                    img src=(m.url()) alt=(lang.t("image_alt")) loading="lazy" {}
                }
                @if let Some(h) = extra_hint {
                    p class="help viewer-image-hint" { (h) }
                }
            } @else {
                p class="help viewer-image-missing" { (empty_text) }
            }
        }
    }
}

fn viewer_details_panel(lang: Lang, note: &Note, content: &NoteViewerContent, card_count: i64) -> Html {
    let tags = note.tag_list();
    html! {
        section class="panel viewer-details" {
            div class="viewer-detail-row" {
                span class="viewer-kicker" { (lang.t("cards_in_note")) }
                span { (card_count) }
            }
            @if let NoteViewerContent::Occlusion { mode, shape_count, .. } = content {
                div class="viewer-detail-row" {
                    span class="viewer-kicker" { (lang.t("occlusion_mode_label")) }
                    span { (lang.t(mode.title_key())) }
                }
                div class="viewer-detail-row" {
                    span class="viewer-kicker" { (lang.t("shapes_label")) }
                    span { (*shape_count) }
                }
            }
            div class="viewer-detail-tags" {
                span class="viewer-kicker" { (lang.t("tags_label")) }
                @if tags.is_empty() {
                    span class="viewer-empty" { (lang.t("no_tags")) }
                } @else {
                    div class="tag-row" {
                        @for tag in &tags {
                            span class="tag" { "#" (tag) }
                        }
                    }
                }
            }
        }
    }
}

fn viewer_nav(lang: Lang, data: &NoteViewerData) -> Html {
    let note_url = |id: i64| format!("/decks/{}/notes?note={id}", data.deck.id);
    html! {
        nav class="viewer-nav" aria-label=(lang.t("note_viewer_title")) {
            @if let Some(prev) = data.prev_id {
                a class="btn btn-outline viewer-nav-link" href=(note_url(prev)) data-viewer-prev {
                    "← " (lang.t("previous_note"))
                }
            } @else {
                span class="btn btn-outline viewer-nav-link is-disabled" aria-disabled="true" {
                    "← " (lang.t("previous_note"))
                }
            }
            span class="viewer-position" { (data.position) " / " (data.total) }
            @if let Some(next) = data.next_id {
                a class="btn btn-primary viewer-nav-link" href=(note_url(next)) data-viewer-next {
                    (lang.t("next_note")) " →"
                }
            } @else {
                span class="btn btn-primary viewer-nav-link is-disabled" aria-disabled="true" {
                    (lang.t("next_note")) " →"
                }
            }
        }
    }
}

pub fn deck_notes_page(
    lang: Lang,
    next: &str,
    flash: Option<&str>,
    data: &NoteViewerData,
) -> Html {
    let deck = &data.deck;
    let deck_url = format!("/decks/{}", deck.id);
    let empty = data.note.is_none() || data.content.is_none();
    let page_title = match &data.note {
        Some(note) => viewer_title(lang, note),
        None => lang.t("note_viewer_title").to_string(),
    };

    let left = if let (Some(note), Some(content)) = (&data.note, &data.content) {
        let title = viewer_title(lang, note);
        let body = match content {
            NoteViewerContent::Basic { front, back } => html! {
                section class="panel viewer-panel" {
                    (viewer_block(lang.t("field_front"), front))
                    (viewer_block(lang.t("field_back"), back))
                }
            },
            NoteViewerContent::ImageQa { question, answer, .. } => html! {
                section class="panel viewer-panel" {
                    (viewer_block(lang.t("field_question"), question))
                    (viewer_block(lang.t("field_answer"), answer))
                }
            },
            NoteViewerContent::Occlusion { header, extra, .. } => html! {
                section class="panel viewer-panel" {
                    @if !header.trim().is_empty() {
                        (viewer_block(lang.t("occlusion_header"), header))
                    }
                    @if !extra.trim().is_empty() {
                        (viewer_block(lang.t("occlusion_extra"), extra))
                    }
                    @if header.trim().is_empty() && extra.trim().is_empty() {
                        div class="viewer-block" {
                            span class="viewer-kicker" { (lang.t("note_viewer_title")) }
                            p class="help" { (lang.t("occlusion_image_label")) " · " (lang.t(note.note_type.title_key())) }
                        }
                    }
                }
            },
            NoteViewerContent::Raw(raw) => html! {
                section class="panel viewer-panel" {
                    div class="viewer-block" {
                        span class="viewer-kicker" { (lang.t("note_viewer_title")) }
                        pre class="viewer-raw" { (raw) }
                    }
                }
            },
        };
        html! {
            a class="crumb" href=(deck_url) { "← " (deck.name) }
            div class="page-head viewer-head" {
                div {
                    p class="eyebrow viewer-eyebrow" {
                        (lang.t("note_viewer_title")) " · " (data.position) " / " (data.total)
                    }
                    h1 { (title) }
                    p class="sub" {
                        span class="type-chip" { (type_icon(note.note_type)) (lang.t(note.note_type.title_key())) }
                        @if data.card_count > 0 {
                            span class="viewer-dot" { "·" }
                            span { (plural(lang, data.card_count, "word_card", "word_cards")) }
                        }
                    }
                }
                div class="deck-actions" {
                    a class="btn btn-primary" href=(format!("/notes/{}/edit", note.id)) { (lang.t("edit_note")) }
                }
            }
            (body)
        }
    } else {
        html! {
            a class="crumb" href=(deck_url) { "← " (deck.name) }
            div class="page-head" {
                div {
                    h1 { (lang.t("notes_section")) }
                    p class="sub" { (deck.name) }
                }
            }
            section class="empty-state card" {
                div class="empty-icon" { (icon_cards()) }
                h2 { (lang.t("no_notes_title")) }
                p { (lang.t("no_notes_body")) }
                a class="btn btn-primary" href=(format!("/decks/{}/notes/new", deck.id)) {
                    "+ " (lang.t("add_note"))
                }
            }
        }
    };

    let right = if empty {
        html! {
            div class="margin-label" { (lang.t("book_contents")) }
            section class="typed-note" {
                h3 { (lang.t("notes_section")) }
                p { (lang.t("no_notes_body")) }
            }
        }
    } else {
        let note = data.note.as_ref().unwrap();
        let content = data.content.as_ref().unwrap();
        let images = match content {
            NoteViewerContent::Basic { .. } | NoteViewerContent::Raw(_) => html! {},
            NoteViewerContent::ImageQa { question_image, answer_image, .. } => html! {
                div class="margin-label" { (lang.t("images_label")) }
                section class="panel viewer-images" {
                    (viewer_image_block(
                        lang,
                        lang.t("field_question_image"),
                        question_image.as_ref(),
                        Some(format!("/notes/{}/image?slot=question", note.id)),
                        lang.t("download_question_image"),
                        lang.t("no_image"),
                        None,
                    ))
                    (viewer_image_block(
                        lang,
                        lang.t("field_answer_image"),
                        answer_image.as_ref(),
                        Some(format!("/notes/{}/image?slot=answer", note.id)),
                        lang.t("download_answer_image"),
                        lang.t("no_image"),
                        None,
                    ))
                }
            },
            NoteViewerContent::Occlusion { image, shape_count, .. } => {
                let has_shapes = *shape_count > 0;
                html! {
                    div class="margin-label" { (lang.t("occlusion_image_label")) }
                    section class="panel viewer-images" {
                        (viewer_image_block(
                            lang,
                            "",
                            image.as_ref(),
                            None,
                            "",
                            lang.t("image_unavailable"),
                            Some(lang.t("note_view_unoccluded_hint")),
                        ))
                        @if image.is_some() {
                            div class="viewer-downloads" {
                                a class="btn btn-primary btn-sm" href=(format!("/notes/{}/image", note.id)) download {
                                    (lang.t("download_image"))
                                }
                                @if has_shapes {
                                    a class="btn btn-outline btn-sm" href=(format!("/notes/{}/image?occluded=1", note.id)) download {
                                        (lang.t("download_image_occluded"))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        };
        html! {
            (images)
            div class="margin-label" { (lang.t("note_details")) }
            (viewer_details_panel(lang, note, content, data.card_count))
            (viewer_nav(lang, data))
        }
    };

    layout(
        lang,
        &page_title,
        "decks",
        next,
        flash,
        BookSpread::spread(lang.t("note_viewer_title"), ("03", "04"), left, right).with_deck(deck.id),
    )
}

fn icon_view() -> Html {
    html! {
        svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
            path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7-10-7-10-7z" {}
            circle cx="12" cy="12" r="3" {}
        }
    }
}

fn icon_review() -> Html {
    html! {
        svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" {
            path d="M8 5l11 7-11 7z" {}
        }
    }
}

// ---------------------------------------------------------------------------
// Choose note type
// ---------------------------------------------------------------------------

pub fn choose_type_page(lang: Lang, next: &str, flash: Option<&str>, data: &ChooseTypeData) -> Html {
    let deck = &data.deck;
    let left = html! {
        a class="crumb" href=(format!("/decks/{}", deck.id)) { "← " (deck.name) }
        div class="page-head" {
            div {
                h1 { (lang.t("new_note_title")) }
                p class="sub" { (lang.t("choose_type")) }
            }
        }
        section class="typed-note" {
            h3 { (lang.t("book_contents")) }
            p { (lang.t("choose_type")) " · " (deck.name) }
        }
    };
    let right = html! {
        div class="margin-label" { (lang.t("choose_type")) }
        div class="type-grid" {
            @for ty in NoteType::ALL {
                a class="type-card card" href=(format!("/decks/{}/notes/new?type={}", deck.id, ty.as_str())) {
                    span class="type-icon" { (type_icon(ty)) }
                    div class="type-card-body" {
                        h2 { (lang.t(ty.title_key())) }
                        p { (lang.t(ty.desc_key())) }
                    }
                    span class="type-arrow" aria-hidden="true" { "→" }
                }
            }
        }
    };
    layout(lang, lang.t("new_note_title"), "decks", next, flash,
        BookSpread::spread(lang.t("new_note_title"), ("05", "06"), left, right))
}

// ---------------------------------------------------------------------------
// Note editor
// ---------------------------------------------------------------------------

fn image_widget(lang: Lang, name: &str, label: &str, media: Option<&Media>, form_id: Option<&str>) -> Html {
    html! {
        div class="image-field" data-image-field=(name)
            data-label-empty=(lang.t("upload_image")) data-label-replace=(lang.t("replace_image")) {
            span class="field-label" { (label) }
            @if let Some(fid) = form_id {
                input type="hidden" name=(name) form=(fid) value=(media.map(|m| m.id.as_str()).unwrap_or("")) class="image-id-input";
            } @else {
                input type="hidden" name=(name) value=(media.map(|m| m.id.as_str()).unwrap_or("")) class="image-id-input";
            }
            div class="image-preview" hidden[media.is_none()] {
                @if let Some(m) = media {
                    img src=(m.url()) alt=(lang.t("image_alt")) {}
                    button type="button" class="btn btn-ghost btn-xs image-remove" { (lang.t("remove_image")) }
                } @else {
                    img src="" alt="" {}
                    button type="button" class="btn btn-ghost btn-xs image-remove" { (lang.t("remove_image")) }
                }
            }
            div class="image-upload-row" {
                label class="btn btn-outline btn-sm image-pick" {
                    input type="file" class="image-file-input" accept="image/png,image/jpeg,image/webp,image/gif";
                    span class="image-pick-label" {
                        @if media.is_some() { (lang.t("replace_image")) } @else { (lang.t("upload_image")) }
                    }
                }
                span class="upload-status" role="status" {}
            }
            p class="upload-error" role="alert" hidden {}
            p class="help" { (lang.t("upload_hint")) }
        }
    }
}

fn occlusion_editor(lang: Lang, kind: &NoteEditorKind) -> Html {
    let (image, mode, header, extra, shapes) = match kind {
        NoteEditorKind::Occlusion {
            image,
            mode,
            header,
            extra,
            shapes,
        } => (image, *mode, header.as_str(), extra.as_str(), shapes.as_slice()),
        _ => (
            &None,
            OcclusionMode::HideAllGuessOne,
            "",
            "",
            &[][..],
        ),
    };
    let shapes_json = serde_json::to_string(shapes).unwrap_or_else(|_| "[]".to_string());
    html! {
        section class="occl-editor" id="occlusion-editor" data-editor="occlusion" {
            input type="hidden" name="image_id" id="occl-image-id" value=(image.as_ref().map(|m| m.id.as_str()).unwrap_or(""));
            input type="hidden" name="shapes_json" id="occl-shapes-json" value=(shapes_json);

            div class="occl-toolbar" {
                div class="tool-group" role="toolbar" aria-label=(lang.t("occlusion_editor_title")) {
                    button type="button" class="tool-btn is-active" data-tool="select" title=(lang.t("tool_select")) {
                        (tool_icon("select")) span { (lang.t("tool_select")) }
                    }
                    button type="button" class="tool-btn" data-tool="rect" title=(lang.t("tool_rect")) {
                        (tool_icon("rect")) span { (lang.t("tool_rect")) }
                    }
                    button type="button" class="tool-btn" data-tool="ellipse" title=(lang.t("tool_ellipse")) {
                        (tool_icon("ellipse")) span { (lang.t("tool_ellipse")) }
                    }
                    button type="button" class="tool-btn" data-tool="polygon" title=(lang.t("tool_polygon")) {
                        (tool_icon("polygon")) span { (lang.t("tool_polygon")) }
                    }
                }
                div class="tool-group tool-group-right" {
                    button type="button" class="tool-btn" data-action="undo" disabled { (tool_icon("undo")) span { (lang.t("tool_undo")) } }
                    button type="button" class="tool-btn" data-action="delete" disabled { (tool_icon("trash")) span { (lang.t("tool_delete")) } }
                    button type="button" class="tool-btn tool-danger" data-action="clear" disabled { (tool_icon("clear")) span { (lang.t("tool_clear")) } }
                }
            }

            div class="occl-layout" {
                div class="occl-main" {
                    div class="occl-stage" id="occl-stage" data-empty=(if image.is_none() { "true" } else { "false" }) {
                        div class="occl-canvas" id="occl-canvas" hidden[image.is_none()] {
                            img id="occl-image" class="occl-image" src=(image.as_ref().map(|m| m.url()).unwrap_or_default())
                                alt=(lang.t("image_alt")) draggable="false" {}
                            svg id="occl-svg" class="occl-svg occl-editor-svg" viewBox="0 0 1000 1000"
                                preserveAspectRatio="none" data-tool="select" {}
                        }
                        div class="occl-empty" id="occl-empty" hidden[image.is_some()] {
                            div class="occl-empty-icon" { (icon_image()) }
                            p class="occl-empty-title" { (lang.t("editor_empty")) }
                            label class="btn btn-primary" {
                                input type="file" id="occl-file" class="visually-hidden" accept="image/png,image/jpeg,image/webp,image/gif";
                                span { (lang.t("upload_image")) }
                            }
                            p class="help" { (lang.t("drop_hint")) " · " (lang.t("upload_hint")) }
                        }
                        div class="occl-busy" id="occl-busy" hidden {
                            span class="spinner" aria-hidden="true" {}
                            span { (lang.t("uploading")) }
                        }
                    }
                    p class="upload-error occl-error" id="occl-error" role="alert" hidden {}
                    div class="occl-below" {
                        label class="btn btn-outline btn-sm occl-replace" id="occl-replace-wrap" hidden[image.is_none()] {
                            input type="file" id="occl-replace-file" class="visually-hidden" accept="image/png,image/jpeg,image/webp,image/gif";
                            span { (lang.t("replace_image")) }
                        }
                        p class="editor-hint" id="occl-hint" { (lang.t("hint_select")) }
                    }
                }
                aside class="occl-side" {
                    div class="field" {
                        span class="field-label" { (lang.t("occlusion_mode_label")) }
                        div class="mode-options" {
                            @for m in OcclusionMode::ALL {
                                label class="mode-option" {
                                    input type="radio" name="mode" value=(m.as_str()) checked[m == mode];
                                    span class="mode-option-body" {
                                        strong { (lang.t(m.title_key())) }
                                        span class="help" { (lang.t(m.desc_key())) }
                                    }
                                }
                            }
                        }
                    }
                    div class="field" {
                        label for="occl-header" { (lang.t("occlusion_header")) }
                        input id="occl-header" name="header" type="text" value=(header) placeholder=(lang.t("occlusion_header_placeholder")) maxlength="20000" autocomplete="off";
                    }
                    div class="field" {
                        label for="occl-extra" { (lang.t("occlusion_extra")) }
                        textarea id="occl-extra" name="extra" rows="3" placeholder=(lang.t("occlusion_extra_placeholder")) maxlength="20000" { (extra) }
                    }
                    div class="shapes-panel" {
                        div class="shapes-head" {
                            span { (lang.t("shapes_label")) }
                            span class="count-pill" id="occl-shape-count" { (shapes.len()) }
                        }
                        ul class="shape-list" id="occl-shape-list" {}
                        p class="help" { (lang.t("cards_generated_hint")) }
                    }
                }
            }
            p class="help occl-edit-hint" { (lang.t("edit_keeps_schedule_hint")) }
        }
    }
}

fn js_i18n(lang: Lang) -> String {
    let keys = [
        "js_uploading",
        "js_upload_failed",
        "js_drop_here",
        "js_selected_shape",
        "js_no_selection",
        "js_confirm_clear",
        "js_polygon_need_points",
        "js_unsupported_image",
        "js_image_ready",
        "js_image_too_large",
        "js_too_many_shapes",
        "hint_select",
        "hint_rect",
        "hint_ellipse",
        "hint_polygon",
        "tool_rect",
        "tool_ellipse",
        "tool_polygon",
        "tool_select",
        "shapes_empty",
        "book_turning",
        "book_edge_page",
    ];
    let mut map = serde_json::Map::new();
    for k in keys {
        map.insert(k.to_string(), serde_json::Value::String(lang.t(k).to_string()));
    }
    let json = serde_json::Value::Object(map).to_string();
    json.replace('<', "\\u003c")
}

pub fn note_editor_page(
    lang: Lang,
    next: &str,
    flash: Option<&str>,
    data: &NoteEditorData,
) -> Html {
    let ty = data.note_type;
    let is_edit = data.note_id.is_some();
    let action = match data.note_id {
        Some(id) => format!("/notes/{id}/edit"),
        None => format!("/decks/{}/notes/new", data.deck_id),
    };
    let title = if is_edit {
        lang.t("edit_note_title")
    } else {
        lang.t("new_note_title")
    };
    let submit_label = if is_edit {
        lang.t("save_note")
    } else {
        lang.t("create_note")
    };
    let is_occlusion = matches!(data.kind, NoteEditorKind::Occlusion { .. });

    let head = html! {
        a class="crumb" href=(format!("/decks/{}", data.deck_id)) { "← " (data.deck_name) }
        div class="page-head" {
            div {
                h1 { (title) }
                p class="sub" {
                    span class="type-chip" { (type_icon(ty)) (lang.t(ty.title_key())) }
                    " · " (lang.t(ty.desc_key()))
                }
            }
        }
        @if let Some(err) = &data.error {
            div class="alert alert-error" role="alert" { (err) }
        }
        @if is_edit {
            p class="hint-banner" { (lang.t("note_type_locked_hint")) }
        }
    };

    let spread = if is_occlusion {
        let tags = html! {
            div class="field tags-field" {
                label for="field-tags" { (lang.t("field_tags")) }
                input id="field-tags" name="tags" type="text" value=(data.tags) placeholder=(lang.t("field_tags_placeholder")) maxlength="2000" autocomplete="off";
                p class="help" { (lang.t("field_tags_help")) }
            }
        };
        let plate = html! {
            form id="note-form" method="post" action=(action) class="note-form" data-note-type=(ty.as_str()) {
                input type="hidden" name="note_type" value=(ty.as_str());
                (occlusion_editor(lang, &data.kind))
                section class="panel note-fields" {
                    (tags)
                    div class="form-actions" {
                        button class="btn btn-primary" type="submit" { (submit_label) }
                        a class="btn btn-ghost" href=(format!("/decks/{}", data.deck_id)) { (lang.t("cancel")) }
                    }
                }
            }
        };
        let left = html! {
            (head)
            section class="typed-note" {
                h3 { (lang.t("occlusion_editor_title")) }
                p { (lang.t("cards_generated_hint")) }
            }
        };
        let right = html! {
            div class="margin-label" { (lang.t("book_editor_guide")) }
            section class="typed-note guide-list" {
                h3 { (lang.t("book_editor_guide")) }
                p { (lang.t("hint_select")) }
                p { (lang.t("hint_rect")) " " (lang.t("hint_ellipse")) " " (lang.t("hint_polygon")) }
                p { (lang.t("edit_keeps_schedule_hint")) }
            }
            script src="/static/occlusion-editor.js" defer {}
        };
        BookSpread::spread(title, ("07", "08"), left, right).with_plate(plate).with_deck(data.deck_id)
    } else {
        let (owner_label, front_fields, back_fields) = match &data.kind {
            NoteEditorKind::Basic { front, back } => (
                lang.t("field_front"),
                html! {
                    div class="field" {
                        label for="field-front" { (lang.t("field_front")) }
                        textarea id="field-front" name="front" form="note-form" rows="6" placeholder=(lang.t("placeholder_front")) maxlength="20000" required { (front) }
                    }
                },
                html! {
                    div class="field" {
                        label for="field-back" { (lang.t("field_back")) }
                        textarea id="field-back" name="back" form="note-form" rows="6" placeholder=(lang.t("placeholder_back")) maxlength="20000" required { (back) }
                    }
                },
            ),
            NoteEditorKind::ImageQa {
                question,
                question_image,
                answer,
                answer_image,
            } => (
                lang.t("field_question"),
                html! {
                    div class="field" {
                        label for="field-question" { (lang.t("field_question")) }
                        textarea id="field-question" name="question" form="note-form" rows="4" placeholder=(lang.t("placeholder_question")) maxlength="20000" { (question) }
                    }
                    (image_widget(lang, "question_image", lang.t("field_question_image"), question_image.as_ref(), Some("note-form")))
                },
                html! {
                    div class="field" {
                        label for="field-answer" { (lang.t("field_answer")) }
                        textarea id="field-answer" name="answer" form="note-form" rows="4" placeholder=(lang.t("placeholder_answer")) maxlength="20000" { (answer) }
                    }
                    (image_widget(lang, "answer_image", lang.t("field_answer_image"), answer_image.as_ref(), Some("note-form")))
                },
            ),
            NoteEditorKind::Occlusion { .. } => unreachable!(),
        };
        let owner = html! {
            form id="note-form" method="post" action=(action) class="note-form" data-note-type=(ty.as_str()) {
                input type="hidden" name="note_type" value=(ty.as_str());
            }
        };
        let left = html! {
            (head)
            div class="margin-label" { (owner_label) }
            section class="panel note-fields" { (front_fields) }
        };
        let right = html! {
            div class="margin-label" { (lang.t(if matches!(data.kind, NoteEditorKind::Basic { .. }) { "field_back" } else { "field_answer" })) }
            section class="panel note-fields" {
                (back_fields)
                div class="field tags-field" {
                    label for="field-tags" { (lang.t("field_tags")) }
                    input id="field-tags" name="tags" form="note-form" type="text" value=(data.tags) placeholder=(lang.t("field_tags_placeholder")) maxlength="2000" autocomplete="off";
                    p class="help" { (lang.t("field_tags_help")) }
                }
                div class="form-actions" {
                    button class="btn btn-primary" type="submit" form="note-form" { (submit_label) }
                    a class="btn btn-ghost" href=(format!("/decks/{}", data.deck_id)) { (lang.t("cancel")) }
                }
            }
        };
        BookSpread::spread(title, ("07", "08"), left, right).with_owner(owner).with_deck(data.deck_id)
    };
    layout(lang, title, "decks", next, flash, spread)
}

// ---------------------------------------------------------------------------
// Review
// ---------------------------------------------------------------------------

fn occl_frame(image: &ImageView, svg: Html) -> Html {
    let ratio = if image.width > 0 && image.height > 0 {
        Some(image.width as f64 / image.height as f64)
    } else {
        None
    };
    let style = ratio
        .map(|r| format!("--occl-ratio: {r:.6};"))
        .unwrap_or_default();
    html! {
        @if let Some(_) = ratio {
            div class="occl-frame is-sized" style=(style) {
                img src=(image.url) alt="" draggable="false" width=(image.width) height=(image.height) {}
                (svg)
            }
        } @else {
            div class="occl-frame" {
                img src=(image.url) alt="" draggable="false" {}
                (svg)
            }
        }
    }
}

pub fn review_page(lang: Lang, next: &str, flash: Option<&str>, data: &ReviewData) -> Html {
    let show = data.show_answer;
    let reveal_url = format!("/review/{}?show=1", data.card_id);
    let is_occlusion = matches!(&data.content, ReviewContent::Occlusion { .. });
    let question_has_image = matches!(
        &data.content,
        ReviewContent::ImageQa { question_image: Some(_), .. }
    );
    let answer_has_image = matches!(
        &data.content,
        ReviewContent::ImageQa { answer_image: Some(_), .. }
    );

    let question = match &data.content {
        ReviewContent::Basic { front, .. } => html! {
            section class="review-section review-question" {
                span class="section-label" { (lang.t("review_question_label")) }
                div class="card-text" { (front) }
            }
        },
        ReviewContent::ImageQa { question, question_image, .. } => html! {
            section class="review-section review-question" {
                span class="section-label" { (lang.t("review_question_label")) }
                @if !question.is_empty() {
                    div class="card-text" { (question) }
                }
                @if let Some(img) = question_image {
                    div class="card-image" { img src=(img.url) alt=(lang.t("image_alt")) {} }
                }
            }
        },
        ReviewContent::Occlusion { image, shapes, mode, active_id, .. } => {
            html! {
                section class="review-section review-question occl-review" {
                    (occl_frame(image, occlusion_svg(shapes, *mode, active_id.as_deref(), show)))
                }
            }
        }
    };

    let answer = match &data.content {
        ReviewContent::Basic { back, .. } => html! {
            section class="review-section review-answer" {
                span class="section-label" { (lang.t("review_answer_label")) }
                div class="card-text" { (back) }
            }
        },
        ReviewContent::ImageQa { answer, answer_image, .. } => html! {
            section class="review-section review-answer" {
                span class="section-label" { (lang.t("review_answer_label")) }
                @if !answer.is_empty() {
                    div class="card-text" { (answer) }
                }
                @if let Some(img) = answer_image {
                    div class="card-image" { img src=(img.url) alt=(lang.t("image_alt")) {} }
                }
            }
        },
        ReviewContent::Occlusion { extra, .. } => {
            if !extra.is_empty() {
                html! {
                    section class="review-section review-answer" {
                        span class="section-label" { (lang.t("review_answer_label")) }
                        div class="card-text" { (extra) }
                    }
                }
            } else {
                html! {}
            }
        }
    };

    let occlusion_meta = match &data.content {
        ReviewContent::Occlusion { header, .. } => Some(html! {
            div class="occl-review-meta" {
                @if !header.is_empty() {
                    div class="card-text occl-header" { (header) }
                }
                div class="badge-row compact" {
                    span class="badge badge-new" { span class="badge-dot" {} (lang.t("badge_new")) strong { (data.counts.new_available) } }
                    span class="badge badge-learning" { span class="badge-dot" {} (lang.t("badge_learning")) strong { (data.counts.learning_due) } }
                    span class="badge badge-due" { span class="badge-dot" {} (lang.t("badge_due")) strong { (data.counts.review_due) } }
                }
                @if data.can_undo {
                    form method="post" action="/review/undo" class="undo-form" data-undo-form {
                        input type="hidden" name="next" value=(next);
                        button class="btn btn-ghost btn-sm" type="submit" title=(lang.t("review_undo_hint")) {
                            (tool_icon("undo")) span { (lang.t("review_undo")) } kbd { "U" }
                        }
                    }
                }
            }
        }),
        _ => None,
    };

    let left = if is_occlusion {
        html! {
            div class="review-top occl-left-top" {
                a class="crumb" href=(format!("/decks/{}", data.deck_id)) { "← " (data.deck_name) }
            }
            article class="review-card card book-leaf-card occl-review-card has-image" data-review-card data-show-answer=(if show { "true" } else { "false" }) {
                (question)
            }
        }
    } else {
        html! {
        div class="review-top" {
            div class="review-nav" {
                a class="crumb" href=(format!("/decks/{}", data.deck_id)) { "← " (data.deck_name) }
                div class="badge-row compact" {
                    span class="badge badge-new" { span class="badge-dot" {} (lang.t("badge_new")) strong { (data.counts.new_available) } }
                    span class="badge badge-learning" { span class="badge-dot" {} (lang.t("badge_learning")) strong { (data.counts.learning_due) } }
                    span class="badge badge-due" { span class="badge-dot" {} (lang.t("badge_due")) strong { (data.counts.review_due) } }
                }
            }
            div class="review-tools" {
                @if data.can_undo {
                    form method="post" action="/review/undo" class="undo-form" data-undo-form {
                        input type="hidden" name="next" value=(next);
                        button class="btn btn-ghost btn-sm" type="submit" title=(lang.t("review_undo_hint")) {
                            (tool_icon("undo")) span { (lang.t("review_undo")) } kbd { "U" }
                        }
                    }
                }
                a class="btn btn-ghost btn-sm" href=(format!("/decks/{}", data.deck_id)) { (lang.t("back_to_deck")) }
            }
        }
        article class=(if question_has_image { "review-card card book-leaf-card has-image" } else { "review-card card book-leaf-card" }) data-review-card data-show-answer=(if show { "true" } else { "false" }) {
            (question)
            @if !show && !matches!(&data.content, ReviewContent::Occlusion { .. }) {
                div class="review-reveal" {
                    a class="btn btn-primary btn-wide" id="show-answer-btn" href=(reveal_url) {
                        (lang.t("show_answer")) kbd { "Space" }
                    }
                    p class="key-hint" { (lang.t("review_keyboard_hint_question")) }
                }
            }
        }
        }
    };

    let right = if show {
        html! {
            @if let Some(meta) = occlusion_meta {
                (meta)
            }
            article class=(if answer_has_image { "review-card card book-leaf-card has-image" } else { "review-card card book-leaf-card" }) {
                (answer)
                form method="post" action=(format!("/review/{}/answer", data.card_id)) id="rating-form" class="rating-form" {
                    div class="rating-row" {
                        @for (rating, label_key, css, kbd) in [
                            (Rating::Again, "rating_again", "rate-again", "1"),
                            (Rating::Hard, "rating_hard", "rate-hard", "2"),
                            (Rating::Good, "rating_good", "rate-good", "3"),
                            (Rating::Easy, "rating_easy", "rate-easy", "4"),
                        ] {
                            @let preview = data.previews.iter().find(|(r, _)| *r == rating).map(|(_, p)| p.as_str()).unwrap_or("");
                            button type="submit" name="rating" value=(rating.as_i64()) class=(format!("rate-btn {}", css)) {
                                kbd class="rate-key" { (kbd) }
                                span class="rate-name" { (lang.t(label_key)) }
                                span class="rate-interval" { (preview) }
                            }
                        }
                    }
                    p class="key-hint" { (lang.t("review_keyboard_hint_answer")) }
                }
            }
        }
    } else {
        html! {
            @if let Some(meta) = occlusion_meta {
                (meta)
            }
            a class="book-unturned" href=(reveal_url) aria-label=(lang.t("review_reveal_answer")) {
                span class="book-unturned-icon" aria-hidden="true" { "*" }
                span class="book-unturned-text" { (lang.t("review_reveal_answer")) }
                span class="key-hint" { (lang.t("review_keyboard_hint_question")) }
            }
        }
    };

    let chapter = format!("{} · {}", lang.t("review_label"), data.deck_name);
    let spread_cls = match (is_occlusion, question_has_image, show) {
        (true, _, _) => "is-review is-occl-review has-left-image",
        (false, true, true) => "is-review has-left-image is-answer-shown",
        (false, true, false) => "is-review has-left-image",
        (false, false, _) => "is-review",
    };
    let spread = BookSpread::spread(chapter.clone(), ("09", "10"), left, right)
        .with_deck(data.deck_id)
        .with_class(spread_cls);
    layout(lang, &chapter, "decks", next, flash, spread)
}

pub fn done_page(lang: Lang, next: &str, flash: Option<&str>, data: &DoneData) -> Html {
    let left = html! {
        a class="crumb" href=(format!("/decks/{}", data.deck_id)) { "← " (data.deck_name) }
        section class="done-card card" {
            div class="done-icon" aria-hidden="true" {
                svg viewBox="0 0 24 24" width="34" height="34" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" {
                    path d="M4 12.5l5 5L20 6.5" {}
                }
            }
            h1 { (lang.t("review_done_title")) }
            p class="sub" { (lang.t("review_done_body")) }
            @if data.limit_new {
                p class="notice" { (lang.t("review_done_more_new")) }
            }
            @if data.limit_reviews {
                p class="notice" { (lang.t("review_done_more_reviews")) }
            }
            @if let Some(due) = data.next_due {
                @if due > data.now {
                    p class="next-due" { (lang.t("next_card_due")) " " (format_duration(lang, due - data.now)) }
                }
            }
        }
    };
    let right = html! {
        div class="margin-label" { (lang.t("book_end_of_chapter")) }
        section class="typed-note" {
            h3 { (lang.t("book_end_of_chapter")) }
            p { (data.deck_name) }
        }
        div class="done-actions" {
            a class="btn btn-primary" href=(format!("/decks/{}", data.deck_id)) { (lang.t("back_to_deck")) }
            @if data.can_undo {
                form method="post" action="/review/undo" {
                    input type="hidden" name="next" value=(format!("/decks/{}/review", data.deck_id));
                    button class="btn btn-outline" type="submit" { (lang.t("review_undo")) }
                }
            }
        }
    };
    layout(lang, lang.t("review_done_title"), "decks", next, flash,
        BookSpread::spread(lang.t("review_done_title"), ("09", "10"), left, right).with_deck(data.deck_id))
}

// ---------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------

fn day_label(date: &chrono::NaiveDate) -> String {
    format!("{:02}/{:02}", date.day(), date.month())
}

pub fn stats_page(lang: Lang, next: &str, flash: Option<&str>, stats: &GlobalStats) -> Html {
    let max_day = stats.days.iter().map(|d| d.total).max().unwrap_or(0).max(1);
    let has_reviews = stats.days.iter().any(|d| d.total > 0);
    let retention_text = match stats.retention_30d {
        Some(r) => format!("{:.0}%", r * 100.0),
        None => "—".to_string(),
    };
    let left = html! {
        div class="page-head" {
            div {
                h1 { (lang.t("stats_title")) }
                p class="sub" { (lang.t("stats_subtitle")) }
            }
        }
        section class="stat-cards" {
            div class="stat-card card" {
                span class="stat-card-label" { (lang.t("stat_total_cards")) }
                strong class="stat-card-num" { (stats.total_cards) }
            }
            div class="stat-card card" {
                span class="stat-card-label" { (lang.t("stat_due_now")) }
                strong class="stat-card-num" { (stats.due_now) }
            }
            div class="stat-card card" {
                span class="stat-card-label" { (lang.t("stat_new_available")) }
                strong class="stat-card-num" { (stats.new_available) }
            }
            div class="stat-card card" {
                span class="stat-card-label" { (lang.t("stat_reviews_today")) }
                strong class="stat-card-num" { (stats.reviews_today) }
            }
            div class="stat-card card" {
                span class="stat-card-label" { (lang.t("stat_retention_30d")) }
                strong class="stat-card-num" { (retention_text) }
                @if stats.retention_30d.is_none() {
                    span class="stat-card-help" { (lang.t("stats_retention_na")) }
                } @else {
                    span class="stat-card-help" { (lang.t("stat_retention_help")) }
                }
            }
        }
        section class="typed-note" {
            h3 { (lang.t("book_ledger")) }
            p { (lang.t("stats_subtitle")) }
        }
    };
    let right = html! {
        div class="margin-label" { (lang.t("stats_last_14_days")) }
        section class="panel chart-panel" {
            div class="panel-head" {
                h2 { (lang.t("stats_last_14_days")) }
                div class="chart-legend" {
                    span class="legend-item" { span class="legend-dot dot-correct" {} (lang.t("stats_legend_correct")) }
                    span class="legend-item" { span class="legend-dot dot-again" {} (lang.t("stats_legend_again")) }
                }
            }
            @if !has_reviews {
                div class="empty-state small" { p { (lang.t("stats_no_reviews")) } }
            } @else {
                div class="bar-chart" role="img" aria-label=(lang.t("stats_last_14_days")) {
                    @for day in &stats.days {
                        @let h = (day.total as f64 / max_day as f64 * 100.0).max(if day.total > 0 { 4.0 } else { 0.0 });
                        @let correct_pct = if day.total > 0 { day.correct as f64 / day.total as f64 * 100.0 } else { 0.0 };
                        @let title = format!("{} · {} {}", day_label(&day.date), day.correct, lang.t("stats_bar_title"));
                        div class="bar-col" title=(title) {
                            span class="bar-count" { @if day.total > 0 { (day.total) } }
                            div class="bar-track" {
                                @if day.total > 0 {
                                    div class="bar-total" style=(format!("height:{:.1}%", h)) {
                                        div class="bar-again" style=(format!("height:{:.1}%", 100.0 - correct_pct)) {}
                                        div class="bar-correct" style=(format!("height:{:.1}%", correct_pct)) {}
                                    }
                                } @else {
                                    div class="bar-empty" {}
                                }
                            }
                            span class="bar-label" { (day_label(&day.date)) }
                        }
                    }
                }
            }
        }

        section class="panel decks-table-panel" {
            div class="panel-head" { h2 { (lang.t("stats_by_deck")) } }
            @if stats.per_deck.is_empty() {
                div class="empty-state small" { p { (lang.t("stats_deck_empty")) } }
            } @else {
                div class="table-wrap" {
                    table class="decks-table" {
                        thead {
                            tr {
                                th { (lang.t("nav_decks")) }
                                th class="num" { (lang.t("stats_cards_column")) }
                                th class="num" { (lang.t("badge_new")) }
                                th class="num" { (lang.t("badge_learning")) }
                                th class="num" { (lang.t("badge_due")) }
                                th {}
                            }
                        }
                        tbody {
                            @for (deck, counts) in &stats.per_deck {
                                tr {
                                    td { a class="deck-link" href=(format!("/decks/{}", deck.id)) { (deck.name) } }
                                    td class="num" { (counts.total) }
                                    td class="num" { (counts.new_available) }
                                    td class="num" { (counts.learning_due) }
                                    td class="num" { (counts.review_due) }
                                    td class="num" { a class="btn btn-ghost btn-xs" href=(format!("/decks/{}/review", deck.id)) { (lang.t("study")) } }
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    layout(lang, lang.t("stats_title"), "stats", next, flash,
        BookSpread::spread(lang.t("stats_title"), ("11", "12"), left, right))
}


// ---------------------------------------------------------------------------
// Storage & backups
// ---------------------------------------------------------------------------

pub struct StorageData {
    pub backups: Vec<BackupInfo>,
    pub db_size: u64,
    pub media_count: i64,
    pub media_bytes: u64,
    pub data_dir: String,
    pub backup_dir: String,
    pub interval_hours: u64,
    pub cloud_enabled: bool,
    pub cloud_prefix: String,
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", bytes, UNITS[unit])
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
}

fn format_timestamp(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| ts.to_string())
}

pub fn storage_page(lang: Lang, next: &str, flash: Option<&str>, data: &StorageData) -> Html {
    let schedule = if data.interval_hours == 0 {
        lang.t("storage_schedule_off").to_string()
    } else {
        lang.t("storage_schedule_hours")
            .replace("%s", &data.interval_hours.to_string())
    };
    let media_line = format!(
        "{} · {}",
        plural(lang, data.media_count, "word_file", "word_files"),
        human_bytes(data.media_bytes)
    );
    let left = html! {
        div class="page-head" {
            div {
                h1 { (lang.t("storage_title")) }
                p class="sub" { (lang.t("storage_subtitle")) }
            }
            form method="post" action="/storage/backup" {
                button class="btn btn-primary" type="submit" { (lang.t("storage_backup_now")) }
            }
        }

        section class="storage-grid" {
            div class="panel" {
                div class="panel-head" {
                    h2 { (lang.t("storage_overview_title")) }
                }
                dl class="storage-facts" {
                    div {
                        dt { (lang.t("storage_data_dir")) }
                        dd class="mono" { (data.data_dir) }
                    }
                    div {
                        dt { (lang.t("storage_db_size")) }
                        dd { (human_bytes(data.db_size)) }
                    }
                    div {
                        dt { (lang.t("storage_media_stats")) }
                        dd { (media_line) }
                    }
                    div {
                        dt { (lang.t("storage_backup_dir")) }
                        dd class="mono" { (data.backup_dir) }
                    }
                    div {
                        dt { (lang.t("storage_schedule")) }
                        dd { (schedule) }
                    }
                }
            }

            div class="panel" {
                div class="panel-head" {
                    h2 { (lang.t("storage_cloud_title")) }
                }
                @if data.cloud_enabled {
                    p class="help" { (lang.t("storage_cloud_enabled")) }
                    p class="storage-prefix" {
                        span { (lang.t("storage_cloud_prefix")) ": " }
                        code class="mono" { (data.cloud_prefix) }
                    }
                    div class="btn-row" {
                        form method="post" action="/storage/cloud/sync" {
                            button class="btn btn-primary" type="submit" { (lang.t("storage_cloud_upload")) }
                        }
                        form method="post" action="/storage/cloud/pull" data-confirm=(lang.t("storage_cloud_pull_confirm")) {
                            button class="btn" type="submit" { (lang.t("storage_cloud_pull")) }
                        }
                    }
                } @else {
                    p class="help" { (lang.t("storage_cloud_disabled")) }
                }
            }
        }

    };
    let right = html! {
        div class="margin-label" { (lang.t("storage_backups_title")) }
        section class="panel storage-backups-panel" {
            div class="panel-head" {
                div {
                    h2 { (lang.t("storage_backups_title")) }
                    p class="help" { (lang.t("storage_backups_subtitle")) }
                }
            }
            @if data.backups.is_empty() {
                div class="empty-state small" {
                    p { (lang.t("storage_no_backups")) }
                }
            } @else {
                div class="table-wrap" {
                    table class="backups-table" {
                        thead {
                            tr {
                                th { (lang.t("storage_filename")) }
                                th { (lang.t("storage_created")) }
                                th class="num" { (lang.t("storage_size")) }
                                th { (lang.t("storage_sha")) }
                                th { (lang.t("storage_actions")) }
                            }
                        }
                        tbody {
                            @for backup in &data.backups {
                                tr {
                                    td {
                                        span class="backup-name mono" { (backup.filename) }
                                    }
                                    td data-label=(lang.t("storage_created")) { (format_timestamp(backup.created_at)) }
                                    td class="num" data-label=(lang.t("storage_size")) { (human_bytes(backup.size)) }
                                    td data-label=(lang.t("storage_sha")) {
                                        @if let Some(sha) = &backup.sha256 {
                                            code class="sha mono" title=(sha) { (sha) }
                                            span class="sha-hint" { (lang.t("storage_verify_ok")) }
                                        } @else {
                                            span class="help" { "—" }
                                        }
                                    }
                                    td {
                                        div class="backup-actions" {
                                            a class="btn btn-ghost btn-xs" href=(format!("/storage/download/{}", enc(&backup.filename))) {
                                                (lang.t("storage_download"))
                                            }
                                            form method="post" action=(format!("/storage/restore/{}", enc(&backup.filename))) data-confirm=(lang.t("storage_confirm_restore")) {
                                                button class="btn btn-ghost btn-xs" type="submit" { (lang.t("storage_restore")) }
                                            }
                                            form method="post" action=(format!("/storage/delete/{}", enc(&backup.filename))) data-confirm=(lang.t("storage_confirm_delete")) {
                                                button class="btn btn-ghost btn-xs btn-danger-text" type="submit" { (lang.t("storage_delete")) }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            div class="storage-restore" {
                h3 { (lang.t("storage_restore_upload")) }
                p class="help" { (lang.t("storage_restore_hint")) }
                form class="storage-upload-form" method="post" action="/storage/restore" enctype="multipart/form-data" data-confirm=(lang.t("storage_confirm_restore")) {
                    input type="file" name="archive" accept=".zip,application/zip" required;
                    button class="btn" type="submit" { (lang.t("storage_restore")) }
                }
            }
        }
    };
    layout(lang, lang.t("storage_title"), "storage", next, flash,
        BookSpread::spread(lang.t("storage_title"), ("13", "14"), left, right))
}

// ---------------------------------------------------------------------------
// Import
// ---------------------------------------------------------------------------

pub struct ImportSummary {
    pub deck_id: i64,
    pub notes_added: usize,
    pub notes_skipped: usize,
    pub cards_added: usize,
    pub images_added: usize,
}

pub struct ImportPageData<'a> {
    pub decks: &'a [Deck],
    pub selected_deck: Option<i64>,
    pub name: &'a str,
    pub error: Option<&'a str>,
    pub report: Option<&'a ImportSummary>,
}

pub fn import_page(
    lang: Lang,
    next: &str,
    flash: Option<&str>,
    data: &ImportPageData<'_>,
) -> Html {
    let left = html! {
        div class="page-head" {
            div {
                h1 { (lang.t("import_title")) }
                p class="sub" { (lang.t("import_subtitle")) }
            }
        }
        @if let Some(err) = data.error {
            div class="alert alert-error" role="alert" { (err) }
        }
        @if let Some(report) = data.report {
            section class="panel import-report" {
                div class="panel-head" {
                    h2 { (lang.t("import_done_title")) }
                }
                dl class="storage-facts" {
                    div {
                        dt { (lang.t("import_result_notes")) }
                        dd { (report.notes_added) }
                    }
                    div {
                        dt { (lang.t("import_result_skipped")) }
                        dd { (report.notes_skipped) }
                    }
                    div {
                        dt { (lang.t("import_result_cards")) }
                        dd { (report.cards_added) }
                    }
                    div {
                        dt { (lang.t("import_result_images")) }
                        dd { (report.images_added) }
                    }
                }
                div class="btn-row" {
                    a class="btn btn-primary btn-sm" href=(format!("/decks/{}", report.deck_id)) { (lang.t("import_open_deck")) }
                    a class="btn btn-outline btn-sm" href="/import" { (lang.t("import_another")) }
                }
            }
        }
        section class="panel import-panel" {
            div class="panel-head" {
                h2 { (lang.t("import_title")) }
            }
            form class="form-grid import-form" method="post" action="/import" enctype="multipart/form-data" {
                div class="field" {
                    label for="import-file" { (lang.t("import_file_label")) }
                    input id="import-file" name="file" type="file" required
                        accept=".zip,.apkg,.colpkg,.csv,.tsv,.md,.markdown,text/csv,text/markdown,application/zip,application/octet-stream";
                    p class="help" { (lang.t("import_file_hint")) }
                }
                div class="field" {
                    label for="import-deck" { (lang.t("import_target_label")) }
                    select id="import-deck" name="deck_id" {
                        option value="" selected[data.selected_deck.is_none()] { (lang.t("import_target_new")) }
                        @for deck in data.decks {
                            option value=(deck.id) selected[data.selected_deck == Some(deck.id)] {
                                (lang.t("import_merge_into")) (deck.name)
                            }
                        }
                    }
                }
                div class="field" {
                    label for="import-name" { (lang.t("import_name_label")) }
                    input id="import-name" name="name" type="text" value=(data.name)
                        maxlength="120" placeholder=(lang.t("import_name_placeholder")) autocomplete="off";
                    p class="help" { (lang.t("import_name_help")) }
                }
                div class="form-actions" {
                    button class="btn btn-primary" type="submit" { (lang.t("import_submit")) }
                }
            }
        }
    };
    let right = html! {
        div class="margin-label" { (lang.t("import_formats_title")) }
        section class="panel import-guide" {
            div class="panel-head" {
                h2 { (lang.t("import_formats_title")) }
            }
            div class="import-format-list" {
                article class="import-format-item" {
                    h3 { (lang.t("import_format_deck_title")) }
                    p { (lang.t("import_format_deck_body")) }
                }
                article class="import-format-item" {
                    h3 { (lang.t("import_format_anki_title")) }
                    p { (lang.t("import_format_anki_body")) }
                }
                article class="import-format-item" {
                    h3 { (lang.t("import_format_csv_title")) }
                    p { (lang.t("import_format_csv_body")) }
                }
                article class="import-format-item" {
                    h3 { (lang.t("import_format_markdown_title")) }
                    p { (lang.t("import_format_markdown_body")) }
                }
            }
            div class="import-safety" {
                h3 { (lang.t("import_limits_title")) }
                p { (lang.t("import_limits_body")) }
            }
        }
    };
    layout(lang, lang.t("import_title"), "import", next, flash,
        BookSpread::spread(lang.t("import_title"), ("15", "16"), left, right))
}
