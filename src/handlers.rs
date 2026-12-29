//! HTTP handlers: forms, pages, media uploads, review flow.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{Multipart, OriginalUri, Path, Query, State};
use axum::http::header::{self, LOCATION, SET_COOKIE};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Form;
use parking_lot::Mutex;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::db;
use crate::import::{self, ImportMode};
use crate::fsrs::{self, Rating};
use crate::storage::{BackupInfo, Storage};
use crate::i18n::{format_duration, Lang};
use crate::models::{
    self, normalize_tags, template_keys, validate_occlusion_fields, BasicFields, Deck,
    DeckCounts, ImageQaFields, Media, Note, NoteContent, NoteType, OcclusionFields, OcclusionMode,
    Shape, MAX_TEXT_LEN,
};
use crate::views::{
    self, ChooseTypeData, DeckDetailData, DeckFormValues, DoneData, ImageView, NoteEditorData,
    NoteEditorKind, ReviewContent, ReviewData,
};

const MAX_UPLOAD_BYTES: usize = 15 * 1024 * 1024;

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Mutex<Connection>>,
    pub media_dir: Arc<PathBuf>,
    pub storage: Arc<Storage>,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

pub struct AppError {
    status: StatusCode,
    lang: Lang,
    next: String,
    title_key: &'static str,
    message_key: &'static str,
}

impl AppError {
    fn db(lang: Lang, next: &str, err: impl std::fmt::Display) -> Self {
        eprintln!("[flashnote] database error: {err}");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            lang,
            next: next.to_string(),
            title_key: "error",
            message_key: "error_db",
        }
    }

    fn msg(lang: Lang, next: &str, status: StatusCode, message_key: &'static str) -> Self {
        Self {
            status,
            lang,
            next: next.to_string(),
            title_key: "error",
            message_key,
        }
    }

    fn not_found(lang: Lang, next: &str, message_key: &'static str) -> Self {
        Self::msg(lang, next, StatusCode::NOT_FOUND, message_key)
    }

    fn storage(lang: Lang, next: &str, err: impl std::fmt::Display) -> Self {
        eprintln!("[flashnote] storage error: {err}");
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            lang,
            next: next.to_string(),
            title_key: "error",
            message_key: "error_storage",
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let title = self.lang.t(self.title_key);
        let message = self.lang.t(self.message_key);
        (
            self.status,
            Html(views::error_page(self.lang, &self.next, title, message).into_string()),
        )
            .into_response()
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn current_next(uri: &Uri) -> String {
    uri.path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/decks".to_string())
}

fn flash_from(q: &HashMap<String, String>) -> Option<&str> {
    q.get("flash").map(|s| s.as_str())
}

fn html_response(markup: maud::Html) -> Response {
    Html(markup.into_string()).into_response()
}

fn redirect(location: impl Into<String>) -> Response {
    let loc = location.into();
    Redirect::to(&loc).into_response()
}

fn opt_id(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn lookup_media(conn: &Connection, raw: &str) -> Option<Media> {
    let id = raw.trim();
    if id.is_empty() {
        return None;
    }
    db::get_media(conn, id).ok().flatten()
}

fn standalone_media(conn: &Connection, raw: &str, lang: Lang, next: &str) -> Result<Option<Media>, AppError> {
    let Some(id) = opt_id(raw) else {
        return Ok(None);
    };
    match db::get_media(conn, &id) {
        Ok(Some(m)) => Ok(Some(m)),
        Ok(None) => Err(AppError::not_found(lang, next, "err_media_not_found")),
        Err(e) => Err(AppError::db(lang, next, e)),
    }
}

fn load_choice(conn: &Connection, raw: Option<&String>) -> Option<Media> {
    raw.and_then(|s| lookup_media(conn, s))
}

// ---------------------------------------------------------------------------
// Forms
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
pub struct DeckCreateForm {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Deserialize, Default)]
pub struct DeckEditForm {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub desired_retention: String,
    #[serde(default)]
    pub new_per_day: String,
    #[serde(default)]
    pub max_reviews_per_day: String,
    #[serde(default)]
    pub learning_steps: String,
    #[serde(default)]
    pub relearning_steps: String,
}

impl DeckEditForm {
    fn to_values(&self) -> DeckFormValues {
        DeckFormValues {
            name: self.name.clone(),
            description: self.description.clone(),
            desired_retention: self.desired_retention.clone(),
            new_per_day: self.new_per_day.clone(),
            max_reviews_per_day: self.max_reviews_per_day.clone(),
            learning_steps: self.learning_steps.clone(),
            relearning_steps: self.relearning_steps.clone(),
        }
    }
}

#[derive(Deserialize, Default)]
pub struct NoteForm {
    #[serde(default)]
    pub note_type: String,
    #[serde(default)]
    pub front: String,
    #[serde(default)]
    pub back: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub question_image: String,
    #[serde(default)]
    pub answer: String,
    #[serde(default)]
    pub answer_image: String,
    #[serde(default)]
    pub image_id: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub extra: String,
    #[serde(default)]
    pub shapes_json: String,
    #[serde(default)]
    pub tags: String,
}

#[derive(Deserialize, Default)]
pub struct AnswerForm {
    #[serde(default)]
    pub rating: i64,
}

#[derive(Deserialize, Default)]
pub struct UndoForm {
    #[serde(default)]
    pub next: String,
}

// ---------------------------------------------------------------------------
// Decks list
// ---------------------------------------------------------------------------

fn decks_list(
    conn: &Connection,
    now: i64,
    today_start: i64,
) -> rusqlite::Result<Vec<(Deck, DeckCounts)>> {
    let mut out = Vec::new();
    for deck in db::list_decks(conn)? {
        let counts = db::deck_counts(conn, &deck, now, today_start)?;
        out.push((deck, counts));
    }
    Ok(out)
}

pub async fn decks_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let flash = flash_from(&q);
    let now = now_ts();
    let today = db::today_start();
    let conn = state.db.lock();
    let decks = decks_list(&conn, now, today).map_err(|e| AppError::db(lang, &next, e))?;
    Ok(html_response(views::decks_page(
        lang, &next, flash, &decks, "", "", None,
    )))
}

pub async fn create_deck(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Form(form): Form<DeckCreateForm>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let validated = models::validate_deck_form(
        &form.name,
        &form.description,
        "0.9",
        "20",
        "200",
        "1, 10",
        "10",
    );
    let now = now_ts();
    let today = db::today_start();
    let conn = state.db.lock();
    match validated {
        Ok(v) => {
            let id = db::create_deck(&conn, &v, now).map_err(|e| AppError::db(lang, &next, e))?;
            Ok(redirect(format!("/decks/{id}?flash=deck_created")))
        }
        Err(key) => {
            let decks = decks_list(&conn, now, today).map_err(|e| AppError::db(lang, &next, e))?;
            let page = views::decks_page(
                lang,
                &next,
                None,
                &decks,
                &form.name,
                &form.description,
                Some(lang.t(key)),
            );
            Ok((StatusCode::UNPROCESSABLE_ENTITY, Html(page.into_string())).into_response())
        }
    }
}

// ---------------------------------------------------------------------------
// Deck detail & settings
// ---------------------------------------------------------------------------

fn load_deck_detail(
    conn: &Connection,
    deck_id: i64,
    query: &str,
    now: i64,
    today_start: i64,
    settings_open: bool,
    settings_error: Option<String>,
    settings_override: Option<DeckFormValues>,
) -> rusqlite::Result<Option<DeckDetailData>> {
    let Some(deck) = db::get_deck(conn, deck_id)? else {
        return Ok(None);
    };
    let counts = db::deck_counts(conn, &deck, now, today_start)?;
    let notes = db::list_notes(conn, deck_id, query)?;
    let note_total = db::count_notes(conn, deck_id)?;
    let settings = settings_override.unwrap_or_else(|| DeckFormValues::from_deck(&deck));
    Ok(Some(DeckDetailData {
        deck,
        counts,
        notes,
        query: query.to_string(),
        note_total,
        settings_open,
        settings_error,
        settings,
        now,
    }))
}

fn render_deck_detail(
    conn: &Connection,
    deck_id: i64,
    lang: Lang,
    next: &str,
    flash: Option<&str>,
    query: &str,
    now: i64,
    today_start: i64,
    settings_open: bool,
    settings_error: Option<String>,
    settings_override: Option<DeckFormValues>,
    status: StatusCode,
) -> Result<Response, AppError> {
    let data = load_deck_detail(
        conn,
        deck_id,
        query,
        now,
        today_start,
        settings_open,
        settings_error,
        settings_override,
    )
    .map_err(|e| AppError::db(lang, next, e))?
    .ok_or_else(|| AppError::not_found(lang, next, "err_deck_not_found"))?;
    let page = views::deck_detail_page(lang, next, flash, &data);
    Ok((status, Html(page.into_string())).into_response())
}

pub async fn deck_detail(
    State(state): State<AppState>,
    Path(deck_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let flash = flash_from(&q);
    let search = q.get("q").cloned().unwrap_or_default();
    let conn = state.db.lock();
    render_deck_detail(
        &conn,
        deck_id,
        lang,
        &next,
        flash,
        &search,
        now_ts(),
        db::today_start(),
        false,
        None,
        None,
        StatusCode::OK,
    )
}

fn viewer_content(conn: &Connection, note: &Note) -> views::NoteViewerContent {
    match note.content() {
        Some(NoteContent::Basic(f)) => views::NoteViewerContent::Basic {
            front: f.front,
            back: f.back,
        },
        Some(NoteContent::ImageQa(f)) => views::NoteViewerContent::ImageQa {
            question: f.question,
            question_image: lookup_media(conn, f.question_image.as_deref().unwrap_or("")),
            answer: f.answer,
            answer_image: lookup_media(conn, f.answer_image.as_deref().unwrap_or("")),
        },
        Some(NoteContent::Occlusion(f)) => views::NoteViewerContent::Occlusion {
            header: f.header,
            extra: f.extra,
            image: lookup_media(conn, &f.image_id),
            mode: f.mode,
            shape_count: f.shapes.len(),
        },
        None => views::NoteViewerContent::Raw(note.fields_json.clone()),
    }
}

pub async fn deck_notes(
    State(state): State<AppState>,
    Path(deck_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let flash = flash_from(&q);
    let conn = state.db.lock();
    let deck = db::get_deck(&conn, deck_id)
        .map_err(|e| AppError::db(lang, &next, e))?
        .ok_or_else(|| AppError::not_found(lang, &next, "err_deck_not_found"))?;
    let ids = db::list_note_ids(&conn, deck_id)
        .map_err(|e| AppError::db(lang, &next, e))?;
    let total = ids.len();
    let requested = q.get("note").and_then(|s| s.trim().parse::<i64>().ok());
    let index = requested
        .and_then(|id| ids.iter().position(|x| *x == id))
        .unwrap_or(0);

    let (note, content, card_count, prev_id, next_id, position) = if total == 0 {
        (None, None, 0, None, None, 0)
    } else {
        let note_id = ids[index];
        let note = db::get_note(&conn, note_id)
            .map_err(|e| AppError::db(lang, &next, e))?
            .ok_or_else(|| AppError::not_found(lang, &next, "err_note_not_found"))?;
        let content = viewer_content(&conn, &note);
        let card_count = db::list_cards_for_note(&conn, note_id)
            .map_err(|e| AppError::db(lang, &next, e))?
            .len() as i64;
        let prev_id = if index > 0 { Some(ids[index - 1]) } else { None };
        let next_id = if index + 1 < total { Some(ids[index + 1]) } else { None };
        (Some(note), Some(content), card_count, prev_id, next_id, index + 1)
    };

    let data = views::NoteViewerData {
        deck,
        total,
        position,
        note,
        content,
        card_count,
        prev_id,
        next_id,
    };
    Ok(html_response(views::deck_notes_page(lang, &next, flash, &data)))
}

pub async fn update_deck(
    State(state): State<AppState>,
    Path(deck_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Form(form): Form<DeckEditForm>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let post_next = current_next(&uri);
    let view_next = format!("/decks/{deck_id}");
    let now = now_ts();
    let today = db::today_start();
    let conn = state.db.lock();
    let validated = models::validate_deck_form(
        &form.name,
        &form.description,
        &form.desired_retention,
        &form.new_per_day,
        &form.max_reviews_per_day,
        &form.learning_steps,
        &form.relearning_steps,
    );
    match validated {
        Ok(v) => {
            let updated = db::update_deck(&conn, deck_id, &v, now)
                .map_err(|e| AppError::db(lang, &post_next, e))?;
            if !updated {
                return Err(AppError::not_found(lang, &post_next, "err_deck_not_found"));
            }
            Ok(redirect(format!("/decks/{deck_id}?flash=deck_updated")))
        }
        Err(key) => render_deck_detail(
            &conn,
            deck_id,
            lang,
            &view_next,
            None,
            "",
            now,
            today,
            true,
            Some(lang.t(key).to_string()),
            Some(form.to_values()),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    }
}

pub async fn delete_deck(
    State(state): State<AppState>,
    Path(deck_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let conn = state.db.lock();
    let deleted = db::delete_deck(&conn, deck_id).map_err(|e| AppError::db(lang, &next, e))?;
    if !deleted {
        return Err(AppError::not_found(lang, &next, "err_deck_not_found"));
    }
    Ok(redirect("/decks?flash=deck_deleted"))
}

// ---------------------------------------------------------------------------
// Note editor
// ---------------------------------------------------------------------------

fn blank_editor(deck: &Deck, ty: NoteType) -> NoteEditorData {
    let kind = match ty {
        NoteType::Basic | NoteType::BasicReversed => NoteEditorKind::Basic {
            front: String::new(),
            back: String::new(),
        },
        NoteType::ImageQa => NoteEditorKind::ImageQa {
            question: String::new(),
            question_image: None,
            answer: String::new(),
            answer_image: None,
        },
        NoteType::ImageOcclusion => NoteEditorKind::Occlusion {
            image: None,
            mode: OcclusionMode::HideAllGuessOne,
            header: String::new(),
            extra: String::new(),
            shapes: Vec::new(),
        },
    };
    NoteEditorData {
        deck_id: deck.id,
        deck_name: deck.name.clone(),
        note_id: None,
        note_type: ty,
        kind,
        tags: String::new(),
        error: None,
    }
}

fn editor_from_note(conn: &Connection, note: &Note, deck_name: &str) -> NoteEditorData {
    let kind = match note.content() {
        Some(NoteContent::Basic(f)) => NoteEditorKind::Basic {
            front: f.front,
            back: f.back,
        },
        Some(NoteContent::ImageQa(f)) => NoteEditorKind::ImageQa {
            question: f.question,
            question_image: lookup_media(conn, f.question_image.as_deref().unwrap_or("")),
            answer: f.answer,
            answer_image: lookup_media(conn, f.answer_image.as_deref().unwrap_or("")),
        },
        Some(NoteContent::Occlusion(f)) => NoteEditorKind::Occlusion {
            image: lookup_media(conn, &f.image_id),
            mode: f.mode,
            header: f.header,
            extra: f.extra,
            shapes: f.shapes,
        },
        None => NoteEditorKind::Basic {
            front: String::new(),
            back: String::new(),
        },
    };
    NoteEditorData {
        deck_id: note.deck_id,
        deck_name: deck_name.to_string(),
        note_id: Some(note.id),
        note_type: note.note_type,
        kind,
        tags: note.tags.clone(),
        error: None,
    }
}

fn editor_from_form(conn: &Connection, ty: NoteType, form: &NoteForm) -> NoteEditorKind {
    match ty {
        NoteType::Basic | NoteType::BasicReversed => NoteEditorKind::Basic {
            front: form.front.clone(),
            back: form.back.clone(),
        },
        NoteType::ImageQa => NoteEditorKind::ImageQa {
            question: form.question.clone(),
            question_image: load_choice(conn, opt_id(&form.question_image).as_ref()),
            answer: form.answer.clone(),
            answer_image: load_choice(conn, opt_id(&form.answer_image).as_ref()),
        },
        NoteType::ImageOcclusion => NoteEditorKind::Occlusion {
            image: load_choice(conn, opt_id(&form.image_id).as_ref()),
            mode: OcclusionMode::from_str(form.mode.trim()).unwrap_or(OcclusionMode::HideAllGuessOne),
            header: form.header.clone(),
            extra: form.extra.clone(),
            shapes: serde_json::from_str::<Vec<Shape>>(&form.shapes_json).unwrap_or_default(),
        },
    }
}

pub async fn new_note_page(
    State(state): State<AppState>,
    Path(deck_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let flash = flash_from(&q);
    let conn = state.db.lock();
    let deck = db::get_deck(&conn, deck_id)
        .map_err(|e| AppError::db(lang, &next, e))?
        .ok_or_else(|| AppError::not_found(lang, &next, "err_deck_not_found"))?;
    match q.get("type").and_then(|s| NoteType::from_str(s)) {
        Some(ty) => {
            let data = blank_editor(&deck, ty);
            Ok(html_response(views::note_editor_page(
                lang, &next, flash, &data,
            )))
        }
        None => {
            let data = ChooseTypeData { deck };
            Ok(html_response(views::choose_type_page(
                lang, &next, flash, &data,
            )))
        }
    }
}

enum ValidationError {
    Key(&'static str),
    Db(rusqlite::Error),
}

impl From<rusqlite::Error> for ValidationError {
    fn from(e: rusqlite::Error) -> Self {
        ValidationError::Db(e)
    }
}

struct ValidatedNote {
    note_type: NoteType,
    fields_json: String,
    tags: String,
    keys: Vec<String>,
}

fn validate_note(
    conn: &Connection,
    form: &NoteForm,
    forced_type: Option<NoteType>,
) -> Result<ValidatedNote, ValidationError> {
    let note_type = match forced_type {
        Some(t) => t,
        None => NoteType::from_str(form.note_type.trim())
            .ok_or(ValidationError::Key("err_note_type"))?,
    };
    let fields_json = match note_type {
        NoteType::Basic | NoteType::BasicReversed => {
            let front = form.front.trim().to_string();
            let back = form.back.trim().to_string();
            if front.is_empty() || back.is_empty() {
                return Err(ValidationError::Key("err_front_back_required"));
            }
            if front.chars().count() > MAX_TEXT_LEN || back.chars().count() > MAX_TEXT_LEN {
                return Err(ValidationError::Key("err_text_too_long"));
            }
            serde_json::to_string(&BasicFields { front, back })
                .map_err(|_| ValidationError::Key("err_text_too_long"))?
        }
        NoteType::ImageQa => {
            let question = form.question.trim().to_string();
            let answer = form.answer.trim().to_string();
            if question.chars().count() > MAX_TEXT_LEN || answer.chars().count() > MAX_TEXT_LEN {
                return Err(ValidationError::Key("err_text_too_long"));
            }
            let q_img = opt_id(&form.question_image);
            let a_img = opt_id(&form.answer_image);
            if let Some(id) = &q_img {
                if db::get_media(conn, id)?.is_none() {
                    return Err(ValidationError::Key("err_media_not_found"));
                }
            }
            if let Some(id) = &a_img {
                if db::get_media(conn, id)?.is_none() {
                    return Err(ValidationError::Key("err_media_not_found"));
                }
            }
            let q_ok = !question.is_empty() || q_img.is_some();
            let a_ok = !answer.is_empty() || a_img.is_some();
            if !q_ok || !a_ok || (q_img.is_none() && a_img.is_none()) {
                return Err(ValidationError::Key("err_image_qa_required"));
            }
            serde_json::to_string(&ImageQaFields {
                question,
                question_image: q_img,
                answer,
                answer_image: a_img,
            })
            .map_err(|_| ValidationError::Key("err_text_too_long"))?
        }
        NoteType::ImageOcclusion => {
            let image_id = form.image_id.trim().to_string();
            if image_id.is_empty() {
                return Err(ValidationError::Key("err_occlusion_image_required"));
            }
            if db::get_media(conn, &image_id)?.is_none() {
                return Err(ValidationError::Key("err_media_not_found"));
            }
            let mode =
                OcclusionMode::from_str(form.mode.trim()).ok_or(ValidationError::Key("err_mode"))?;
            let shapes: Vec<Shape> = serde_json::from_str(if form.shapes_json.trim().is_empty() {
                "[]"
            } else {
                &form.shapes_json
            })
            .map_err(|_| ValidationError::Key("err_occlusion_shapes_invalid"))?;
            let fields = OcclusionFields {
                image_id,
                mode,
                header: form.header.trim().to_string(),
                extra: form.extra.trim().to_string(),
                shapes,
            };
            validate_occlusion_fields(&fields).map_err(ValidationError::Key)?;
            serde_json::to_string(&fields)
                .map_err(|_| ValidationError::Key("err_occlusion_shapes_invalid"))?
        }
    };
    let tags = normalize_tags(&form.tags).map_err(ValidationError::Key)?;
    let keys = template_keys(note_type, &fields_json).map_err(ValidationError::Key)?;
    Ok(ValidatedNote {
        note_type,
        fields_json,
        tags,
        keys,
    })
}

fn editor_error_response(
    conn: &Connection,
    deck: &Deck,
    note_id: Option<i64>,
    ty: NoteType,
    form: &NoteForm,
    error_key: &str,
    lang: Lang,
    next: &str,
) -> Response {
    let data = NoteEditorData {
        deck_id: deck.id,
        deck_name: deck.name.clone(),
        note_id,
        note_type: ty,
        kind: editor_from_form(conn, ty, form),
        tags: form.tags.clone(),
        error: Some(lang.t(error_key).to_string()),
    };
    let page = views::note_editor_page(lang, next, None, &data);
    (StatusCode::UNPROCESSABLE_ENTITY, Html(page.into_string())).into_response()
}

pub async fn create_note(
    State(state): State<AppState>,
    Path(deck_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Form(form): Form<NoteForm>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let post_next = current_next(&uri);
    let now = now_ts();
    let conn = state.db.lock();
    let deck = db::get_deck(&conn, deck_id)
        .map_err(|e| AppError::db(lang, &post_next, e))?
        .ok_or_else(|| AppError::not_found(lang, &post_next, "err_deck_not_found"))?;
    match validate_note(&conn, &form, None) {
        Ok(v) => {
            db::create_note(
                &conn,
                deck_id,
                v.note_type,
                &v.fields_json,
                &v.tags,
                &v.keys,
                now,
            )
            .map_err(|e| AppError::db(lang, &post_next, e))?;
            Ok(redirect(format!("/decks/{deck_id}?flash=note_created")))
        }
        Err(ValidationError::Db(e)) => Err(AppError::db(lang, &post_next, e)),
        Err(ValidationError::Key(key)) => {
            let ty = NoteType::from_str(form.note_type.trim()).unwrap_or(NoteType::Basic);
            let view_next = format!("/decks/{}/notes/new?type={}", deck.id, ty.as_str());
            Ok(editor_error_response(
                &conn, &deck, None, ty, &form, key, lang, &view_next,
            ))
        }
    }
}

pub async fn edit_note_page(
    State(state): State<AppState>,
    Path(note_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let conn = state.db.lock();
    let note = db::get_note(&conn, note_id)
        .map_err(|e| AppError::db(lang, &next, e))?
        .ok_or_else(|| AppError::not_found(lang, &next, "err_note_not_found"))?;
    let deck = db::get_deck(&conn, note.deck_id)
        .map_err(|e| AppError::db(lang, &next, e))?
        .ok_or_else(|| AppError::not_found(lang, &next, "err_deck_not_found"))?;
    let data = editor_from_note(&conn, &note, &deck.name);
    Ok(html_response(views::note_editor_page(
        lang, &next, None, &data,
    )))
}

pub async fn update_note(
    State(state): State<AppState>,
    Path(note_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Form(form): Form<NoteForm>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let post_next = current_next(&uri);
    let now = now_ts();
    let conn = state.db.lock();
    let note = db::get_note(&conn, note_id)
        .map_err(|e| AppError::db(lang, &post_next, e))?
        .ok_or_else(|| AppError::not_found(lang, &post_next, "err_note_not_found"))?;
    let deck = db::get_deck(&conn, note.deck_id)
        .map_err(|e| AppError::db(lang, &post_next, e))?
        .ok_or_else(|| AppError::not_found(lang, &post_next, "err_deck_not_found"))?;
    let ty = note.note_type;
    match validate_note(&conn, &form, Some(ty)) {
        Ok(v) => {
            let updated = db::update_note(
                &conn,
                note_id,
                v.note_type,
                &v.fields_json,
                &v.tags,
                &v.keys,
                now,
            )
            .map_err(|e| AppError::db(lang, &post_next, e))?;
            if !updated {
                return Err(AppError::not_found(lang, &post_next, "err_note_not_found"));
            }
            Ok(redirect(format!("/decks/{}?flash=note_updated", deck.id)))
        }
        Err(ValidationError::Db(e)) => Err(AppError::db(lang, &post_next, e)),
        Err(ValidationError::Key(key)) => {
            let view_next = format!("/notes/{note_id}/edit");
            Ok(editor_error_response(
                &conn,
                &deck,
                Some(note_id),
                ty,
                &form,
                key,
                lang,
                &view_next,
            ))
        }
    }
}

pub async fn delete_note(
    State(state): State<AppState>,
    Path(note_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let conn = state.db.lock();
    let note = db::get_note(&conn, note_id)
        .map_err(|e| AppError::db(lang, &next, e))?
        .ok_or_else(|| AppError::not_found(lang, &next, "err_note_not_found"))?;
    db::delete_note(&conn, note_id).map_err(|e| AppError::db(lang, &next, e))?;
    Ok(redirect(format!("/decks/{}?flash=note_deleted", note.deck_id)))
}

// ---------------------------------------------------------------------------
// Review
// ---------------------------------------------------------------------------

pub async fn review_start(
    State(state): State<AppState>,
    Path(deck_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let flash = flash_from(&q);
    let now = now_ts();
    let today = db::today_start();
    let conn = state.db.lock();
    let deck = db::get_deck(&conn, deck_id)
        .map_err(|e| AppError::db(lang, &next, e))?
        .ok_or_else(|| AppError::not_found(lang, &next, "err_deck_not_found"))?;
    if let Some(card) =
        db::pick_next_card(&conn, &deck, now, today).map_err(|e| AppError::db(lang, &next, e))?
    {
        return Ok(redirect(format!("/review/{}", card.id)));
    }
    let counts = db::deck_counts(&conn, &deck, now, today)
        .map_err(|e| AppError::db(lang, &next, e))?;
    let can_undo = db::has_undoable_review(&conn).map_err(|e| AppError::db(lang, &next, e))?;
    let next_due =
        db::next_future_due(&conn, deck_id, now).map_err(|e| AppError::db(lang, &next, e))?;
    let data = DoneData {
        deck_id,
        deck_name: deck.name.clone(),
        limit_new: counts.new_total > 0,
        limit_reviews: counts.review_due_raw > 0 && counts.review_due == 0,
        can_undo,
        next_due,
        now,
    };
    Ok(html_response(views::done_page(lang, &next, flash, &data)))
}

fn image_view(media: Option<Media>) -> Option<ImageView> {
    media.map(|m| ImageView {
        url: m.url(),
        width: m.width,
        height: m.height,
    })
}

pub async fn review_card(
    State(state): State<AppState>,
    Path(card_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let req_next = current_next(&uri);
    let flash = flash_from(&q);
    let show = matches!(q.get("show").map(String::as_str), Some("1") | Some("true"));
    let now = now_ts();
    let today = db::today_start();
    let conn = state.db.lock();
    let card = db::get_card(&conn, card_id)
        .map_err(|e| AppError::db(lang, &req_next, e))?
        .ok_or_else(|| AppError::not_found(lang, &req_next, "err_card_not_found"))?;
    let note = db::get_note(&conn, card.note_id)
        .map_err(|e| AppError::db(lang, &req_next, e))?
        .ok_or_else(|| AppError::not_found(lang, &req_next, "err_note_not_found"))?;
    let deck = db::get_deck(&conn, card.deck_id)
        .map_err(|e| AppError::db(lang, &req_next, e))?
        .ok_or_else(|| AppError::not_found(lang, &req_next, "err_deck_not_found"))?;

    let content = match note.content() {
        Some(NoteContent::Basic(f)) => {
            if card.template_key == "rev" {
                ReviewContent::Basic {
                    front: f.back,
                    back: f.front,
                }
            } else {
                ReviewContent::Basic {
                    front: f.front,
                    back: f.back,
                }
            }
        }
        Some(NoteContent::ImageQa(f)) => {
            let q_media = standalone_media(
                &conn,
                f.question_image.as_deref().unwrap_or(""),
                lang,
                &req_next,
            )?;
            let a_media = standalone_media(
                &conn,
                f.answer_image.as_deref().unwrap_or(""),
                lang,
                &req_next,
            )?;
            ReviewContent::ImageQa {
                question: f.question,
                question_image: image_view(q_media),
                answer: f.answer,
                answer_image: image_view(a_media),
            }
        }
        Some(NoteContent::Occlusion(f)) => {
            let Some(media) = db::get_media(&conn, &f.image_id)
                .map_err(|e| AppError::db(lang, &req_next, e))?
            else {
                return Err(AppError::not_found(lang, &req_next, "err_media_not_found"));
            };
            let image = ImageView {
                url: media.url(),
                width: media.width,
                height: media.height,
            };
            let active_id = if f.mode.one_card_per_shape() {
                Some(
                    card.template_key
                        .strip_prefix("shape:")
                        .unwrap_or("")
                        .to_string(),
                )
            } else {
                None
            };
            ReviewContent::Occlusion {
                header: f.header,
                extra: f.extra,
                image,
                shapes: f.shapes,
                mode: f.mode,
                active_id,
            }
        }
        None => {
            let msg = lang.t("err_note_not_found");
            return Err(AppError::msg(
                lang,
                &req_next,
                StatusCode::INTERNAL_SERVER_ERROR,
                "err_note_not_found",
            ))
            .map_err(|e: AppError| {
                eprintln!("note {} has unreadable fields: {msg}", note.id);
                e
            });
        }
    };

    let previews = if show {
        let cfg = deck.fsrs_config();
        fsrs::preview(&card.sched(), now, &cfg)
            .iter()
            .map(|(rating, next)| {
                (*rating, format_duration(lang, (next.due - now).max(0)))
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };

    let counts = db::deck_counts(&conn, &deck, now, today)
        .map_err(|e| AppError::db(lang, &req_next, e))?;
    let can_undo = db::has_undoable_review(&conn).map_err(|e| AppError::db(lang, &req_next, e))?;

    // The canonical language-switch target for this card view.
    let view_next = if show {
        format!("/review/{card_id}?show=1")
    } else {
        format!("/review/{card_id}")
    };

    let data = ReviewData {
        card_id,
        deck_id: deck.id,
        deck_name: deck.name.clone(),
        content,
        show_answer: show,
        previews,
        counts,
        can_undo,
    };
    Ok(html_response(views::review_page(
        lang, &view_next, flash, &data,
    )))
}

pub async fn answer_card(
    State(state): State<AppState>,
    Path(card_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Form(form): Form<AnswerForm>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let Some(rating) = Rating::from_i64(form.rating) else {
        return Err(AppError::msg(
            lang,
            &next,
            StatusCode::BAD_REQUEST,
            "err_rating_invalid",
        ));
    };
    let now = now_ts();
    let conn = state.db.lock();
    let answered = db::answer_card(&conn, card_id, rating, now)
        .map_err(|e| AppError::db(lang, &next, e))?
        .ok_or_else(|| AppError::not_found(lang, &next, "err_card_not_found"))?;
    Ok(redirect(format!("/decks/{}/review", answered.deck_id)))
}

pub async fn undo_review(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<UndoForm>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let fallback = if form.next.starts_with('/')
        && !form.next.starts_with("//")
        && !form.next.contains(['\r', '\n', '\\'])
    {
        form.next.clone()
    } else {
        "/decks".to_string()
    };
    let conn = state.db.lock();
    match db::undo_last_review(&conn).map_err(|e| AppError::db(lang, &fallback, e))? {
        Some(card_id) => {
            let card = db::get_card(&conn, card_id)
                .map_err(|e| AppError::db(lang, &fallback, e))?;
            match card {
                Some(card) => Ok(redirect(format!(
                    "/review/{}?flash=review_undone",
                    card.id
                ))),
                None => Ok(redirect(fallback)),
            }
        }
        None => Ok(redirect(fallback)),
    }
}

// ---------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------

pub async fn stats_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let flash = flash_from(&q);
    let now = now_ts();
    let today = db::today_start();
    let conn = state.db.lock();
    let stats = db::global_stats(&conn, now, today).map_err(|e| AppError::db(lang, &next, e))?;
    Ok(html_response(views::stats_page(lang, &next, flash, &stats)))
}

// ---------------------------------------------------------------------------
// Media upload
// ---------------------------------------------------------------------------

fn upload_error(lang: Lang, key: &'static str, status: StatusCode) -> Response {
    (status, axum::Json(json!({ "error": lang.t(key) }))).into_response()
}

pub async fn upload_media(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    let lang = Lang::from_headers(&headers);
    let mut picked: Option<(Vec<u8>, String)> = None;

    loop {
        match multipart.next_field().await {
            Ok(Some(field)) => {
                let name = field.name().unwrap_or("").to_string();
                if name != "file" {
                    continue;
                }
                let orig = field.file_name().unwrap_or("").to_string();
                match field.bytes().await {
                    Ok(bytes) => {
                        picked = Some((bytes.to_vec(), orig));
                        break;
                    }
                    Err(e) => {
                        eprintln!("[flashnote] upload read error: {e}");
                        return upload_error(lang, "err_upload_invalid", StatusCode::BAD_REQUEST);
                    }
                }
            }
            Ok(None) => break,
            Err(e) => {
                eprintln!("[flashnote] multipart error: {e}");
                return upload_error(lang, "err_upload_invalid", StatusCode::BAD_REQUEST);
            }
        }
    }

    let Some((bytes, orig_name)) = picked else {
        return upload_error(lang, "err_no_file", StatusCode::BAD_REQUEST);
    };
    if bytes.is_empty() {
        return upload_error(lang, "err_no_file", StatusCode::BAD_REQUEST);
    }
    if bytes.len() > MAX_UPLOAD_BYTES {
        return upload_error(lang, "err_upload_size", StatusCode::PAYLOAD_TOO_LARGE);
    }

    let fmt = match image::guess_format(&bytes) {
        Ok(f) => f,
        Err(_) => return upload_error(lang, "err_upload_invalid", StatusCode::BAD_REQUEST),
    };
    let (ext, mime) = match fmt {
        image::ImageFormat::Png => ("png", "image/png"),
        image::ImageFormat::Jpeg => ("jpg", "image/jpeg"),
        image::ImageFormat::WebP => ("webp", "image/webp"),
        image::ImageFormat::Gif => ("gif", "image/gif"),
        _ => return upload_error(lang, "err_upload_type", StatusCode::UNSUPPORTED_MEDIA_TYPE),
    };
    let reader = match image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format()
    {
        Ok(r) => r,
        Err(_) => return upload_error(lang, "err_upload_invalid", StatusCode::BAD_REQUEST),
    };
    let (width, height) = match reader.into_dimensions() {
        Ok(d) => d,
        Err(_) => return upload_error(lang, "err_upload_invalid", StatusCode::BAD_REQUEST),
    };
    if width == 0 || height == 0 || width > 30_000 || height > 30_000 {
        return upload_error(lang, "err_upload_invalid", StatusCode::BAD_REQUEST);
    }

    let id = Uuid::new_v4().to_string();
    let filename = format!("{id}.{ext}");
    let path = state.media_dir.join(&filename);
    if let Err(e) = std::fs::write(&path, &bytes) {
        eprintln!("[flashnote] could not write media file: {e}");
        return upload_error(
            lang,
            "err_upload_save",
            StatusCode::INTERNAL_SERVER_ERROR,
        );
    }

    let original_name: String = if orig_name.trim().is_empty() {
        format!("image.{ext}")
    } else {
        orig_name.trim().chars().take(200).collect()
    };
    let media = Media {
        id: id.clone(),
        filename: filename.clone(),
        original_name,
        mime: mime.to_string(),
        width: width as i64,
        height: height as i64,
        size: bytes.len() as i64,
        created_at: now_ts(),
    };
    {
        let conn = state.db.lock();
        if let Err(e) = db::insert_media(&conn, &media) {
            eprintln!("[flashnote] could not store media row: {e}");
            let _ = std::fs::remove_file(&path);
            return upload_error(
                lang,
                "err_upload_save",
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    }

    (
        StatusCode::OK,
        axum::Json(json!({
            "id": id,
            "url": format!("/media/{filename}"),
            "width": width,
            "height": height,
        })),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Note image downloads
// ---------------------------------------------------------------------------

fn content_disposition(filename: &str) -> String {
    let mut ascii = String::new();
    for ch in filename.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | ' ' | '(' | ')') {
            ascii.push(ch);
        } else {
            ascii.push('_');
        }
    }
    let ascii = ascii
        .trim()
        .trim_matches('.')
        .trim()
        .chars()
        .take(120)
        .collect::<String>();
    let ascii = if ascii.is_empty() { "download".to_string() } else { ascii };
    let mut encoded = String::new();
    for b in filename.trim().as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(*b as char)
            }
            _ => encoded.push_str(&format!("%{:02X}", b)),
        }
    }
    if encoded.is_empty() {
        encoded.push_str(&ascii);
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

fn note_image_filename(media: &Media, occluded: bool) -> String {
    let raw = if media.original_name.trim().is_empty() {
        media.filename.as_str()
    } else {
        media.original_name.as_str()
    };
    let raw = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let mut name = if raw.is_empty() {
        format!("image-{}", media.id)
    } else {
        raw.to_string()
    };
    if occluded {
        let stem = name
            .rsplit_once('.')
            .filter(|(s, e)| !s.is_empty() && !e.is_empty())
            .map(|(s, _)| s.to_string())
            .unwrap_or_else(|| name.clone());
        name = format!("{stem}-occluded.png");
    }
    name.chars().filter(|c| !c.is_control()).collect()
}

pub async fn download_note_image(
    State(state): State<AppState>,
    Path(note_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let slot = q.get("slot").map(String::as_str).unwrap_or("");
    let want_occluded = matches!(
        q.get("occluded").map(String::as_str),
        Some("1") | Some("true")
    );

    let (media, occl_shapes) = {
        let conn = state.db.lock();
        let note = db::get_note(&conn, note_id)
            .map_err(|e| AppError::db(lang, &next, e))?
            .ok_or_else(|| AppError::not_found(lang, &next, "err_note_not_found"))?;
        let content = note
            .content()
            .ok_or_else(|| AppError::not_found(lang, &next, "err_media_not_found"))?;
        let (media_id, shapes) = match content {
            NoteContent::ImageQa(f) => {
                let id = match slot {
                    "answer" => f.answer_image,
                    _ => f.question_image,
                };
                (id.unwrap_or_default(), None)
            }
            NoteContent::Occlusion(f) => (f.image_id, Some(f.shapes)),
            _ => (String::new(), None),
        };
        let media = db::get_media(&conn, media_id.trim())
            .map_err(|e| AppError::db(lang, &next, e))?
            .ok_or_else(|| AppError::not_found(lang, &next, "err_media_not_found"))?;
        (media, shapes)
    };

    let path = state.media_dir.join(&media.filename);
    let original = std::fs::read(&path)
        .map_err(|_| AppError::not_found(lang, &next, "err_media_not_found"))?;

    let render_occluded = want_occluded
        && occl_shapes
            .as_ref()
            .map(|shapes| !shapes.is_empty())
            .unwrap_or(false);
    let (bytes, content_type, filename) = if render_occluded {
        let shapes = occl_shapes.unwrap_or_default();
        let png = crate::media_render::render_occluded_png(&original, &shapes).map_err(|e| {
            eprintln!("[flashnote] occlusion image render failed: {e}");
            AppError::msg(
                lang,
                &next,
                StatusCode::INTERNAL_SERVER_ERROR,
                "err_download_failed",
            )
        })?;
        (
            png,
            "image/png".to_string(),
            note_image_filename(&media, true),
        )
    } else {
        let mime = media.mime.trim();
        let content_type = if mime.is_empty() {
            "application/octet-stream".to_string()
        } else {
            mime.to_string()
        };
        (original, content_type, note_image_filename(&media, false))
    };

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_DISPOSITION, content_disposition(&filename))
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .map_err(|_| {
            AppError::msg(
                lang,
                &next,
                StatusCode::INTERNAL_SERVER_ERROR,
                "err_download_failed",
            )
        })
}

// ---------------------------------------------------------------------------
// Import
// ---------------------------------------------------------------------------

fn query_usize(q: &HashMap<String, String>, key: &str) -> usize {
    q.get(key)
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(1_000_000)
}

fn import_report_from_query(q: &HashMap<String, String>) -> Option<views::ImportSummary> {
    q.get("done")?;
    let deck_id = q.get("deck").and_then(|v| v.trim().parse::<i64>().ok())?;
    Some(views::ImportSummary {
        deck_id,
        notes_added: query_usize(q, "notes_added"),
        notes_skipped: query_usize(q, "notes_skipped"),
        cards_added: query_usize(q, "cards_added"),
        images_added: query_usize(q, "images_added"),
    })
}

fn render_import_page(
    conn: &Connection,
    lang: Lang,
    next: &str,
    flash: Option<&str>,
    selected_deck: Option<i64>,
    name: &str,
    error: Option<&str>,
    report: Option<&views::ImportSummary>,
    status: StatusCode,
) -> Result<Response, AppError> {
    let decks = db::list_decks(conn).map_err(|e| AppError::db(lang, next, e))?;
    let selected_deck = selected_deck.filter(|id| decks.iter().any(|d| d.id == *id));
    let report = report.filter(|r| decks.iter().any(|d| d.id == r.deck_id));
    let data = views::ImportPageData {
        decks: &decks,
        selected_deck,
        name,
        error,
        report,
    };
    let page = views::import_page(lang, next, flash, &data);
    Ok((status, Html(page.into_string())).into_response())
}

pub async fn import_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let flash = flash_from(&q);
    let selected_deck = q.get("deck").and_then(|v| v.trim().parse::<i64>().ok());
    let report = import_report_from_query(&q);
    let conn = state.db.lock();
    render_import_page(
        &conn,
        lang,
        &next,
        flash,
        selected_deck,
        "",
        None,
        report.as_ref(),
        StatusCode::OK,
    )
}

pub async fn import_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);

    let mut uploaded: Option<(Vec<u8>, String)> = None;
    let mut name = String::new();
    let mut deck_raw = String::new();
    let mut upload_error: Option<&'static str> = None;

    loop {
        match multipart.next_field().await {
            Ok(Some(field)) => {
                let field_name = field.name().unwrap_or("").to_string();
                match field_name.as_str() {
                    "file" => {
                        let filename = field.file_name().unwrap_or("").to_string();
                        match field.bytes().await {
                            Ok(bytes) => {
                                if bytes.len() > import::MAX_IMPORT_UPLOAD_BYTES {
                                    upload_error = Some("err_import_too_large");
                                    break;
                                }
                                uploaded = Some((bytes.to_vec(), filename));
                            }
                            Err(e) => {
                                eprintln!("[flashnote] import upload read error: {e}");
                                upload_error = Some(if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                                    "err_import_too_large"
                                } else {
                                    "err_import_bad_upload"
                                });
                                break;
                            }
                        }
                    }
                    "name" => match field.bytes().await {
                        Ok(bytes) => {
                            let text = String::from_utf8_lossy(&bytes);
                            name = text.trim().chars().take(120).collect();
                        }
                        Err(e) => {
                            eprintln!("[flashnote] import name read error: {e}");
                            upload_error = Some("err_import_bad_upload");
                            break;
                        }
                    },
                    "deck_id" => match field.bytes().await {
                        Ok(bytes) => {
                            deck_raw = String::from_utf8_lossy(&bytes).trim().to_string();
                        }
                        Err(e) => {
                            eprintln!("[flashnote] import target read error: {e}");
                            upload_error = Some("err_import_bad_upload");
                            break;
                        }
                    },
                    _ => {}
                }
            }
            Ok(None) => break,
            Err(e) => {
                eprintln!("[flashnote] import multipart error: {e}");
                upload_error = Some(if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    "err_import_too_large"
                } else {
                    "err_import_bad_upload"
                });
                break;
            }
        }
    }

    let selected_hint = deck_raw.parse::<i64>().ok();
    if let Some(code) = upload_error {
        let status = if code == "err_import_too_large" {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::BAD_REQUEST
        };
        let conn = state.db.lock();
        return render_import_page(
            &conn,
            lang,
            &next,
            None,
            selected_hint,
            &name,
            Some(lang.t(code)),
            None,
            status,
        );
    }

    let Some((bytes, filename)) = uploaded else {
        let conn = state.db.lock();
        return render_import_page(
            &conn,
            lang,
            &next,
            None,
            selected_hint,
            &name,
            Some(lang.t("err_import_no_file")),
            None,
            StatusCode::BAD_REQUEST,
        );
    };
    if bytes.is_empty() {
        let conn = state.db.lock();
        return render_import_page(
            &conn,
            lang,
            &next,
            None,
            selected_hint,
            &name,
            Some(lang.t("err_import_no_file")),
            None,
            StatusCode::BAD_REQUEST,
        );
    }

    let mode = if deck_raw.trim().is_empty() {
        ImportMode::NewDeck
    } else {
        match deck_raw.trim().parse::<i64>() {
            Ok(id) if id > 0 => ImportMode::Merge(id),
            _ => {
                let conn = state.db.lock();
                return render_import_page(
                    &conn,
                    lang,
                    &next,
                    None,
                    None,
                    &name,
                    Some(lang.t("err_import_target")),
                    None,
                    StatusCode::BAD_REQUEST,
                );
            }
        }
    };
    let name_override = if name.trim().is_empty() {
        None
    } else {
        Some(name.clone())
    };

    let db = state.db.clone();
    let media_dir = state.media_dir.clone();
    let result = tokio::task::spawn_blocking(move || {
        let conn = db.lock();
        import::import_bytes(
            &conn,
            &media_dir,
            &bytes,
            &filename,
            mode,
            name_override.as_deref(),
            now_ts(),
        )
    })
    .await;

    let result = match result {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[flashnote] import task failed: {e}");
            let conn = state.db.lock();
            return render_import_page(
                &conn,
                lang,
                &next,
                None,
                selected_hint,
                &name,
                Some(lang.t("err_import_failed")),
                None,
                StatusCode::INTERNAL_SERVER_ERROR,
            );
        }
    };

    match result {
        Ok(report) => {
            println!(
                "[flashnote] imported {:?} into deck {}: {} notes added, {} skipped, {} cards, {} images",
                report.format,
                report.deck_id,
                report.notes_added,
                report.notes_skipped,
                report.cards_added,
                report.images_added
            );
            Ok(redirect(format!(
                "/import?done=1&deck={}&notes_added={}&notes_skipped={}&cards_added={}&images_added={}",
                report.deck_id,
                report.notes_added,
                report.notes_skipped,
                report.cards_added,
                report.images_added
            )))
        }
        Err(err) => {
            if err.internal {
                eprintln!("[flashnote] import error: {}", err.detail);
            }
            let key = if err.internal { "err_import_failed" } else { err.code };
            let status = if err.internal {
                StatusCode::INTERNAL_SERVER_ERROR
            } else {
                match err.code {
                    "err_import_too_large" | "err_import_limit" => StatusCode::PAYLOAD_TOO_LARGE,
                    "err_import_no_file" | "err_import_target" => StatusCode::BAD_REQUEST,
                    _ => StatusCode::UNPROCESSABLE_ENTITY,
                }
            };
            let conn = state.db.lock();
            render_import_page(
                &conn,
                lang,
                &next,
                None,
                selected_hint,
                &name,
                Some(lang.t(key)),
                None,
                status,
            )
        }
    }
}

// ---------------------------------------------------------------------------
// Storage, backups and cloud sync
// ---------------------------------------------------------------------------

fn storage_redirect(flash: &str) -> Response {
    redirect(format!("/storage?flash={flash}"))
}

pub async fn storage_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let flash = flash_from(&q);
    let storage = state.storage.clone();
    let backups = storage
        .list_backups()
        .map_err(|e| AppError::storage(lang, &next, e))?;
    let (media_count, media_bytes) = storage
        .media_stats()
        .map_err(|e| AppError::storage(lang, &next, e))?;
    let data = views::StorageData {
        backups,
        db_size: storage.db_size(),
        media_count,
        media_bytes,
        data_dir: storage.data_dir.display().to_string(),
        backup_dir: storage.backup_dir.display().to_string(),
        interval_hours: storage.interval_secs / 3600,
        cloud_enabled: storage.s3.is_some(),
        cloud_prefix: storage
            .s3
            .as_ref()
            .map(|s3| s3.prefix().to_string())
            .unwrap_or_default(),
    };
    Ok(html_response(views::storage_page(lang, &next, flash, &data)))
}

pub async fn create_backup(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let storage = state.storage.clone();
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || {
        let guard = db.lock();
        let info = storage.create_backup(&guard)?;
        if storage.s3.is_some() {
            storage.upload_backup(&info)?;
        }
        Ok::<_, crate::storage::StorageError>(info)
    })
    .await
    .map_err(|e| AppError::storage(lang, &next, e))?;
    result.map_err(|e| AppError::storage(lang, &next, e))?;
    Ok(storage_redirect("backup_created"))
}

pub async fn restore_backup(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);

    let mut uploaded: Option<(Vec<u8>, String)> = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::storage(lang, &next, e))?
    {
        if field.name() != Some("archive") {
            continue;
        }
        let filename = field.file_name().unwrap_or("backup.zip").to_string();
        let bytes = field
            .bytes()
            .await
            .map_err(|e| AppError::storage(lang, &next, e))?;
        if bytes.is_empty() {
            continue;
        }
        uploaded = Some((bytes.to_vec(), filename));
        break;
    }

    let Some((bytes, filename)) = uploaded else {
        return Err(AppError::msg(
            lang,
            &next,
            StatusCode::BAD_REQUEST,
            "err_archive_required",
        ));
    };

    let storage = state.storage.clone();
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&storage.data_dir)?;
        let temp_path = storage.data_dir.join(format!(
            ".restore-upload-{}.zip",
            Uuid::new_v4().simple()
        ));
        std::fs::write(&temp_path, &bytes)?;
        let mut guard = db.lock();
        let outcome = storage.restore_archive(&temp_path, &mut guard);
        let _ = std::fs::remove_file(&temp_path);
        outcome.map(|report| {
            println!(
                "[flashnote] restored {} files from {filename} (db sha256 {}, safety {})",
                report.files, report.database_sha256, report.safety_backup.filename
            );
        })
    })
    .await
    .map_err(|e| AppError::storage(lang, &next, e))?;
    result.map_err(|e| AppError::storage(lang, &next, e))?;
    Ok(storage_redirect("backup_restored"))
}

pub async fn restore_local_backup(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(filename): Path<String>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let storage = state.storage.clone();
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || {
        let path = storage.backup_path(&filename)?;
        let mut guard = db.lock();
        let report = storage.restore_archive(&path, &mut guard)?;
        println!(
            "[flashnote] restored {} files from {filename} (db sha256 {}, safety {})",
            report.files, report.database_sha256, report.safety_backup.filename
        );
        Ok::<_, crate::storage::StorageError>(report)
    })
    .await
    .map_err(|e| AppError::storage(lang, &next, e))?;
    result.map_err(|e| AppError::storage(lang, &next, e))?;
    Ok(storage_redirect("backup_restored"))
}

pub async fn download_backup(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(filename): Path<String>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let path = state
        .storage
        .backup_path(&filename)
        .map_err(|e| AppError::storage(lang, &next, e))?;
    let bytes = std::fs::read(&path).map_err(|e| AppError::storage(lang, &next, e))?;
    let safe_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "flashnote-backup.zip".to_string());
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/zip")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{safe_name}\""),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .map_err(|e| AppError::storage(lang, &next, e))
}

pub async fn download_deck(
    State(state): State<AppState>,
    Path(deck_id): Path<i64>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    let db = state.db.clone();
    let media_dir = state.media_dir.clone();
    let now = now_ts();
    let result = tokio::task::spawn_blocking(move || {
        let guard = db.lock();
        crate::storage::export_deck_zip(&guard, deck_id, media_dir.as_path(), now)
    })
    .await
    .map_err(|e| AppError::storage(lang, &next, e))?
    .map_err(|e| AppError::storage(lang, &next, e))?;
    let Some(export) = result else {
        return Err(AppError::not_found(lang, &next, "err_deck_not_found"));
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/zip")
        .header(header::CONTENT_DISPOSITION, content_disposition(&export.filename))
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(export.bytes))
        .map_err(|_| {
            AppError::msg(
                lang,
                &next,
                StatusCode::INTERNAL_SERVER_ERROR,
                "err_download_failed",
            )
        })
}

pub async fn delete_backup(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Path(filename): Path<String>,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    state
        .storage
        .delete_backup(&filename)
        .map_err(|e| AppError::storage(lang, &next, e))?;
    Ok(storage_redirect("backup_deleted"))
}

pub async fn cloud_sync(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    if state.storage.s3.is_none() {
        return Err(AppError::msg(
            lang,
            &next,
            StatusCode::BAD_REQUEST,
            "err_cloud_disabled",
        ));
    }
    let storage = state.storage.clone();
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || {
        let guard = db.lock();
        let info: BackupInfo = storage.create_backup(&guard)?;
        drop(guard);
        storage.upload_backup(&info)?;
        Ok::<_, crate::storage::StorageError>(info)
    })
    .await
    .map_err(|e| AppError::storage(lang, &next, e))?;
    result.map_err(|e| AppError::storage(lang, &next, e))?;
    Ok(storage_redirect("cloud_uploaded"))
}

pub async fn cloud_pull(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<Response, AppError> {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    if state.storage.s3.is_none() {
        return Err(AppError::msg(
            lang,
            &next,
            StatusCode::BAD_REQUEST,
            "err_cloud_disabled",
        ));
    }
    let storage = state.storage.clone();
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || {
        let info = storage.pull_latest()?;
        let mut guard = db.lock();
        let report = storage.restore_archive(&info.path, &mut guard)?;
        println!(
            "[flashnote] restored {} files from cloud archive {} (db sha256 {}, safety {})",
            report.files, info.filename, report.database_sha256, report.safety_backup.filename
        );
        Ok::<_, crate::storage::StorageError>(report)
    })
    .await
    .map_err(|e| AppError::storage(lang, &next, e))?;
    result.map_err(|e| AppError::storage(lang, &next, e))?;
    Ok(storage_redirect("cloud_pulled"))
}

// ---------------------------------------------------------------------------
// Language, static assets, 404
// ---------------------------------------------------------------------------

pub async fn switch_lang(
    Path(code): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let lang = Lang::from_code(&code).unwrap_or(Lang::En);
    let target = q
        .get("next")
        .filter(|n| n.starts_with('/') && !n.starts_with("//") && !n.contains(['\r', '\n', '\\']))
        .cloned()
        .unwrap_or_else(|| "/decks".to_string());
    let cookie = format!("lang={}; Path=/; Max-Age=31536000; SameSite=Lax", lang.code());
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(LOCATION, target)
        .header(SET_COOKIE, cookie)
        .body(Body::empty())
        .unwrap_or_else(|_| redirect("/decks"))
}

pub async fn app_css() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        include_str!("../static/app.css"),
    )
}

pub async fn app_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        include_str!("../static/app.js"),
    )
}

pub async fn occlusion_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        include_str!("../static/occlusion-editor.js"),
    )
}

pub async fn not_found(headers: HeaderMap, OriginalUri(uri): OriginalUri) -> Response {
    let lang = Lang::from_headers(&headers);
    let next = current_next(&uri);
    (
        StatusCode::NOT_FOUND,
        Html(
            views::error_page(
                lang,
                &next,
                lang.t("not_found_title"),
                lang.t("not_found_body"),
            )
            .into_string(),
        ),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_disposition_is_safe_and_utf8_encoded() {
        let header = content_disposition("Célula \"x\"\r\n.png");
        assert!(!header.contains('\r'));
        assert!(!header.contains('\n'));
        assert!(header.starts_with("attachment; filename=\""));
        assert!(header.contains("filename*=UTF-8''C%C3%A9lula%20%22x%22%0D%0A.png"));
    }

    #[test]
    fn note_image_filename_handles_original_and_occluded_names() {
        let media = Media {
            id: "abc".into(),
            filename: "abc.png".into(),
            original_name: "dir/Diagrama ç.png".into(),
            mime: "image/png".into(),
            width: 10,
            height: 10,
            size: 1,
            created_at: 0,
        };
        assert_eq!(note_image_filename(&media, false), "Diagrama ç.png");
        assert_eq!(note_image_filename(&media, true), "Diagrama ç-occluded.png");

        let unnamed = Media {
            original_name: String::new(),
            ..media
        };
        assert_eq!(note_image_filename(&unnamed, false), "abc.png");
    }
}
