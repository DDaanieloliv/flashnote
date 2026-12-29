//! Importers for FlashNote deck exports, Anki packages, CSV and Markdown.
//!
//! All parsers validate their input before touching live data. A successful
//! import runs inside one SQLite transaction; media files written during the
//! import are removed again if anything fails, so failed uploads never leave
//! partial decks or orphaned files behind.
//!
//! Untrusted archives are never extracted by path: entries are looked up by
//! name after rejecting traversal entries, every read is bounded, and Anki
//! SQLite databases are opened from a temporary copy in read-only/query-only
//! mode. Uploaded images go through the same format, dimension and size checks
//! as normal media uploads; stored filenames are always server-generated UUIDs.

use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::Path;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Deserialize;
use serde_json::Value;
use tempfile::Builder as TempBuilder;
use uuid::Uuid;
use zip::ZipArchive;

use crate::db::{self, ImportedCard};
use crate::fsrs::CardState;
use crate::models::{
    normalize_tags, occlusion_template_key, template_keys, validate_deck_form,
    validate_occlusion_fields, BasicFields, ImageQaFields, Media, NoteType, OcclusionFields,
    OcclusionMode, Shape, MAX_TAGS, MAX_TAG_LEN, MAX_TEXT_LEN,
};

pub const MAX_IMPORT_UPLOAD_BYTES: usize = 128 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 10_000;
const MAX_ZIP_UNCOMPRESSED: u64 = 512 * 1024 * 1024;
const MAX_IMPORT_NOTES: usize = 10_000;
const MAX_IMPORT_CARDS: usize = 50_000;
const MAX_IMPORT_IMAGES: usize = 2_000;
const MAX_IMPORT_MEDIA_BYTES: usize = 128 * 1024 * 1024;
const MAX_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_ANKI_DB_BYTES: usize = 256 * 1024 * 1024;
const MAX_ANKI_MEDIA_JSON_BYTES: usize = 16 * 1024 * 1024;
const MAX_TEXT_IMPORT_BYTES: usize = 32 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 15 * 1024 * 1024;
const MAX_CSV_FIELDS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportMode {
    NewDeck,
    Merge(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportFormat {
    FlashNoteDeck,
    Anki,
    Csv,
    Markdown,
}

#[derive(Clone, Debug)]
pub struct ImportReport {
    pub deck_id: i64,
    pub format: ImportFormat,
    pub notes_added: usize,
    pub notes_skipped: usize,
    pub cards_added: usize,
    pub images_added: usize,
}

#[derive(Clone, Debug)]
pub struct ImportError {
    pub code: &'static str,
    pub internal: bool,
    pub detail: String,
}

impl ImportError {
    fn new(code: &'static str) -> Self {
        Self {
            code,
            internal: false,
            detail: String::new(),
        }
    }

    fn internal(detail: impl Into<String>) -> Self {
        Self {
            code: "error_import",
            internal: true,
            detail: detail.into(),
        }
    }
}

#[derive(Clone, Debug)]
struct DeckSeed {
    name: String,
    description: String,
    desired_retention: f64,
    new_per_day: i64,
    max_reviews_per_day: i64,
    learning_steps: String,
    relearning_steps: String,
}

impl Default for DeckSeed {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            desired_retention: 0.9,
            new_per_day: 20,
            max_reviews_per_day: 200,
            learning_steps: "1, 10".to_string(),
            relearning_steps: "10".to_string(),
        }
    }
}

#[derive(Clone, Debug)]
struct ParsedMedia {
    original_name: String,
    bytes: Vec<u8>,
    mime: &'static str,
    ext: &'static str,
    width: u32,
    height: u32,
}

#[derive(Clone, Debug)]
struct ParsedSchedule {
    state: CardState,
    due: i64,
    stability: f64,
    difficulty: f64,
    reps: i64,
    lapses: i64,
    last_review: Option<i64>,
    elapsed_days: i64,
    scheduled_days: i64,
    step_index: i64,
}

impl ParsedSchedule {
    fn new(due: i64) -> Self {
        Self {
            state: CardState::New,
            due,
            stability: 0.0,
            difficulty: 0.0,
            reps: 0,
            lapses: 0,
            last_review: None,
            elapsed_days: 0,
            scheduled_days: 0,
            step_index: 0,
        }
    }

    fn sanitized(self) -> Result<Self, ImportError> {
        if !self.stability.is_finite()
            || self.stability < 0.0
            || self.stability > 1_000_000.0
            || !self.difficulty.is_finite()
            || self.difficulty < 0.0
            || self.difficulty > 1_000.0
        {
            return Err(ImportError::new("err_import_invalid_note"));
        }
        if self.reps < 0
            || self.lapses < 0
            || self.elapsed_days < 0
            || self.scheduled_days < 0
            || self.step_index < 0
        {
            return Err(ImportError::new("err_import_invalid_note"));
        }
        Ok(Self {
            state: self.state,
            due: self.due,
            stability: self.stability.min(36500.0),
            difficulty: self.difficulty.min(10.0),
            reps: self.reps,
            lapses: self.lapses,
            last_review: self.last_review,
            elapsed_days: self.elapsed_days,
            scheduled_days: self.scheduled_days.min(36500),
            step_index: self.step_index.min(100_000),
        })
    }
}

#[derive(Clone, Debug)]
enum ParsedFields {
    Basic {
        front: String,
        back: String,
    },
    ImageQa {
        question: String,
        question_image: Option<usize>,
        answer: String,
        answer_image: Option<usize>,
    },
    Occlusion {
        image_id: usize,
        mode: OcclusionMode,
        header: String,
        extra: String,
        shapes: Vec<Shape>,
    },
}

#[derive(Clone, Debug)]
struct ParsedNote {
    note_type: NoteType,
    fields: ParsedFields,
    tags: String,
    cards: HashMap<String, ParsedSchedule>,
}

#[derive(Clone, Debug)]
struct ParsedImport {
    format: ImportFormat,
    deck: DeckSeed,
    notes: Vec<ParsedNote>,
    media: Vec<ParsedMedia>,
}

fn looks_like_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"PK\x05\x06")
        || bytes.starts_with(b"PK\x07\x08")
}

fn file_ext(filename: &str) -> String {
    Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

fn file_stem(filename: &str) -> String {
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    Path::new(base)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn fallback_name(filename: &str) -> String {
    let stem = file_stem(filename);
    let name: String = stem.trim().chars().take(120).collect();
    if name.is_empty() {
        "Imported deck".to_string()
    } else {
        name
    }
}

/// Import a deck archive, Anki package, CSV or Markdown file.
pub fn import_bytes(
    conn: &Connection,
    media_dir: &Path,
    bytes: &[u8],
    filename: &str,
    mode: ImportMode,
    name_override: Option<&str>,
    now: i64,
) -> Result<ImportReport, ImportError> {
    if bytes.is_empty() {
        return Err(ImportError::new("err_import_no_file"));
    }
    if bytes.len() > MAX_IMPORT_UPLOAD_BYTES {
        return Err(ImportError::new("err_import_too_large"));
    }
    let ext = file_ext(filename);
    let zip_ext = matches!(ext.as_str(), "zip" | "apkg" | "colpkg");
    let mut parsed = if looks_like_zip(bytes) {
        let mut zip = SafeZip::new(bytes)?;
        if zip.find_deck_json().is_some() {
            parse_deck_zip(&mut zip, now)?
        } else if zip.find_anki_db().is_some() {
            parse_anki_zip(&mut zip, media_dir, filename, now)?
        } else {
            return Err(ImportError::new("err_import_unsupported"));
        }
    } else {
        if zip_ext {
            return Err(ImportError::new("err_import_invalid_zip"));
        }
        if bytes.len() > MAX_TEXT_IMPORT_BYTES {
            return Err(ImportError::new("err_import_too_large"));
        }
        let text = decode_text(
            bytes,
            if ext == "csv" || ext == "tsv" || ext == "markdown" || ext == "md" {
                if ext == "csv" || ext == "tsv" {
                    "err_import_invalid_csv"
                } else {
                    "err_import_invalid_markdown"
                }
            } else {
                "err_import_unsupported"
            },
        )?;
        let prefer_markdown = ext == "md" || ext == "markdown";
        if prefer_markdown {
            parse_markdown(&text, filename)?
        } else if ext == "csv" || ext == "tsv" {
            parse_csv(&text, filename)?
        } else if looks_like_markdown(&text) {
            parse_markdown(&text, filename)?
        } else if looks_like_csv(&text) {
            parse_csv(&text, filename)?
        } else {
            return Err(ImportError::new("err_import_unsupported"));
        }
    };

    validate_parsed_import(&mut parsed)?;
    write_import(conn, media_dir, &parsed, mode, name_override, now)
}

fn decode_text(bytes: &[u8], code: &'static str) -> Result<String, ImportError> {
    let text = std::str::from_utf8(bytes).map_err(|_| ImportError::new(code))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.contains('\0') {
        return Err(ImportError::new(code));
    }
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

// ---------------------------------------------------------------------------
// Safe ZIP reader
// ---------------------------------------------------------------------------

struct SafeZip<'a> {
    archive: ZipArchive<Cursor<&'a [u8]>>,
    names: HashMap<String, usize>,
    keys: Vec<String>,
}

impl<'a> SafeZip<'a> {
    fn new(bytes: &'a [u8]) -> Result<Self, ImportError> {
        let mut archive = ZipArchive::new(Cursor::new(bytes))
            .map_err(|_| ImportError::new("err_import_invalid_zip"))?;
        if archive.len() > MAX_ZIP_ENTRIES {
            return Err(ImportError::new("err_import_limit"));
        }
        let mut names = HashMap::new();
        let mut keys = Vec::new();
        let mut total: u64 = 0;
        for i in 0..archive.len() {
            let entry = archive
                .by_index(i)
                .map_err(|_| ImportError::new("err_import_invalid_zip"))?;
            if entry.enclosed_name().is_none() {
                return Err(ImportError::new("err_import_invalid_zip"));
            }
            let raw_name = entry.name().to_string();
            if raw_name.contains('\\') || raw_name.starts_with('/') {
                return Err(ImportError::new("err_import_invalid_zip"));
            }
            let name = normalize_zip_name(&raw_name)?;
            total = total.saturating_add(entry.size());
            if total > MAX_ZIP_UNCOMPRESSED {
                return Err(ImportError::new("err_import_limit"));
            }
            if !entry.is_dir() {
                names.entry(name.clone()).or_insert(i);
                keys.push(name);
            }
        }
        Ok(Self {
            archive,
            names,
            keys,
        })
    }

    fn read(&mut self, name: &str, max: usize) -> Result<Vec<u8>, ImportError> {
        let idx = *self
            .names
            .get(name)
            .ok_or_else(|| ImportError::new("err_import_invalid_zip"))?;
        let mut entry = self
            .archive
            .by_index(idx)
            .map_err(|_| ImportError::new("err_import_invalid_zip"))?;
        if entry.size() > max as u64 {
            return Err(ImportError::new("err_import_limit"));
        }
        let mut out = Vec::new();
        (&mut entry)
            .take(max as u64 + 1)
            .read_to_end(&mut out)
            .map_err(|_| ImportError::new("err_import_invalid_zip"))?;
        if out.len() > max {
            return Err(ImportError::new("err_import_limit"));
        }
        Ok(out)
    }

    fn find_deck_json(&self) -> Option<String> {
        self.keys
            .iter()
            .filter(|n| *n == "deck.json" || n.ends_with("/deck.json"))
            .min_by_key(|n| n.matches('/').count())
            .cloned()
    }

    fn find_anki_db(&self) -> Option<String> {
        [
            "collection.anki21",
            "collection.anki2",
            "collection.anki21b",
        ]
        .iter()
        .find_map(|wanted| {
            self.keys
                .iter()
                .filter(|n| *n == wanted || n.ends_with(&format!("/{wanted}")))
                .min_by_key(|n| n.matches('/').count())
                .cloned()
        })
    }

    fn find_named(&self, wanted: &str) -> Option<String> {
        self.keys
            .iter()
            .filter(|n| *n == wanted || n.ends_with(&format!("/{wanted}")))
            .min_by_key(|n| n.matches('/').count())
            .cloned()
    }
}

fn normalize_zip_name(raw: &str) -> Result<String, ImportError> {
    let mut parts = Vec::new();
    for part in raw.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(ImportError::new("err_import_invalid_zip"));
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Err(ImportError::new("err_import_invalid_zip"));
    }
    Ok(parts.join("/"))
}

fn safe_relative_path(raw: &str) -> Result<String, ImportError> {
    if raw.is_empty() || raw.starts_with('/') || raw.contains('\\') {
        return Err(ImportError::new("err_import_invalid_deck"));
    }
    let mut parts = Vec::new();
    for part in raw.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(ImportError::new("err_import_invalid_deck"));
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return Err(ImportError::new("err_import_invalid_deck"));
    }
    Ok(parts.join("/"))
}

// ---------------------------------------------------------------------------
// Text / image validation helpers
// ---------------------------------------------------------------------------

fn check_text(text: &str, code: &'static str) -> Result<(), ImportError> {
    if text.chars().count() > MAX_TEXT_LEN {
        return Err(ImportError::new(code));
    }
    Ok(())
}

fn trim_owned(s: &str) -> String {
    s.trim().to_string()
}

fn sanitize_orig_name(raw: &str, fallback_ext: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let mut out: String = base.chars().filter(|c| !c.is_control()).take(200).collect();
    if out.is_empty() {
        out = format!("image.{fallback_ext}");
    }
    out
}

fn validate_image(bytes: &[u8], orig_name: &str) -> Result<ParsedMedia, ImportError> {
    if bytes.is_empty() {
        return Err(ImportError::new("err_import_image"));
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(ImportError::new("err_import_image"));
    }
    let fmt = image::guess_format(bytes).map_err(|_| ImportError::new("err_import_image"))?;
    let (ext, mime) = match fmt {
        image::ImageFormat::Png => ("png", "image/png"),
        image::ImageFormat::Jpeg => ("jpg", "image/jpeg"),
        image::ImageFormat::WebP => ("webp", "image/webp"),
        image::ImageFormat::Gif => ("gif", "image/gif"),
        _ => return Err(ImportError::new("err_import_image")),
    };
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| ImportError::new("err_import_image"))?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|_| ImportError::new("err_import_image"))?;
    if width == 0 || height == 0 || width > 30_000 || height > 30_000 {
        return Err(ImportError::new("err_import_image"));
    }
    Ok(ParsedMedia {
        original_name: sanitize_orig_name(orig_name, ext),
        bytes: bytes.to_vec(),
        mime,
        ext,
        width,
        height,
    })
}

fn push_media(
    media: &mut Vec<ParsedMedia>,
    media_bytes: &mut usize,
    parsed: ParsedMedia,
) -> Result<usize, ImportError> {
    if media.len() >= MAX_IMPORT_IMAGES {
        return Err(ImportError::new("err_import_limit"));
    }
    *media_bytes = media_bytes.saturating_add(parsed.bytes.len());
    if *media_bytes > MAX_IMPORT_MEDIA_BYTES {
        return Err(ImportError::new("err_import_limit"));
    }
    media.push(parsed);
    Ok(media.len() - 1)
}

fn normalize_tags_lenient(input: &str, split_whitespace: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    for chunk in input.split(',') {
        let chunk = chunk.trim().trim_start_matches('#').trim();
        if chunk.is_empty() {
            continue;
        }
        if split_whitespace && !chunk.contains(char::is_whitespace) {
            parts.push(chunk.to_string());
        } else if split_whitespace {
            for word in chunk.split_whitespace() {
                let w = word.trim_start_matches('#').trim();
                if !w.is_empty() {
                    parts.push(w.to_string());
                }
            }
        } else {
            parts.push(chunk.to_string());
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for raw in parts {
        let tag: String = raw.trim().chars().take(MAX_TAG_LEN).collect();
        if tag.is_empty() {
            continue;
        }
        let key = tag.to_lowercase();
        if !seen.contains(&key) {
            seen.push(key);
            out.push(tag);
            if out.len() >= MAX_TAGS {
                break;
            }
        }
    }
    out.join(", ")
}

fn parse_flashnote_tags(value: &Value) -> Result<String, ImportError> {
    let joined = match value {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect::<Vec<_>>()
            .join(", "),
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        _ => return Err(ImportError::new("err_import_invalid_deck")),
    };
    normalize_tags(&joined).map_err(|_| ImportError::new("err_import_invalid_note"))
}

// ---------------------------------------------------------------------------
// FlashNote deck ZIP
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct FlashDeckFile {
    #[serde(default)]
    format: String,
    #[serde(default)]
    version: u32,
    #[serde(default)]
    deck: FlashDeckMeta,
    #[serde(default)]
    notes: Vec<FlashDeckNote>,
}

#[derive(Deserialize, Default)]
struct FlashDeckMeta {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    desired_retention: Option<f64>,
    #[serde(default)]
    new_per_day: Option<i64>,
    #[serde(default)]
    max_reviews_per_day: Option<i64>,
    #[serde(default)]
    learning_steps: Option<String>,
    #[serde(default)]
    relearning_steps: Option<String>,
}

#[derive(Deserialize, Default)]
struct FlashDeckNote {
    #[serde(rename = "type", default)]
    note_type: String,
    #[serde(default)]
    fields: Value,
    #[serde(default)]
    tags: Value,
    #[serde(default)]
    images: Vec<FlashDeckImage>,
    #[serde(default)]
    cards: Vec<FlashDeckCard>,
}

#[derive(Deserialize, Default)]
struct FlashDeckImage {
    #[serde(default)]
    id: String,
    #[serde(default)]
    file: String,
}

#[derive(Deserialize, Default)]
struct FlashDeckCard {
    #[serde(default)]
    template_key: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    due: Option<i64>,
    #[serde(default)]
    stability: Option<f64>,
    #[serde(default)]
    difficulty: Option<f64>,
    #[serde(default)]
    reps: Option<i64>,
    #[serde(default)]
    lapses: Option<i64>,
    #[serde(default)]
    last_review: Option<i64>,
    #[serde(default)]
    elapsed_days: Option<i64>,
    #[serde(default)]
    scheduled_days: Option<i64>,
    #[serde(default)]
    step_index: Option<i64>,
}

fn parse_export_state(raw: &str) -> Result<CardState, ImportError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "new" => Ok(CardState::New),
        "learning" => Ok(CardState::Learning),
        "review" => Ok(CardState::Review),
        "relearning" => Ok(CardState::Relearning),
        _ => Err(ImportError::new("err_import_invalid_note")),
    }
}

fn deck_seed_from_export(meta: &FlashDeckMeta) -> DeckSeed {
    DeckSeed {
        name: meta.name.trim().to_string(),
        description: meta.description.trim().to_string(),
        desired_retention: meta.desired_retention.unwrap_or(0.9),
        new_per_day: meta.new_per_day.unwrap_or(20),
        max_reviews_per_day: meta.max_reviews_per_day.unwrap_or(200),
        learning_steps: meta
            .learning_steps
            .clone()
            .unwrap_or_else(|| "1, 10".to_string()),
        relearning_steps: meta
            .relearning_steps
            .clone()
            .unwrap_or_else(|| "10".to_string()),
    }
}

fn parse_deck_zip(zip: &mut SafeZip<'_>, now: i64) -> Result<ParsedImport, ImportError> {
    let deck_key = zip
        .find_deck_json()
        .ok_or_else(|| ImportError::new("err_import_invalid_deck"))?;
    let root = deck_key.strip_suffix("deck.json").unwrap_or("").to_string();
    let deck_json = zip.read(&deck_key, MAX_JSON_BYTES)?;
    let parsed: FlashDeckFile = serde_json::from_slice(&deck_json)
        .map_err(|_| ImportError::new("err_import_invalid_deck"))?;
    if parsed.format != "flashnote-deck" || parsed.version != 1 {
        return Err(ImportError::new("err_import_invalid_deck"));
    }
    if parsed.notes.len() > MAX_IMPORT_NOTES {
        return Err(ImportError::new("err_import_limit"));
    }
    let deck = deck_seed_from_export(&parsed.deck);
    let mut import = ParsedImport {
        format: ImportFormat::FlashNoteDeck,
        deck,
        notes: Vec::new(),
        media: Vec::new(),
    };
    let mut media_bytes = 0usize;
    let mut media_cache: HashMap<String, usize> = HashMap::new();

    for note in parsed.notes {
        let note_type = NoteType::from_str(note.note_type.trim())
            .ok_or_else(|| ImportError::new("err_import_invalid_note"))?;
        let mut image_lookup: HashMap<String, String> = HashMap::new();
        for image in &note.images {
            image_lookup.insert(image.id.trim().to_string(), image.file.trim().to_string());
        }
        let mut load_image = |old_id: &str| -> Result<Option<usize>, ImportError> {
            let old_id = old_id.trim();
            if old_id.is_empty() {
                return Ok(None);
            }
            let Some(rel) = image_lookup.get(old_id) else {
                return Ok(None);
            };
            let rel = safe_relative_path(rel)?;
            if !rel.starts_with("images/") {
                return Err(ImportError::new("err_import_invalid_deck"));
            }
            let entry_name = format!("{root}{rel}");
            if let Some(idx) = media_cache.get(&entry_name) {
                return Ok(Some(*idx));
            }
            let bytes = zip.read(&entry_name, MAX_IMAGE_BYTES)?;
            let original = Path::new(&rel)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image");
            let media = validate_image(&bytes, original)?;
            let idx = push_media(&mut import.media, &mut media_bytes, media)?;
            media_cache.insert(entry_name, idx);
            Ok(Some(idx))
        };

        let tags = parse_flashnote_tags(&note.tags)?;
        let fields = match note_type {
            NoteType::Basic | NoteType::BasicReversed => {
                let f: BasicFields = serde_json::from_value(note.fields)
                    .map_err(|_| ImportError::new("err_import_invalid_note"))?;
                let front = trim_owned(&f.front);
                let back = trim_owned(&f.back);
                check_text(&front, "err_import_invalid_note")?;
                check_text(&back, "err_import_invalid_note")?;
                if front.is_empty() || back.is_empty() {
                    return Err(ImportError::new("err_import_invalid_note"));
                }
                ParsedFields::Basic { front, back }
            }
            NoteType::ImageQa => {
                let f: ImageQaFields = serde_json::from_value(note.fields)
                    .map_err(|_| ImportError::new("err_import_invalid_note"))?;
                let question = trim_owned(&f.question);
                let answer = trim_owned(&f.answer);
                check_text(&question, "err_import_invalid_note")?;
                check_text(&answer, "err_import_invalid_note")?;
                let question_image = load_image(f.question_image.as_deref().unwrap_or(""))?;
                let answer_image = load_image(f.answer_image.as_deref().unwrap_or(""))?;
                ParsedFields::ImageQa {
                    question,
                    question_image,
                    answer,
                    answer_image,
                }
            }
            NoteType::ImageOcclusion => {
                let mut f: OcclusionFields = serde_json::from_value(note.fields)
                    .map_err(|_| ImportError::new("err_import_invalid_note"))?;
                let image_id = load_image(&f.image_id)?
                    .ok_or_else(|| ImportError::new("err_import_invalid_note"))?;
                f.image_id = format!("pending-{image_id}");
                f.header = trim_owned(&f.header);
                f.extra = trim_owned(&f.extra);
                check_text(&f.header, "err_import_invalid_note")?;
                check_text(&f.extra, "err_import_invalid_note")?;
                validate_occlusion_fields(&f)
                    .map_err(|_| ImportError::new("err_import_invalid_note"))?;
                ParsedFields::Occlusion {
                    image_id,
                    mode: f.mode,
                    header: f.header,
                    extra: f.extra,
                    shapes: f.shapes,
                }
            }
        };
        let keys = note_keys(note_type, &fields);
        let mut cards = HashMap::new();
        for card in note.cards {
            if !keys.iter().any(|k| k == &card.template_key) {
                continue;
            }
            let schedule = ParsedSchedule {
                state: parse_export_state(&card.state)?,
                due: card.due.unwrap_or(now),
                stability: card.stability.unwrap_or(0.0),
                difficulty: card.difficulty.unwrap_or(0.0),
                reps: card.reps.unwrap_or(0),
                lapses: card.lapses.unwrap_or(0),
                last_review: card.last_review,
                elapsed_days: card.elapsed_days.unwrap_or(0),
                scheduled_days: card.scheduled_days.unwrap_or(0),
                step_index: card.step_index.unwrap_or(0),
            }
            .sanitized()?;
            cards.insert(card.template_key, schedule);
        }
        import.notes.push(ParsedNote {
            note_type,
            fields,
            tags,
            cards,
        });
    }
    Ok(import)
}

// ---------------------------------------------------------------------------
// Validation, materialisation and transactional write
// ---------------------------------------------------------------------------

fn note_keys(note_type: NoteType, fields: &ParsedFields) -> Vec<String> {
    match fields {
        ParsedFields::Basic { .. } => match note_type {
            NoteType::BasicReversed => vec!["fwd".to_string(), "rev".to_string()],
            _ => vec!["fwd".to_string()],
        },
        ParsedFields::ImageQa { .. } => vec!["fwd".to_string()],
        ParsedFields::Occlusion { mode, shapes, .. } => {
            if mode.one_card_per_shape() {
                shapes
                    .iter()
                    .map(|s| occlusion_template_key(&s.id))
                    .collect()
            } else {
                vec!["all".to_string()]
            }
        }
    }
}

fn fields_media_refs(fields: &ParsedFields) -> Vec<usize> {
    match fields {
        ParsedFields::Basic { .. } => Vec::new(),
        ParsedFields::ImageQa {
            question_image,
            answer_image,
            ..
        } => question_image
            .iter()
            .chain(answer_image.iter())
            .copied()
            .collect(),
        ParsedFields::Occlusion { image_id, .. } => vec![*image_id],
    }
}

fn materialize_fields(
    note_type: NoteType,
    fields: &ParsedFields,
    media_ids: &[String],
) -> Result<String, ImportError> {
    match fields {
        ParsedFields::Basic { front, back } => {
            check_text(front, "err_import_invalid_note")?;
            check_text(back, "err_import_invalid_note")?;
            if front.trim().is_empty() || back.trim().is_empty() {
                return Err(ImportError::new("err_import_invalid_note"));
            }
            serde_json::to_string(&BasicFields {
                front: front.clone(),
                back: back.clone(),
            })
            .map_err(|_| ImportError::new("err_import_invalid_note"))
        }
        ParsedFields::ImageQa {
            question,
            question_image,
            answer,
            answer_image,
        } => {
            if note_type != NoteType::ImageQa {
                return Err(ImportError::new("err_import_invalid_note"));
            }
            check_text(question, "err_import_invalid_note")?;
            check_text(answer, "err_import_invalid_note")?;
            let resolve = |idx: Option<usize>| -> Result<Option<String>, ImportError> {
                match idx {
                    Some(i) => media_ids
                        .get(i)
                        .cloned()
                        .map(Some)
                        .ok_or_else(|| ImportError::new("err_import_invalid_note")),
                    None => Ok(None),
                }
            };
            let q_img = resolve(*question_image)?;
            let a_img = resolve(*answer_image)?;
            let q_ok = !question.trim().is_empty() || q_img.is_some();
            let a_ok = !answer.trim().is_empty() || a_img.is_some();
            if !q_ok || !a_ok || (q_img.is_none() && a_img.is_none()) {
                return Err(ImportError::new("err_import_invalid_note"));
            }
            serde_json::to_string(&ImageQaFields {
                question: question.clone(),
                question_image: q_img,
                answer: answer.clone(),
                answer_image: a_img,
            })
            .map_err(|_| ImportError::new("err_import_invalid_note"))
        }
        ParsedFields::Occlusion {
            image_id,
            mode,
            header,
            extra,
            shapes,
        } => {
            if note_type != NoteType::ImageOcclusion {
                return Err(ImportError::new("err_import_invalid_note"));
            }
            check_text(header, "err_import_invalid_note")?;
            check_text(extra, "err_import_invalid_note")?;
            let resolved = media_ids
                .get(*image_id)
                .cloned()
                .ok_or_else(|| ImportError::new("err_import_invalid_note"))?;
            let f = OcclusionFields {
                image_id: resolved,
                mode: *mode,
                header: header.clone(),
                extra: extra.clone(),
                shapes: shapes.clone(),
            };
            validate_occlusion_fields(&f)
                .map_err(|_| ImportError::new("err_import_invalid_note"))?;
            serde_json::to_string(&f).map_err(|_| ImportError::new("err_import_invalid_note"))
        }
    }
}

fn validate_parsed_import(parsed: &mut ParsedImport) -> Result<(), ImportError> {
    if parsed.notes.is_empty() {
        return Err(ImportError::new("err_import_empty"));
    }
    if parsed.notes.len() > MAX_IMPORT_NOTES {
        return Err(ImportError::new("err_import_limit"));
    }
    if parsed.media.len() > MAX_IMPORT_IMAGES {
        return Err(ImportError::new("err_import_limit"));
    }
    let total_cards: usize = parsed
        .notes
        .iter()
        .map(|n| note_keys(n.note_type, &n.fields).len())
        .sum();
    if total_cards > MAX_IMPORT_CARDS {
        return Err(ImportError::new("err_import_limit"));
    }
    let dummy_ids: Vec<String> = (0..parsed.media.len())
        .map(|i| format!("pending-{i}"))
        .collect();
    for note in parsed.notes.iter_mut() {
        note.tags =
            normalize_tags(&note.tags).map_err(|_| ImportError::new("err_import_invalid_note"))?;
        if note.note_type == NoteType::ImageQa
            && !matches!(note.fields, ParsedFields::ImageQa { .. })
        {
            return Err(ImportError::new("err_import_invalid_note"));
        }
        if note.note_type == NoteType::ImageOcclusion
            && !matches!(note.fields, ParsedFields::Occlusion { .. })
        {
            return Err(ImportError::new("err_import_invalid_note"));
        }
        for schedule in note.cards.values() {
            schedule.clone().sanitized()?;
        }
        let keys = note_keys(note.note_type, &note.fields);
        let _ = template_keys(
            note.note_type,
            &materialize_fields(note.note_type, &note.fields, &dummy_ids)?,
        )
        .map_err(|_| ImportError::new("err_import_invalid_note"))?;
        if keys.is_empty() {
            return Err(ImportError::new("err_import_invalid_note"));
        }
    }
    Ok(())
}

fn write_import(
    conn: &Connection,
    media_dir: &Path,
    parsed: &ParsedImport,
    mode: ImportMode,
    name_override: Option<&str>,
    now: i64,
) -> Result<ImportReport, ImportError> {
    use std::path::PathBuf;

    let mut new_files: Vec<PathBuf> = Vec::new();
    let mut unused_files: Vec<PathBuf> = Vec::new();
    let outcome: Result<ImportReport, ImportError> = (|| {
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| ImportError::internal(format!("begin transaction: {e}")))?;

        let deck_id = match mode {
            ImportMode::NewDeck => {
                let override_present = name_override.map(|s| !s.trim().is_empty()).unwrap_or(false);
                let raw_name = if override_present {
                    name_override.unwrap_or("").trim().to_string()
                } else if !parsed.deck.name.trim().is_empty() {
                    parsed.deck.name.trim().to_string()
                } else {
                    "Imported deck".to_string()
                };
                let validated = validate_deck_form(
                    &raw_name,
                    &parsed.deck.description,
                    &format!("{:.2}", parsed.deck.desired_retention),
                    &parsed.deck.new_per_day.to_string(),
                    &parsed.deck.max_reviews_per_day.to_string(),
                    &parsed.deck.learning_steps,
                    &parsed.deck.relearning_steps,
                )
                .map_err(|key| {
                    if override_present && matches!(key, "err_deck_name" | "err_deck_name_long") {
                        ImportError::new("err_import_name")
                    } else {
                        ImportError::new("err_import_invalid_deck")
                    }
                })?;
                db::create_deck(&tx, &validated, now)
                    .map_err(|e| ImportError::internal(format!("create deck: {e}")))?
            }
            ImportMode::Merge(id) => {
                db::get_deck(&tx, id)
                    .map_err(|e| ImportError::internal(format!("lookup deck: {e}")))?
                    .ok_or_else(|| ImportError::new("err_import_target"))?;
                id
            }
        };

        let mut media_ids: Vec<String> = vec![String::new(); parsed.media.len()];
        let mut media_created = vec![false; parsed.media.len()];
        let mut media_paths: Vec<Option<PathBuf>> = vec![None; parsed.media.len()];
        let mut media_used = vec![false; parsed.media.len()];
        let mut images_added = 0usize;

        for (idx, m) in parsed.media.iter().enumerate() {
            let mut reused_id: Option<String> = None;
            let candidates =
                db::find_media_by_name_size(&tx, &m.original_name, m.bytes.len() as i64)
                    .map_err(|e| ImportError::internal(format!("lookup media: {e}")))?;
            for existing in candidates {
                if existing.width != m.width as i64
                    || existing.height != m.height as i64
                    || existing.mime != m.mime
                {
                    continue;
                }
                let path = media_dir.join(&existing.filename);
                if let Ok(existing_bytes) = fs::read(&path) {
                    if existing_bytes == m.bytes {
                        reused_id = Some(existing.id);
                        break;
                    }
                }
            }
            if let Some(id) = reused_id {
                media_ids[idx] = id;
                continue;
            }
            let id = Uuid::new_v4().to_string();
            let filename = format!("{id}.{}", m.ext);
            let path = media_dir.join(&filename);
            new_files.push(path.clone());
            fs::write(&path, &m.bytes)
                .map_err(|e| ImportError::internal(format!("write media: {e}")))?;
            media_paths[idx] = Some(path);
            let media = Media {
                id: id.clone(),
                filename,
                original_name: m.original_name.clone(),
                mime: m.mime.to_string(),
                width: m.width as i64,
                height: m.height as i64,
                size: m.bytes.len() as i64,
                created_at: now,
            };
            db::insert_media(&tx, &media)
                .map_err(|e| ImportError::internal(format!("insert media: {e}")))?;
            media_ids[idx] = id;
            media_created[idx] = true;
            images_added += 1;
        }

        let mut notes_added = 0usize;
        let mut notes_skipped = 0usize;
        let mut cards_added = 0usize;
        for note in &parsed.notes {
            let fields_json = materialize_fields(note.note_type, &note.fields, &media_ids)?;
            if let ImportMode::Merge(target) = mode {
                let exists =
                    db::note_exists_exact(&tx, target, note.note_type, &fields_json, &note.tags)
                        .map_err(|e| ImportError::internal(format!("dedupe note: {e}")))?;
                if exists {
                    notes_skipped += 1;
                    continue;
                }
            }
            let keys = note_keys(note.note_type, &note.fields);
            let mut cards = Vec::with_capacity(keys.len());
            for key in keys {
                let schedule = note
                    .cards
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| ParsedSchedule::new(now))
                    .sanitized()?;
                cards.push(ImportedCard {
                    template_key: key,
                    state: schedule.state,
                    due: schedule.due,
                    stability: schedule.stability,
                    difficulty: schedule.difficulty,
                    reps: schedule.reps,
                    lapses: schedule.lapses,
                    last_review: schedule.last_review,
                    elapsed_days: schedule.elapsed_days,
                    scheduled_days: schedule.scheduled_days,
                    step_index: schedule.step_index,
                });
            }
            db::insert_imported_note(
                &tx,
                deck_id,
                note.note_type,
                &fields_json,
                &note.tags,
                &cards,
                now,
            )
            .map_err(|e| ImportError::internal(format!("insert note: {e}")))?;
            notes_added += 1;
            cards_added += cards.len();
            for idx in fields_media_refs(&note.fields) {
                if idx < media_used.len() {
                    media_used[idx] = true;
                }
            }
        }

        for idx in 0..parsed.media.len() {
            if media_created[idx] && !media_used[idx] {
                tx.execute("DELETE FROM media WHERE id=?1", params![media_ids[idx]])
                    .map_err(|e| ImportError::internal(format!("cleanup media row: {e}")))?;
                if let Some(path) = media_paths[idx].take() {
                    unused_files.push(path);
                }
            }
        }

        tx.commit()
            .map_err(|e| ImportError::internal(format!("commit import: {e}")))?;
        Ok(ImportReport {
            deck_id,
            format: parsed.format,
            notes_added,
            notes_skipped,
            cards_added,
            images_added,
        })
    })();

    match outcome {
        Ok(report) => {
            for path in unused_files {
                let _ = fs::remove_file(path);
            }
            Ok(report)
        }
        Err(err) => {
            for path in new_files {
                let _ = fs::remove_file(path);
            }
            Err(err)
        }
    }
}

// ---------------------------------------------------------------------------
// CSV import
// ---------------------------------------------------------------------------

fn looks_like_csv(text: &str) -> bool {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        return line.contains([',', ';', '\t', '|']);
    }
    false
}

fn detect_delimiter(line: &str) -> char {
    let mut counts = [0usize; 4];
    let candidates = [',', ';', '\t', '|'];
    for ch in line.chars() {
        if let Some(i) = candidates.iter().position(|c| *c == ch) {
            counts[i] += 1;
        }
    }
    let mut best = 0;
    for i in 1..counts.len() {
        if counts[i] > counts[best] {
            best = i;
        }
    }
    candidates[best]
}

fn parse_csv_records(text: &str, delimiter: char) -> Result<Vec<Vec<String>>, ImportError> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }
        match ch {
            '"' if field.is_empty() => in_quotes = true,
            c if c == delimiter => {
                if row.len() >= MAX_CSV_FIELDS {
                    return Err(ImportError::new("err_import_invalid_csv"));
                }
                row.push(std::mem::take(&mut field));
            }
            '\n' => {
                if row.len() >= MAX_CSV_FIELDS {
                    return Err(ImportError::new("err_import_invalid_csv"));
                }
                row.push(std::mem::take(&mut field));
                if row.iter().any(|c| !c.trim().is_empty()) {
                    rows.push(std::mem::take(&mut row));
                } else {
                    row.clear();
                }
            }
            '\r' => {}
            _ => field.push(ch),
        }
    }
    if in_quotes {
        return Err(ImportError::new("err_import_invalid_csv"));
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if row.iter().any(|c| !c.trim().is_empty()) {
            rows.push(row);
        }
    }
    Ok(rows)
}

#[derive(Default)]
struct CsvColumns {
    ty: Option<usize>,
    front: Option<usize>,
    back: Option<usize>,
    question: Option<usize>,
    answer: Option<usize>,
    tags: Option<usize>,
}

fn split_csv_columns(rest: &str) -> Vec<String> {
    let parts: Vec<String> = if rest.contains('\t') {
        rest.split('\t').map(|s| s.trim().to_string()).collect()
    } else if rest.contains("\\t") {
        rest.split("\\t").map(|s| s.trim().to_string()).collect()
    } else if rest.contains(',') {
        rest.split(',').map(|s| s.trim().to_string()).collect()
    } else if rest.contains(';') {
        rest.split(';').map(|s| s.trim().to_string()).collect()
    } else if rest.contains('|') {
        rest.split('|').map(|s| s.trim().to_string()).collect()
    } else {
        vec![rest.trim().to_string()]
    };
    parts
}

fn map_csv_columns(cols: &[String]) -> CsvColumns {
    let mut mapped = CsvColumns::default();
    for (i, raw) in cols.iter().enumerate() {
        let name = raw.trim().to_ascii_lowercase();
        match name.as_str() {
            "type" | "note_type" | "note type" | "tipo" => mapped.ty = Some(i),
            "front" | "frente" => mapped.front = Some(i),
            "back" | "verso" | "reverse" => mapped.back = Some(i),
            "question" | "pergunta" => mapped.question = Some(i),
            "answer" | "resposta" => mapped.answer = Some(i),
            "tags" | "tag" => mapped.tags = Some(i),
            _ => {}
        }
    }
    mapped
}

fn parse_text_note_type(raw: &str) -> Result<NoteType, ImportError> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s == "basic" || s == "basic (and reversed)" || s == "basic_reversed" {
        if s.contains("revers") {
            Ok(NoteType::BasicReversed)
        } else {
            Ok(NoteType::Basic)
        }
    } else if s.contains("revers") {
        Ok(NoteType::BasicReversed)
    } else if s.contains("cloze")
        || s.contains("image")
        || s.contains("occlusion")
        || s.contains("imagem")
    {
        Err(ImportError::new("err_import_invalid_csv"))
    } else {
        Ok(NoteType::Basic)
    }
}

fn make_basic_note(
    note_type: NoteType,
    front: &str,
    back: &str,
    tags: String,
    code: &'static str,
) -> Result<ParsedNote, ImportError> {
    let front = front.trim().to_string();
    let back = back.trim().to_string();
    if front.is_empty() || back.is_empty() {
        return Err(ImportError::new(code));
    }
    if front.chars().count() > MAX_TEXT_LEN || back.chars().count() > MAX_TEXT_LEN {
        return Err(ImportError::new("err_import_limit"));
    }
    Ok(ParsedNote {
        note_type,
        fields: ParsedFields::Basic { front, back },
        tags,
        cards: HashMap::new(),
    })
}

fn parse_csv(text: &str, filename: &str) -> Result<ParsedImport, ImportError> {
    let mut offset = 0usize;
    let mut meta_sep: Option<char> = None;
    let mut meta_columns: Option<Vec<String>> = None;
    let mut meta_tags_col: Option<usize> = None;
    let mut meta_type_col: Option<usize> = None;
    let mut html = false;
    while offset < text.len() {
        let line_end = text[offset..]
            .find('\n')
            .map(|i| offset + i + 1)
            .unwrap_or(text.len());
        let line = text[offset..line_end].trim_end_matches(['\r', '\n']);
        let trimmed = line.trim();
        if !trimmed.starts_with('#') {
            break;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("#separator:") {
            meta_sep = match rest.trim() {
                "comma" | "," => Some(','),
                "tab" | "\\t" | "\t" => Some('\t'),
                "semicolon" | ";" => Some(';'),
                "pipe" | "|" => Some('|'),
                _ => None,
            };
        } else if let Some(rest) = trimmed.strip_prefix("#columns:") {
            meta_columns = Some(split_csv_columns(rest));
        } else if let Some(rest) = lower.strip_prefix("#columns:") {
            meta_columns = Some(split_csv_columns(rest));
        } else if let Some(rest) = lower.strip_prefix("#tags column:") {
            meta_tags_col = rest
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1));
        } else if let Some(rest) = lower.strip_prefix("#notetype column:") {
            meta_type_col = rest
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1));
        } else if lower.starts_with("#html:") {
            html = lower.contains("true") || lower.contains("yes");
        }
        offset = line_end;
    }
    let body = &text[offset..];
    if body.trim().is_empty() {
        return Err(ImportError::new("err_import_empty"));
    }
    let delimiter = meta_sep.unwrap_or_else(|| {
        let first = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        detect_delimiter(first)
    });
    let records = parse_csv_records(body, delimiter)?;
    if records.len() > MAX_IMPORT_NOTES {
        return Err(ImportError::new("err_import_limit"));
    }
    let mut rows = records.into_iter().peekable();
    let (columns, skip_first) = if let Some(cols) = meta_columns {
        (map_csv_columns(&cols), false)
    } else if let Some(first) = rows.peek() {
        let mapped = map_csv_columns(first);
        if (mapped.front.is_some() && mapped.back.is_some())
            || (mapped.question.is_some() && mapped.answer.is_some())
        {
            (mapped, true)
        } else {
            (
                CsvColumns {
                    front: Some(0),
                    back: Some(1),
                    tags: if first.len() > 2 { Some(2) } else { None },
                    ..Default::default()
                },
                false,
            )
        }
    } else {
        return Err(ImportError::new("err_import_empty"));
    };
    let mut columns = columns;
    if let Some(idx) = meta_tags_col {
        columns.tags = Some(idx);
    }
    if let Some(idx) = meta_type_col {
        columns.ty = Some(idx);
    }
    if skip_first {
        rows.next();
    }
    let mut notes = Vec::new();
    for row in rows {
        if row.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        if row.len() > MAX_CSV_FIELDS {
            return Err(ImportError::new("err_import_invalid_csv"));
        }
        let get = |idx: Option<usize>| -> &str {
            idx.and_then(|i| row.get(i))
                .map(String::as_str)
                .unwrap_or("")
        };
        let note_type = parse_text_note_type(get(columns.ty))?;
        let raw_front = if columns.front.is_some() && columns.back.is_some() {
            get(columns.front)
        } else if columns.question.is_some() && columns.answer.is_some() {
            get(columns.question)
        } else {
            get(columns.front)
        };
        let raw_back = if columns.front.is_some() && columns.back.is_some() {
            get(columns.back)
        } else if columns.question.is_some() && columns.answer.is_some() {
            get(columns.answer)
        } else {
            get(columns.back)
        };
        let (front, back) = if html {
            let (f, _) = html_to_text_and_images(raw_front);
            let (b, _) = html_to_text_and_images(raw_back);
            (f, b)
        } else {
            (raw_front.to_string(), raw_back.to_string())
        };
        let tags_raw = get(columns.tags).trim();
        let tags = normalize_tags_lenient(tags_raw, true);
        notes.push(make_basic_note(
            note_type,
            &front,
            &back,
            tags,
            "err_import_invalid_csv",
        )?);
    }
    Ok(ParsedImport {
        format: ImportFormat::Csv,
        deck: DeckSeed {
            name: fallback_name(filename),
            ..Default::default()
        },
        notes,
        media: Vec::new(),
    })
}

// ---------------------------------------------------------------------------
// Markdown import
// ---------------------------------------------------------------------------

fn looks_like_markdown(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("## front")
        || lower.contains("## frente")
        || lower.contains("## question")
        || lower.contains("## pergunta")
        || lower.contains("\nfront:")
        || lower.starts_with("front:")
        || lower.contains("\nfrente:")
        || lower.starts_with("frente:")
        || lower.contains("\nq:")
        || lower.starts_with("q:")
        || lower.contains("\np:")
        || lower.starts_with("p:")
}

fn split_markdown_blocks(text: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if line.trim() == "---" {
            if !current.trim().is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            current.push_str(line);
            current.push('\n');
        }
    }
    if !current.trim().is_empty() {
        blocks.push(current);
    }
    blocks
}

fn markdown_heading_key(line: &str) -> Option<&'static str> {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 4 {
        return None;
    }
    let rest = trimmed[hashes..]
        .trim()
        .trim_end_matches(':')
        .trim()
        .to_ascii_lowercase();
    match rest.as_str() {
        "front" | "frente" => Some("front"),
        "back" | "verso" => Some("back"),
        "question" | "pergunta" => Some("question"),
        "answer" | "resposta" => Some("answer"),
        _ => None,
    }
}

fn markdown_label(line: &str) -> Option<(&'static str, &str)> {
    let trimmed = line.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    let prefixes: [(&str, &'static str); 9] = [
        ("front:", "front"),
        ("frente:", "front"),
        ("question:", "front"),
        ("pergunta:", "front"),
        ("q:", "front"),
        ("back:", "back"),
        ("verso:", "back"),
        ("answer:", "back"),
        ("resposta:", "back"),
    ];
    for (prefix, key) in prefixes {
        if lower.starts_with(prefix) {
            return Some((key, &trimmed[prefix.len()..]));
        }
    }
    if lower.starts_with("a:") || lower.starts_with("r:") {
        return Some(("back", &trimmed[2..]));
    }
    if lower.starts_with("p:") {
        return Some(("front", &trimmed[2..]));
    }
    if lower.starts_with("tags:") {
        return Some(("tags", &trimmed[5..]));
    }
    None
}

fn parse_markdown_metadata(block: &str) -> (NoteType, String) {
    let mut note_type = NoteType::Basic;
    let mut tags = String::new();
    let mut lines = block.lines().peekable();
    let mut inspected = 0usize;
    while let Some(line) = lines.next() {
        if inspected > 40 {
            break;
        }
        inspected += 1;
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = trimmed.strip_prefix("- **Type:**") {
            if rest.to_ascii_lowercase().contains("revers") {
                note_type = NoteType::BasicReversed;
            }
        } else if lower.starts_with("type:") || lower.starts_with("tipo:") {
            if lower.contains("revers") {
                note_type = NoteType::BasicReversed;
            }
        } else if let Some(rest) = trimmed.strip_prefix("- **Tags:**") {
            let cleaned = rest.trim().trim_matches('—').trim();
            if !cleaned.is_empty() && cleaned != "-" {
                let cleaned = cleaned.replace('#', "");
                tags = normalize_tags_lenient(&cleaned, false);
            }
        } else if let Some(rest) = trimmed.strip_prefix("Tags:") {
            let cleaned = rest.trim().replace('#', "");
            if !cleaned.is_empty() {
                tags = normalize_tags_lenient(&cleaned, false);
            }
        }
    }
    (note_type, tags)
}

fn strip_markdown_metadata_lines(block: &str) -> String {
    let mut out = String::new();
    for line in block.lines() {
        let trimmed = line.trim();
        let skip = trimmed.starts_with("- **ID:**")
            || trimmed.starts_with("- **Type:**")
            || trimmed.starts_with("- **Tags:**")
            || trimmed.starts_with("- **Cards:**")
            || trimmed.starts_with("# Note ");
        if !skip {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

fn parse_markdown_sections(block: &str) -> Option<HashMap<&'static str, String>> {
    let mut sections: HashMap<&'static str, String> = HashMap::new();
    let mut current: Option<&'static str> = None;
    let mut found = false;
    for line in block.lines() {
        if let Some(key) = markdown_heading_key(line) {
            found = true;
            current = Some(key);
            sections.entry(key).or_default();
        } else if let Some(key) = current {
            let buf = sections.entry(key).or_default();
            if !buf.is_empty() {
                buf.push('\n');
            }
            buf.push_str(line);
        }
    }
    if found {
        for value in sections.values_mut() {
            *value = value.trim().to_string();
        }
        Some(sections)
    } else {
        None
    }
}

fn parse_markdown_label_notes(block: &str) -> Option<Vec<(String, String, String)>> {
    let mut results: Vec<(String, String, String)> = Vec::new();
    let mut front: Option<String> = None;
    let mut back: Option<String> = None;
    let mut block_tags = String::new();
    let mut saw_label = false;
    let flush = |front: &mut Option<String>,
                 back: &mut Option<String>,
                 results: &mut Vec<(String, String, String)>,
                 tags: &str| {
        if let (Some(f), Some(b)) = (front.take(), back.take()) {
            results.push((f, b, tags.to_string()));
        } else {
            *front = None;
            *back = None;
        }
    };
    for line in block.lines() {
        if let Some((kind, rest)) = markdown_label(line) {
            match kind {
                "front" => {
                    saw_label = true;
                    if front.is_some() && back.is_some() {
                        flush(&mut front, &mut back, &mut results, &block_tags);
                    }
                    if front.is_some() && back.is_none() {
                        if let Some(f) = front.as_mut() {
                            if !f.is_empty() {
                                f.push('\n');
                            }
                            f.push_str(rest.trim());
                        }
                    } else {
                        front = Some(rest.trim().to_string());
                        back = None;
                    }
                }
                "back" => {
                    saw_label = true;
                    if let Some(b) = back.as_mut() {
                        if !b.is_empty() {
                            b.push('\n');
                        }
                        b.push_str(rest.trim());
                    } else if front.is_some() {
                        back = Some(rest.trim().to_string());
                    }
                }
                "tags" => {
                    block_tags = normalize_tags_lenient(&rest.replace('#', ""), false);
                }
                _ => {}
            }
        } else if let Some(b) = back.as_mut() {
            if !b.is_empty() {
                b.push('\n');
            }
            b.push_str(line);
        } else if let Some(f) = front.as_mut() {
            if !f.is_empty() {
                f.push('\n');
            }
            f.push_str(line);
        }
    }
    if front.is_some() && back.is_some() {
        flush(&mut front, &mut back, &mut results, &block_tags);
    }
    if saw_label {
        let cleaned = results
            .into_iter()
            .map(|(f, b, t)| (f.trim().to_string(), b.trim().to_string(), t))
            .filter(|(f, b, _)| !f.is_empty() && !b.is_empty())
            .collect::<Vec<_>>();
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

fn parse_markdown_block(block: &str, allow_fallback: bool) -> Result<Vec<ParsedNote>, ImportError> {
    let (note_type, meta_tags) = parse_markdown_metadata(block);
    let cleaned = strip_markdown_metadata_lines(block);
    let mut notes = Vec::new();
    if let Some(sections) = parse_markdown_sections(&cleaned) {
        let (front, back) = if sections.contains_key("front") || sections.contains_key("back") {
            (
                sections.get("front").cloned().unwrap_or_default(),
                sections.get("back").cloned().unwrap_or_default(),
            )
        } else {
            (
                sections.get("question").cloned().unwrap_or_default(),
                sections.get("answer").cloned().unwrap_or_default(),
            )
        };
        notes.push(make_basic_note(
            note_type,
            &front,
            &back,
            meta_tags,
            "err_import_invalid_markdown",
        )?);
        return Ok(notes);
    }
    if let Some(label_notes) = parse_markdown_label_notes(&cleaned) {
        for (front, back, tags) in label_notes {
            let tags = if tags.is_empty() {
                meta_tags.clone()
            } else {
                tags
            };
            notes.push(make_basic_note(
                note_type,
                &front,
                &back,
                tags,
                "err_import_invalid_markdown",
            )?);
        }
        return Ok(notes);
    }
    if allow_fallback {
        let text = cleaned.trim();
        if text.is_empty() {
            return Err(ImportError::new("err_import_invalid_markdown"));
        }
        let (front, back) = if let Some(idx) = text.find("\n\n") {
            (text[..idx].trim(), text[idx + 2..].trim())
        } else if let Some(idx) = text.find('\n') {
            (text[..idx].trim(), text[idx + 1..].trim())
        } else {
            ("", "")
        };
        if front.is_empty() || back.is_empty() {
            return Err(ImportError::new("err_import_invalid_markdown"));
        }
        notes.push(make_basic_note(
            note_type,
            front,
            back,
            meta_tags,
            "err_import_invalid_markdown",
        )?);
        return Ok(notes);
    }
    Ok(notes)
}

fn parse_markdown(text: &str, filename: &str) -> Result<ParsedImport, ImportError> {
    let blocks = split_markdown_blocks(text);
    if blocks.is_empty() {
        return Err(ImportError::new("err_import_empty"));
    }
    let mut notes: Vec<ParsedNote> = Vec::new();
    if blocks.len() == 1 {
        notes = parse_markdown_block(&blocks[0], true)?;
    } else {
        let mut strict_notes = Vec::new();
        let mut all_strict = true;
        for block in &blocks {
            match parse_markdown_block(block, false) {
                Ok(mut parsed) if !parsed.is_empty() => strict_notes.append(&mut parsed),
                _ => {
                    all_strict = false;
                    break;
                }
            }
        }
        if all_strict && !strict_notes.is_empty() {
            notes = strict_notes;
        } else if blocks.len() == 2 {
            let (note_type, tags) = parse_markdown_metadata(&blocks[0]);
            notes.push(make_basic_note(
                note_type,
                strip_markdown_metadata_lines(&blocks[0]).trim(),
                strip_markdown_metadata_lines(&blocks[1]).trim(),
                tags,
                "err_import_invalid_markdown",
            )?);
        } else if blocks.len() % 2 == 0 {
            for pair in blocks.chunks(2) {
                notes.push(make_basic_note(
                    NoteType::Basic,
                    strip_markdown_metadata_lines(&pair[0]).trim(),
                    strip_markdown_metadata_lines(&pair[1]).trim(),
                    String::new(),
                    "err_import_invalid_markdown",
                )?);
            }
        } else {
            return Err(ImportError::new("err_import_invalid_markdown"));
        }
    }
    if notes.len() > MAX_IMPORT_NOTES {
        return Err(ImportError::new("err_import_limit"));
    }
    Ok(ParsedImport {
        format: ImportFormat::Markdown,
        deck: DeckSeed {
            name: fallback_name(filename),
            ..Default::default()
        },
        notes,
        media: Vec::new(),
    })
}

// ---------------------------------------------------------------------------
// HTML helpers for Anki fields
// ---------------------------------------------------------------------------

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(rel_end) = input[i + 1..].find(';') {
                let end = i + 1 + rel_end;
                if end - i <= 12 {
                    let entity = &input[i + 1..end];
                    let replacement = match entity.to_ascii_lowercase().as_str() {
                        "amp" => Some('&'),
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "quot" => Some('"'),
                        "apos" | "#39" => Some('\''),
                        "nbsp" => Some(' '),
                        _ => {
                            if let Some(hex) = entity
                                .strip_prefix("#x")
                                .or_else(|| entity.strip_prefix("#X"))
                            {
                                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                            } else if let Some(dec) = entity.strip_prefix('#') {
                                dec.parse::<u32>().ok().and_then(char::from_u32)
                            } else {
                                None
                            }
                        }
                    };
                    if let Some(ch) = replacement {
                        out.push(ch);
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn extract_img_src(tag: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len()
            && (bytes[i].is_ascii_whitespace()
                || bytes[i] == b'<'
                || bytes[i] == b'/'
                || bytes[i] == b'>')
        {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = &lower[start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            if bytes[i] == b'"' || bytes[i] == b'\'' {
                let quote = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                let raw = &tag[val_start..i];
                if i < bytes.len() {
                    i += 1;
                }
                if name == "src" {
                    return Some(decode_html_entities(raw));
                }
            } else {
                let val_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                let raw = &tag[val_start..i];
                if name == "src" {
                    return Some(decode_html_entities(raw));
                }
            }
        } else if i == start {
            i += 1;
        }
    }
    None
}
fn clean_html_text(text: &str) -> String {
    let mut out = decode_html_entities(text).replace('\u{a0}', " ");
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    out.trim().to_string()
}

fn html_to_text_and_images(input: &str) -> (String, Vec<String>) {
    let mut text = String::new();
    let mut images = Vec::new();
    let mut i = 0usize;
    let bytes = input.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(rel) = input[i + 1..].find('>') {
                let end = i + 1 + rel;
                let tag = &input[i + 1..end];
                let trimmed = tag.trim_start();
                let lower = trimmed.to_ascii_lowercase();
                if lower.starts_with("img")
                    && lower
                        .chars()
                        .nth(3)
                        .map(|c| c.is_whitespace() || c == '/')
                        .unwrap_or(true)
                {
                    if let Some(src) = extract_img_src(trimmed) {
                        images.push(src);
                    }
                } else if lower.starts_with("br")
                    || lower.starts_with("/p")
                    || lower.starts_with("/div")
                    || lower.starts_with("/li")
                    || lower.starts_with("/tr")
                    || lower.starts_with("/h1")
                    || lower.starts_with("/h2")
                    || lower.starts_with("/h3")
                    || lower.starts_with("/h4")
                {
                    if !text.ends_with('\n') {
                        text.push('\n');
                    }
                } else if lower.starts_with("p")
                    || lower.starts_with("div")
                    || lower.starts_with("li")
                    || lower.starts_with("tr")
                {
                    if !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                } else if lower.starts_with("script") || lower.starts_with("style") {
                    let close = if lower.starts_with("script") {
                        "</script>"
                    } else {
                        "</style>"
                    };
                    if let Some(pos) = input[end + 1..].to_ascii_lowercase().find(close) {
                        i = end + 1 + pos + close.len();
                        continue;
                    }
                }
                i = end + 1;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        text.push(ch);
        i += ch.len_utf8();
    }
    (clean_html_text(&text), images)
}

fn zstd_decompress_limited(bytes: &[u8], max: usize) -> Result<Vec<u8>, ImportError> {
    let decoder = zstd::stream::read::Decoder::new(Cursor::new(bytes))
        .map_err(|_| ImportError::new("err_import_invalid_anki"))?;
    let mut out = Vec::new();
    decoder
        .take(max as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| ImportError::new("err_import_invalid_anki"))?;
    if out.len() > max {
        return Err(ImportError::new("err_import_limit"));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Anki package (.apkg / .colpkg)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct AnkiModel {
    name: String,
    kind: i64,
    template_count: usize,
}

#[derive(Clone, Debug)]
struct AnkiCardRow {
    nid: i64,
    did: i64,
    ord: i64,
    card_type: i64,
    due: i64,
    ivl: i64,
    factor: i64,
    reps: i64,
    lapses: i64,
    mod_ts: i64,
}

fn json_i64(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|v| i64::try_from(v).ok()))
        .or_else(|| value.as_f64().filter(|v| v.is_finite()).map(|v| v as i64))
        .or_else(|| value.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn parse_anki_models(raw: &str) -> HashMap<i64, AnkiModel> {
    let mut out = HashMap::new();
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return out;
    };
    let mut entries: Vec<(Option<i64>, &Value)> = Vec::new();
    if let Some(obj) = value.as_object() {
        for (key, item) in obj {
            entries.push((key.parse::<i64>().ok(), item));
        }
    } else if let Some(arr) = value.as_array() {
        for item in arr {
            entries.push((None, item));
        }
    }
    for (key_id, item) in entries {
        if !item.is_object() {
            continue;
        }
        let Some(id) = item.get("id").and_then(json_i64).or(key_id) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Basic")
            .to_string();
        let kind = item.get("type").and_then(json_i64).unwrap_or(0);
        let template_count = item
            .get("tmpls")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(1);
        out.insert(
            id,
            AnkiModel {
                name,
                kind,
                template_count,
            },
        );
    }
    out
}

fn parse_anki_decks(raw: &str) -> HashMap<i64, String> {
    let mut out = HashMap::new();
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return out;
    };
    let mut entries: Vec<(Option<i64>, &Value)> = Vec::new();
    if let Some(obj) = value.as_object() {
        for (key, item) in obj {
            entries.push((key.parse::<i64>().ok(), item));
        }
    } else if let Some(arr) = value.as_array() {
        for item in arr {
            entries.push((None, item));
        }
    }
    for (key_id, item) in entries {
        if !item.is_object() {
            continue;
        }
        let Some(id) = item.get("id").and_then(json_i64).or(key_id) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if !name.is_empty() {
            out.insert(id, name);
        }
    }
    out
}

fn load_anki_media_map(
    zip: &mut SafeZip<'_>,
    root: &str,
) -> Result<HashMap<String, String>, ImportError> {
    let Some(entry) = zip.find_named("media") else {
        return Ok(HashMap::new());
    };
    let mut bytes = zip.read(&entry, MAX_ANKI_MEDIA_JSON_BYTES)?;
    if bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        bytes = zstd_decompress_limited(&bytes, MAX_ANKI_MEDIA_JSON_BYTES)?;
    }
    if bytes.is_empty() {
        return Ok(HashMap::new());
    }
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| ImportError::new("err_import_invalid_anki"))?;
    let Some(obj) = value.as_object() else {
        return Err(ImportError::new("err_import_invalid_anki"));
    };
    let mut map = HashMap::new();
    for (key, val) in obj {
        let Some(name) = val.as_str() else {
            continue;
        };
        if key.is_empty() || key == "." || key == ".." || key.contains('/') || key.contains('\\') {
            return Err(ImportError::new("err_import_invalid_anki"));
        }
        let entry = if !root.is_empty() && !zip.names.contains_key(key) {
            let prefixed = format!("{root}{key}");
            if zip.names.contains_key(&prefixed) {
                prefixed
            } else {
                key.clone()
            }
        } else {
            key.clone()
        };
        map.insert(name.to_string(), entry);
    }
    Ok(map)
}

fn load_anki_image(
    zip: &mut SafeZip<'_>,
    media_map: &HashMap<String, String>,
    filename: &str,
    media: &mut Vec<ParsedMedia>,
    media_bytes: &mut usize,
    cache: &mut HashMap<String, usize>,
) -> Result<Option<usize>, ImportError> {
    let Some(entry) = media_map.get(filename) else {
        return Ok(None);
    };
    if let Some(idx) = cache.get(filename) {
        return Ok(Some(*idx));
    }
    let bytes = zip.read(entry, MAX_IMAGE_BYTES)?;
    let parsed = validate_image(&bytes, filename)?;
    let idx = push_media(media, media_bytes, parsed)?;
    cache.insert(filename.to_string(), idx);
    Ok(Some(idx))
}

fn decode_percent(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let val = u8::from_str_radix(hex, 16).ok()?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn lookup_anki_media_key(media_map: &HashMap<String, String>, src: &str) -> Option<String> {
    let src = src.trim();
    if src.is_empty()
        || src.starts_with("data:")
        || src.starts_with("http://")
        || src.starts_with("https://")
    {
        return None;
    }
    if media_map.contains_key(src) {
        return Some(src.to_string());
    }
    let decoded = decode_percent(src)?;
    if media_map.contains_key(&decoded) {
        return Some(decoded);
    }
    None
}

fn first_local_anki_image(
    media_map: &HashMap<String, String>,
    sources: &[String],
) -> Option<String> {
    for src in sources {
        if let Some(key) = lookup_anki_media_key(media_map, src) {
            return Some(key);
        }
    }
    None
}

fn anki_schedule(card: &AnkiCardRow, crt: i64, now: i64) -> Result<ParsedSchedule, ImportError> {
    let card_type = card.card_type;
    let state = match card_type {
        0 => CardState::New,
        1 => CardState::Learning,
        2 => CardState::Review,
        3 => CardState::Relearning,
        _ => return Err(ImportError::new("err_import_invalid_anki")),
    };
    let due = match card_type {
        0 => now,
        1 | 3 => {
            if card.due > 1_000_000_000 {
                card.due
            } else if crt > 1_000_000_000 {
                crt + card.due.max(0)
            } else {
                now
            }
        }
        2 => {
            // Review cards store a day index relative to the collection creation time.
            if crt > 1_000_000_000 && (-1_000_000..=1_000_000).contains(&card.due) {
                crt.saturating_add(card.due.saturating_mul(86_400))
            } else {
                now
            }
        }
        _ => now,
    };
    let scheduled_days = card.ivl.max(0);
    let mut stability = if matches!(state, CardState::Review | CardState::Relearning) {
        (card.ivl.max(1)) as f64
    } else {
        0.0
    };
    if !stability.is_finite() {
        stability = 0.0;
    }
    let factor = if card.factor <= 0 { 2500 } else { card.factor };
    let difficulty = (11.0 - (factor as f64 / 1000.0) * 2.0).clamp(1.0, 10.0);
    let last_review = if card.card_type == 0 || card.reps == 0 {
        None
    } else if card.mod_ts > 1_000_000_000 {
        Some(card.mod_ts)
    } else {
        None
    };
    Ok(ParsedSchedule {
        state,
        due,
        stability,
        difficulty,
        reps: card.reps.max(0),
        lapses: card.lapses.max(0),
        last_review,
        elapsed_days: 0,
        scheduled_days,
        step_index: 0,
    }
    .sanitized()?)
}

fn anki_tags(raw: &str) -> String {
    normalize_tags_lenient(raw, true)
}

fn strip_anki_field(raw: &str) -> Result<(String, Vec<String>), ImportError> {
    if raw.len() > 4 * 1024 * 1024 {
        return Err(ImportError::new("err_import_limit"));
    }
    let (text, images) = html_to_text_and_images(raw);
    check_text(&text, "err_import_invalid_anki")?;
    Ok((text, images))
}

#[derive(Clone, Debug)]
struct ClozePart {
    number: usize,
    text: String,
    hint: Option<String>,
}

fn parse_cloze_parts(input: &str) -> Option<(Vec<ClozeSegment>, Vec<usize>)> {
    // Returns a flat list of text/cloze segments plus the sorted unique cloze numbers.
    let mut segments: Vec<ClozeSegment> = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut text_start = 0usize;
    let mut clozes: Vec<usize> = Vec::new();
    while i + 3 <= bytes.len() {
        if bytes[i] == b'{'
            && bytes[i + 1] == b'{'
            && (bytes[i + 2] == b'c' || bytes[i + 2] == b'C')
        {
            let mut j = i + 3;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 3 && j + 1 < bytes.len() && bytes[j] == b':' && bytes[j + 1] == b':' {
                let num: usize = input[i + 3..j].parse().ok()?;
                if num == 0 || num > 10_000 {
                    return None;
                }
                let content_start = j + 2;
                let end = find_cloze_end(input, content_start)?;
                let body = &input[content_start..end];
                let (answer, hint) = match body.find("::") {
                    Some(pos) => (
                        body[..pos].to_string(),
                        Some(body[pos + 2..].trim().to_string()).filter(|s| !s.is_empty()),
                    ),
                    None => (body.to_string(), None),
                };
                if i > text_start {
                    segments.push(ClozeSegment::Text(input[text_start..i].to_string()));
                }
                segments.push(ClozeSegment::Cloze(ClozePart {
                    number: num,
                    text: answer,
                    hint,
                }));
                if !clozes.contains(&num) {
                    clozes.push(num);
                }
                i = end + 2;
                text_start = i;
                continue;
            }
        }
        i += 1;
    }
    if text_start < input.len() {
        segments.push(ClozeSegment::Text(input[text_start..].to_string()));
    }
    if clozes.is_empty() {
        None
    } else {
        clozes.sort_unstable();
        Some((segments, clozes))
    }
}

#[derive(Clone, Debug)]
enum ClozeSegment {
    Text(String),
    Cloze(ClozePart),
}

fn find_cloze_end(input: &str, from: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut depth = 1usize;
    let mut i = from;
    while i + 1 < bytes.len() {
        if bytes[i] == b'{' && bytes[i + 1] == b'{' {
            depth += 1;
            i += 2;
            continue;
        }
        if bytes[i] == b'}' && bytes[i + 1] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    None
}

fn render_cloze(segments: &[ClozeSegment], active: usize, reveal: bool) -> String {
    let mut out = String::new();
    for seg in segments {
        match seg {
            ClozeSegment::Text(text) => out.push_str(text),
            ClozeSegment::Cloze(part) => {
                if part.number == active {
                    if reveal {
                        out.push_str(&part.text);
                    } else if let Some(hint) = &part.hint {
                        out.push_str(&format!("[{hint}]"));
                    } else {
                        out.push_str("[...]");
                    }
                } else {
                    out.push_str(&part.text);
                }
            }
        }
    }
    out.trim().to_string()
}

fn parse_anki_zip(
    zip: &mut SafeZip<'_>,
    _media_dir: &Path,
    filename: &str,
    now: i64,
) -> Result<ParsedImport, ImportError> {
    let db_key = zip
        .find_anki_db()
        .ok_or_else(|| ImportError::new("err_import_invalid_anki"))?;
    let root = db_key
        .rsplit_once('/')
        .map(|(dir, _)| format!("{dir}/"))
        .unwrap_or_default();
    let mut db_bytes = zip.read(&db_key, MAX_ANKI_DB_BYTES)?;
    if !db_bytes.starts_with(b"SQLite format 3\0") {
        if db_bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
            db_bytes = zstd_decompress_limited(&db_bytes, MAX_ANKI_DB_BYTES)?;
        } else {
            return Err(ImportError::new("err_import_invalid_anki"));
        }
    }
    if !db_bytes.starts_with(b"SQLite format 3\0") {
        return Err(ImportError::new("err_import_invalid_anki"));
    }

    let media_map = load_anki_media_map(zip, &root)?;
    let mut temp = TempBuilder::new()
        .prefix("flashnote-anki-")
        .tempfile()
        .map_err(|e| ImportError::internal(format!("anki temp file: {e}")))?;
    temp.as_file_mut()
        .write_all(&db_bytes)
        .map_err(|e| ImportError::internal(format!("write anki db: {e}")))?;
    temp.as_file_mut()
        .flush()
        .map_err(|e| ImportError::internal(format!("flush anki db: {e}")))?;
    let db_path = temp.path().to_path_buf();

    let anki = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| ImportError::new("err_import_invalid_anki"))?;
    anki.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
        .map_err(|_| ImportError::new("err_import_invalid_anki"))?;

    let col: Option<(String, String, i64)> = anki
        .query_row("SELECT models, decks, crt FROM col LIMIT 1", [], |r| {
            let models: rusqlite::types::Value = r.get(0)?;
            let decks: rusqlite::types::Value = r.get(1)?;
            let crt: i64 = r.get::<_, Option<i64>>(2)?.unwrap_or(0);
            let to_string = |v: rusqlite::types::Value| -> Option<String> {
                match v {
                    rusqlite::types::Value::Text(s) => Some(s),
                    rusqlite::types::Value::Blob(b) => String::from_utf8(b).ok(),
                    _ => None,
                }
            };
            Ok((
                to_string(models).unwrap_or_default(),
                to_string(decks).unwrap_or_default(),
                crt,
            ))
        })
        .optional()
        .map_err(|_| ImportError::new("err_import_invalid_anki"))?;
    let (models_raw, decks_raw, crt) =
        col.ok_or_else(|| ImportError::new("err_import_invalid_anki"))?;
    let models = parse_anki_models(&models_raw);
    let anki_decks = parse_anki_decks(&decks_raw);

    let note_count: i64 = anki
        .query_row("SELECT COUNT(*) FROM notes", [], |r| r.get(0))
        .map_err(|_| ImportError::new("err_import_invalid_anki"))?;
    let card_count: i64 = anki
        .query_row("SELECT COUNT(*) FROM cards", [], |r| r.get(0))
        .map_err(|_| ImportError::new("err_import_invalid_anki"))?;
    if note_count < 0
        || card_count < 0
        || note_count as usize > MAX_IMPORT_NOTES
        || card_count as usize > MAX_IMPORT_CARDS
    {
        return Err(ImportError::new("err_import_limit"));
    }

    let mut cards_by_note: HashMap<i64, Vec<AnkiCardRow>> = HashMap::new();
    let mut deck_usage: HashMap<i64, usize> = HashMap::new();
    {
        let mut stmt = anki
            .prepare(
                "SELECT nid, did, ord, type, due, ivl, factor, reps, lapses, mod
                 FROM cards ORDER BY id",
            )
            .map_err(|_| ImportError::new("err_import_invalid_anki"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(AnkiCardRow {
                    nid: r.get::<_, Option<i64>>(0)?.unwrap_or(0),
                    did: r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    ord: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    card_type: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    due: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    ivl: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    factor: r.get::<_, Option<i64>>(6)?.unwrap_or(2500),
                    reps: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                    lapses: r.get::<_, Option<i64>>(8)?.unwrap_or(0),
                    mod_ts: r.get::<_, Option<i64>>(9)?.unwrap_or(0),
                })
            })
            .map_err(|_| ImportError::new("err_import_invalid_anki"))?;
        for row in rows {
            let row = row.map_err(|_| ImportError::new("err_import_invalid_anki"))?;
            *deck_usage.entry(row.did).or_insert(0) += 1;
            cards_by_note.entry(row.nid).or_default().push(row);
        }
    }

    let deck_name = choose_anki_deck_name(&deck_usage, &anki_decks, filename);
    let mut import = ParsedImport {
        format: ImportFormat::Anki,
        deck: DeckSeed {
            name: deck_name,
            ..Default::default()
        },
        notes: Vec::new(),
        media: Vec::new(),
    };
    let mut media_bytes = 0usize;
    let mut media_cache: HashMap<String, usize> = HashMap::new();

    {
        let mut stmt = anki
            .prepare("SELECT id, mid, flds, tags FROM notes ORDER BY id")
            .map_err(|_| ImportError::new("err_import_invalid_anki"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(|_| ImportError::new("err_import_invalid_anki"))?;
        for row in rows {
            let (nid, mid, flds, tags_raw) =
                row.map_err(|_| ImportError::new("err_import_invalid_anki"))?;
            if flds.len() > 4 * 1024 * 1024 {
                return Err(ImportError::new("err_import_limit"));
            }
            let fields_raw: Vec<&str> = flds.split('\u{1f}').collect();
            let tags = anki_tags(&tags_raw);
            let cards = cards_by_note.remove(&nid).unwrap_or_default();
            let model = models.get(&mid);
            let model_name = model
                .map(|m| m.name.to_ascii_lowercase())
                .unwrap_or_else(|| "basic".to_string());
            let kind = model.map(|m| m.kind).unwrap_or(0);
            let template_count = model.map(|m| m.template_count).unwrap_or(1).max(1);
            let is_cloze = kind == 1 || model_name.contains("cloze");
            let is_occlusion = kind == 2 || model_name.contains("image occlusion");
            if is_occlusion {
                return Err(ImportError::new("err_import_unsupported_content"));
            }
            if is_cloze {
                if fields_raw.is_empty() {
                    return Err(ImportError::new("err_import_invalid_anki"));
                }
                let (text, _) = strip_anki_field(fields_raw[0])?;
                let (segments, cloze_numbers) = parse_cloze_parts(&text)
                    .ok_or_else(|| ImportError::new("err_import_invalid_anki"))?;
                let mut extra = String::new();
                for raw in fields_raw.iter().skip(1) {
                    let (t, _) = strip_anki_field(raw)?;
                    if !t.trim().is_empty() {
                        if !extra.is_empty() {
                            extra.push('\n');
                        }
                        extra.push_str(t.trim());
                    }
                }
                if import.notes.len() + cloze_numbers.len() > MAX_IMPORT_NOTES {
                    return Err(ImportError::new("err_import_limit"));
                }
                for num in cloze_numbers {
                    let front = render_cloze(&segments, num, false);
                    let mut back = render_cloze(&segments, num, true);
                    if !extra.is_empty() {
                        back.push('\n');
                        back.push_str(&extra);
                    }
                    let mut schedules = HashMap::new();
                    if let Some(card) = cards.iter().find(|c| c.ord == (num as i64 - 1)) {
                        schedules.insert("fwd".to_string(), anki_schedule(card, crt, now)?);
                    }
                    import.notes.push(ParsedNote {
                        note_type: NoteType::Basic,
                        fields: ParsedFields::Basic { front, back },
                        tags: tags.clone(),
                        cards: schedules,
                    });
                }
                continue;
            }
            if template_count > 2 {
                return Err(ImportError::new("err_import_unsupported_content"));
            }
            let mut parsed_fields: Vec<(String, Vec<String>)> = Vec::new();
            for raw in &fields_raw {
                parsed_fields.push(strip_anki_field(raw)?);
            }
            while parsed_fields.len() < 2 {
                parsed_fields.push((String::new(), Vec::new()));
            }
            let front_text = parsed_fields[0].0.clone();
            let mut back_text = parsed_fields[1].0.clone();
            for (text, _) in parsed_fields.iter().skip(2) {
                if !text.trim().is_empty() {
                    if !back_text.is_empty() {
                        back_text.push('\n');
                    }
                    back_text.push_str(text.trim());
                }
            }
            let front_img = first_local_anki_image(&media_map, &parsed_fields[0].1);
            let back_img = first_local_anki_image(&media_map, &parsed_fields[1].1);
            let has_image = front_img.is_some() || back_img.is_some();
            let reversed = template_count >= 2 || model_name.contains("revers");

            let mut load_img = |key: Option<String>| -> Result<Option<usize>, ImportError> {
                match key {
                    Some(name) => load_anki_image(
                        zip,
                        &media_map,
                        &name,
                        &mut import.media,
                        &mut media_bytes,
                        &mut media_cache,
                    ),
                    None => Ok(None),
                }
            };

            if has_image {
                let q_img = load_img(front_img)?;
                let a_img = load_img(back_img)?;
                if reversed {
                    // Each direction becomes its own Image Q&A note.
                    let mut orders: Vec<i64> = cards
                        .iter()
                        .map(|c| c.ord)
                        .filter(|o| *o == 0 || *o == 1)
                        .collect();
                    if orders.is_empty() {
                        orders = vec![0, 1];
                    }
                    orders.sort_unstable();
                    orders.dedup();
                    for ord in orders {
                        let (q_text, a_text, q_image, a_image) = if ord == 0 {
                            (front_text.trim(), back_text.trim(), q_img, a_img)
                        } else {
                            (back_text.trim(), front_text.trim(), a_img, q_img)
                        };
                        let q_ok = !q_text.is_empty() || q_image.is_some();
                        let a_ok = !a_text.is_empty() || a_image.is_some();
                        if !q_ok || !a_ok || (q_image.is_none() && a_image.is_none()) {
                            return Err(ImportError::new("err_import_invalid_anki"));
                        }
                        let mut schedules = HashMap::new();
                        if let Some(card) = cards.iter().find(|c| c.ord == ord) {
                            schedules.insert("fwd".to_string(), anki_schedule(card, crt, now)?);
                        }
                        import.notes.push(ParsedNote {
                            note_type: NoteType::ImageQa,
                            fields: ParsedFields::ImageQa {
                                question: q_text.to_string(),
                                question_image: q_image,
                                answer: a_text.to_string(),
                                answer_image: a_image,
                            },
                            tags: tags.clone(),
                            cards: schedules,
                        });
                    }
                    continue;
                }
                let q_ok = !front_text.trim().is_empty() || q_img.is_some();
                let a_ok = !back_text.trim().is_empty() || a_img.is_some();
                if !q_ok || !a_ok || (q_img.is_none() && a_img.is_none()) {
                    return Err(ImportError::new("err_import_invalid_anki"));
                }
                let mut schedules = HashMap::new();
                if let Some(card) = cards.iter().find(|c| c.ord == 0) {
                    schedules.insert("fwd".to_string(), anki_schedule(card, crt, now)?);
                }
                import.notes.push(ParsedNote {
                    note_type: NoteType::ImageQa,
                    fields: ParsedFields::ImageQa {
                        question: front_text.trim().to_string(),
                        question_image: q_img,
                        answer: back_text.trim().to_string(),
                        answer_image: a_img,
                    },
                    tags,
                    cards: schedules,
                });
                continue;
            }

            if front_text.trim().is_empty() || back_text.trim().is_empty() {
                return Err(ImportError::new("err_import_invalid_anki"));
            }
            if reversed {
                let mut schedules = HashMap::new();
                for (ord, key) in [(0i64, "fwd"), (1i64, "rev")] {
                    if let Some(card) = cards.iter().find(|c| c.ord == ord) {
                        schedules.insert(key.to_string(), anki_schedule(card, crt, now)?);
                    }
                }
                import.notes.push(ParsedNote {
                    note_type: NoteType::BasicReversed,
                    fields: ParsedFields::Basic {
                        front: front_text.trim().to_string(),
                        back: back_text.trim().to_string(),
                    },
                    tags,
                    cards: schedules,
                });
            } else {
                let mut schedules = HashMap::new();
                if let Some(card) = cards.iter().find(|c| c.ord == 0) {
                    schedules.insert("fwd".to_string(), anki_schedule(card, crt, now)?);
                }
                import.notes.push(ParsedNote {
                    note_type: NoteType::Basic,
                    fields: ParsedFields::Basic {
                        front: front_text.trim().to_string(),
                        back: back_text.trim().to_string(),
                    },
                    tags,
                    cards: schedules,
                });
            }
            if import.notes.len() > MAX_IMPORT_NOTES {
                return Err(ImportError::new("err_import_limit"));
            }
        }
    }
    Ok(import)
}

fn choose_anki_deck_name(
    usage: &HashMap<i64, usize>,
    decks: &HashMap<i64, String>,
    filename: &str,
) -> String {
    let mut chosen: Option<(usize, i64)> = None;
    for (did, count) in usage {
        let name = decks.get(did).map(String::as_str).unwrap_or("");
        let is_default = name.eq_ignore_ascii_case("default");
        let score = if is_default { count / 2 } else { *count };
        let better = match chosen {
            None => true,
            Some((best_score, best_did)) => {
                score > best_score || (score == best_score && *did < best_did)
            }
        };
        if better && !name.trim().is_empty() {
            chosen = Some((score, *did));
        }
    }
    let raw = chosen
        .and_then(|(_, did)| decks.get(&did).map(String::as_str))
        .filter(|s| !s.trim().eq_ignore_ascii_case("default"))
        .map(|s| s.replace("::", " / "))
        .unwrap_or_else(|| fallback_name(filename));
    let trimmed: String = raw.trim().chars().take(120).collect();
    if trimmed.is_empty() {
        fallback_name(filename)
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        BasicFields, ImageQaFields, NoteContent, OcclusionFields, OcclusionMode, Shape, ShapeKind,
        ValidatedDeck,
    };
    use crate::storage;
    use std::io::Cursor;
    use tempfile::{Builder as TempBuilder, TempDir};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    pub(super) fn setup() -> (Connection, TempDir) {
        let dir = TempBuilder::new()
            .prefix("fn-import-test-")
            .tempdir()
            .unwrap();
        let conn = db::init_memory_db();
        (conn, dir)
    }

    pub(super) fn png_bytes() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(3, 2, image::Rgba([220, 40, 80, 255]));
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    pub(super) fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(0o644);
        for (name, bytes) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn valid_deck(name: &str) -> ValidatedDeck {
        ValidatedDeck {
            name: name.to_string(),
            description: "A test deck".to_string(),
            desired_retention: 0.85,
            new_per_day: 30,
            max_reviews_per_day: 300,
            learning_steps: "2, 15".to_string(),
            relearning_steps: "20".to_string(),
        }
    }

    fn build_export_bytes() -> Vec<u8> {
        let dir = TempBuilder::new()
            .prefix("fn-export-src-")
            .tempdir()
            .unwrap();
        let media_dir = dir.path().join("media");
        fs::create_dir_all(&media_dir).unwrap();
        let conn = db::init_memory_db();
        let now = 1_700_000_000;
        let deck_id = db::create_deck(&conn, &valid_deck("Anatomy Source"), now).unwrap();
        let png = png_bytes();

        db::insert_media(
            &conn,
            &Media {
                id: "m1".into(),
                filename: "cell.png".into(),
                original_name: "Cell Diagram.png".into(),
                mime: "image/png".into(),
                width: 3,
                height: 2,
                size: png.len() as i64,
                created_at: now,
            },
        )
        .unwrap();
        fs::write(media_dir.join("cell.png"), &png).unwrap();

        let basic_fields = serde_json::to_string(&BasicFields {
            front: "Basic front".into(),
            back: "Basic back".into(),
        })
        .unwrap();
        let basic_id = db::create_note(
            &conn,
            deck_id,
            NoteType::Basic,
            &basic_fields,
            "basic, tag",
            &["fwd".to_string()],
            now,
        )
        .unwrap();
        let basic_card = db::list_cards_for_note(&conn, basic_id).unwrap()[0].id;
        conn.execute(
            "UPDATE cards SET state=2, due=?1, stability=?2, difficulty=?3, reps=?4, lapses=?5,
                last_review=?6, elapsed_days=?7, scheduled_days=?8, step_index=?9 WHERE id=?10",
            params![
                1_800_000_000i64,
                12.5,
                4.25,
                5i64,
                1i64,
                Some(1_700_000_000i64),
                3i64,
                12i64,
                0i64,
                basic_card
            ],
        )
        .unwrap();

        let rev_fields = serde_json::to_string(&BasicFields {
            front: "Reverse front".into(),
            back: "Reverse back".into(),
        })
        .unwrap();
        let rev_id = db::create_note(
            &conn,
            deck_id,
            NoteType::BasicReversed,
            &rev_fields,
            "reverse",
            &["fwd".to_string(), "rev".to_string()],
            now,
        )
        .unwrap();
        let rev_cards = db::list_cards_for_note(&conn, rev_id).unwrap();
        for card in &rev_cards {
            let (state, due, stab, diff, reps, lapses, last, elapsed, sched, step) =
                if card.template_key == "fwd" {
                    (
                        1i64,
                        1_700_000_100i64,
                        0.5,
                        3.5,
                        1i64,
                        0i64,
                        Some(1_700_000_000i64),
                        0i64,
                        0i64,
                        1i64,
                    )
                } else {
                    (
                        3i64,
                        1_700_050_000i64,
                        4.0,
                        6.0,
                        9i64,
                        3i64,
                        Some(1_700_040_000i64),
                        2i64,
                        4i64,
                        2i64,
                    )
                };
            conn.execute(
                "UPDATE cards SET state=?1, due=?2, stability=?3, difficulty=?4, reps=?5,
                    lapses=?6, last_review=?7, elapsed_days=?8, scheduled_days=?9, step_index=?10
                 WHERE id=?11",
                params![state, due, stab, diff, reps, lapses, last, elapsed, sched, step, card.id],
            )
            .unwrap();
        }

        let qa_fields = serde_json::to_string(&ImageQaFields {
            question: "Which cell?".into(),
            question_image: Some("m1".into()),
            answer: "The marked cell".into(),
            answer_image: None,
        })
        .unwrap();
        let qa_id = db::create_note(
            &conn,
            deck_id,
            NoteType::ImageQa,
            &qa_fields,
            "image, qa",
            &["fwd".to_string()],
            now,
        )
        .unwrap();
        let qa_card = db::list_cards_for_note(&conn, qa_id).unwrap()[0].id;
        conn.execute(
            "UPDATE cards SET state=2, due=?1, stability=?2, difficulty=?3, reps=?4,
                scheduled_days=?5 WHERE id=?6",
            params![1_800_000_500i64, 7.5, 5.5, 4i64, 7i64, qa_card],
        )
        .unwrap();

        let occl_fields = serde_json::to_string(&OcclusionFields {
            image_id: "m1".into(),
            mode: OcclusionMode::HideAllGuessOne,
            header: "Identify the structure".into(),
            extra: "Extra clue".into(),
            shapes: vec![Shape {
                id: "s1".into(),
                kind: ShapeKind::Rect,
                x: Some(0.1),
                y: Some(0.2),
                w: Some(0.3),
                h: Some(0.4),
                points: None,
            }],
        })
        .unwrap();
        let occl_id = db::create_note(
            &conn,
            deck_id,
            NoteType::ImageOcclusion,
            &occl_fields,
            "occlusion",
            &["shape:s1".to_string()],
            now,
        )
        .unwrap();
        let occl_card = db::list_cards_for_note(&conn, occl_id).unwrap()[0].id;
        conn.execute(
            "UPDATE cards SET state=0, due=?1 WHERE id=?2",
            params![1_700_000_777i64, occl_card],
        )
        .unwrap();

        storage::export_deck_zip(&conn, deck_id, &media_dir, now)
            .unwrap()
            .unwrap()
            .bytes
    }

    #[test]
    fn imports_flashnote_deck_zip_and_preserves_notes_media_and_schedule() {
        let export_bytes = build_export_bytes();
        let (dest_conn, dir) = setup();
        let dest_media = dir.path().join("media");
        fs::create_dir_all(&dest_media).unwrap();
        let now = 1_750_000_000i64;

        let report = import_bytes(
            &dest_conn,
            &dest_media,
            &export_bytes,
            "anatomy.zip",
            ImportMode::NewDeck,
            Some("Imported Anatomy"),
            now,
        )
        .unwrap();
        assert_eq!(report.format, ImportFormat::FlashNoteDeck);
        assert_eq!(report.notes_added, 4);
        assert_eq!(report.notes_skipped, 0);
        assert_eq!(report.cards_added, 5);
        assert_eq!(report.images_added, 1);

        let deck = db::get_deck(&dest_conn, report.deck_id).unwrap().unwrap();
        assert_eq!(deck.name, "Imported Anatomy");
        assert_eq!(deck.description, "A test deck");
        assert_eq!(deck.desired_retention, 0.85);
        assert_eq!(deck.new_per_day, 30);
        assert_eq!(deck.max_reviews_per_day, 300);
        assert_eq!(deck.learning_steps, "2, 15");
        assert_eq!(deck.relearning_steps, "20");

        let notes = db::list_all_notes(&dest_conn, report.deck_id).unwrap();
        assert_eq!(notes.len(), 4);
        let mut media_ids = Vec::new();

        for note in &notes {
            match note.content().unwrap() {
                NoteContent::Basic(f) => {
                    if f.front == "Basic front" {
                        assert_eq!(f.back, "Basic back");
                        assert_eq!(note.tags, "basic, tag");
                        let cards = db::list_cards_for_note(&dest_conn, note.id).unwrap();
                        assert_eq!(cards.len(), 1);
                        let c = &cards[0];
                        assert_eq!(c.template_key, "fwd");
                        assert_eq!(c.state, CardState::Review);
                        assert_eq!(c.due, 1_800_000_000);
                        assert!((c.stability - 12.5).abs() < 1e-9);
                        assert!((c.difficulty - 4.25).abs() < 1e-9);
                        assert_eq!(c.reps, 5);
                        assert_eq!(c.lapses, 1);
                        assert_eq!(c.last_review, Some(1_700_000_000));
                        assert_eq!(c.elapsed_days, 3);
                        assert_eq!(c.scheduled_days, 12);
                        assert_eq!(c.step_index, 0);
                    } else {
                        assert_eq!(f.front, "Reverse front");
                        assert_eq!(f.back, "Reverse back");
                    }
                }
                _ => {}
            }
            if note.note_type == NoteType::ImageOcclusion {
                match note.content().unwrap() {
                    NoteContent::Occlusion(f) => {
                        assert_eq!(f.header, "Identify the structure");
                        assert_eq!(f.extra, "Extra clue");
                        assert_eq!(f.shapes.len(), 1);
                        assert_eq!(f.shapes[0].id, "s1");
                        media_ids.push(f.image_id);
                    }
                    _ => unreachable!(),
                }
                let cards = db::list_cards_for_note(&dest_conn, note.id).unwrap();
                assert_eq!(cards.len(), 1);
                assert_eq!(cards[0].template_key, "shape:s1");
                assert_eq!(cards[0].state, CardState::New);
                assert_eq!(cards[0].due, 1_700_000_777);
            }
        }
        let rev_note = notes
            .iter()
            .find(|n| matches!(&n.content(), Some(NoteContent::Basic(f)) if f.front == "Reverse front"))
            .unwrap();
        assert_eq!(rev_note.note_type, NoteType::BasicReversed);
        let rev_cards = db::list_cards_for_note(&dest_conn, rev_note.id).unwrap();
        assert_eq!(rev_cards.len(), 2);
        let rev_fwd = rev_cards.iter().find(|c| c.template_key == "fwd").unwrap();
        assert_eq!(rev_fwd.state, CardState::Learning);
        assert_eq!(rev_fwd.due, 1_700_000_100);
        assert_eq!(rev_fwd.step_index, 1);
        let rev_rev = rev_cards.iter().find(|c| c.template_key == "rev").unwrap();
        assert_eq!(rev_rev.state, CardState::Relearning);
        assert_eq!(rev_rev.reps, 9);
        assert_eq!(rev_rev.lapses, 3);
        assert_eq!(rev_rev.scheduled_days, 4);

        for note in &notes {
            if let Some(NoteContent::ImageQa(f)) = note.content() {
                assert_eq!(f.question, "Which cell?");
                assert_eq!(f.answer, "The marked cell");
                let mid = f.question_image.clone().unwrap();
                assert!(f.answer_image.is_none());
                media_ids.push(mid);
                let cards = db::list_cards_for_note(&dest_conn, note.id).unwrap();
                assert_eq!(cards.len(), 1);
                assert_eq!(cards[0].state, CardState::Review);
                assert_eq!(cards[0].due, 1_800_000_500);
                assert!((cards[0].stability - 7.5).abs() < 1e-9);
                assert!((cards[0].difficulty - 5.5).abs() < 1e-9);
                assert_eq!(cards[0].scheduled_days, 7);
            }
        }
        assert_eq!(media_ids.len(), 2);
        assert_eq!(media_ids[0], media_ids[1]);
        let media = db::get_media(&dest_conn, &media_ids[0]).unwrap().unwrap();
        assert_eq!(media.original_name, "Cell-Diagram.png");
        assert_eq!(media.mime, "image/png");
        assert_eq!(media.width, 3);
        assert_eq!(media.height, 2);
        assert_eq!(media.created_at, now);
        assert_ne!(media.filename, "cell.png");
        assert!(media.filename.ends_with(".png"));
        assert_eq!(
            fs::read(dest_media.join(&media.filename)).unwrap(),
            png_bytes()
        );
        let media_count: i64 = dest_conn
            .query_row("SELECT COUNT(*) FROM media", [], |r| r.get(0))
            .unwrap();
        assert_eq!(media_count, 1);
    }

    #[test]
    fn merge_skips_duplicates_reuses_media_and_adds_new_notes() {
        let export_bytes = build_export_bytes();
        let (conn, dir) = setup();
        let media_dir = dir.path().join("media");
        fs::create_dir_all(&media_dir).unwrap();
        let now = 1_750_000_000i64;

        let first = import_bytes(
            &conn,
            &media_dir,
            &export_bytes,
            "anatomy.zip",
            ImportMode::NewDeck,
            Some("Target Deck"),
            now,
        )
        .unwrap();
        let media_before: i64 = conn
            .query_row("SELECT COUNT(*) FROM media", [], |r| r.get(0))
            .unwrap();
        let files_before = fs::read_dir(&media_dir).unwrap().count();

        let second = import_bytes(
            &conn,
            &media_dir,
            &export_bytes,
            "anatomy.zip",
            ImportMode::Merge(first.deck_id),
            None,
            now + 10,
        )
        .unwrap();
        assert_eq!(second.deck_id, first.deck_id);
        assert_eq!(second.notes_added, 0);
        assert_eq!(second.notes_skipped, 4);
        assert_eq!(second.cards_added, 0);
        assert_eq!(second.images_added, 0);
        assert_eq!(db::count_notes(&conn, first.deck_id).unwrap(), 4);
        let media_after: i64 = conn
            .query_row("SELECT COUNT(*) FROM media", [], |r| r.get(0))
            .unwrap();
        assert_eq!(media_after, media_before);
        assert_eq!(fs::read_dir(&media_dir).unwrap().count(), files_before);
        let deck = db::get_deck(&conn, first.deck_id).unwrap().unwrap();
        assert_eq!(deck.name, "Target Deck");

        let mut notes = vec![
            serde_json::json!({
                "type": "basic",
                "fields": {"front": "Basic front", "back": "Basic back"},
                "tags": ["basic", "tag"],
                "images": [],
                "cards": []
            }),
            serde_json::json!({
                "type": "basic",
                "fields": {"front": "Fresh front", "back": "Fresh back"},
                "tags": ["fresh"],
                "images": [],
                "cards": [{"template_key": "fwd", "state": "review", "due": 1_900_000_000i64,
                           "stability": 3.0, "difficulty": 5.0, "reps": 2, "lapses": 0,
                           "scheduled_days": 3}]
            }),
        ];
        let add_json = serde_json::json!({
            "format": "flashnote-deck",
            "version": 1,
            "deck": {"name": "Ignored On Merge"},
            "notes": notes
        });
        let add_text = serde_json::to_vec(&add_json).unwrap();
        let zip = make_zip(&[("extra/deck.json", add_text.as_slice())]);
        let merged = import_bytes(
            &conn,
            &media_dir,
            &zip,
            "extra.zip",
            ImportMode::Merge(first.deck_id),
            None,
            now + 20,
        )
        .unwrap();
        assert_eq!(merged.notes_added, 1);
        assert_eq!(merged.notes_skipped, 1);
        assert_eq!(merged.cards_added, 1);
        assert_eq!(db::count_notes(&conn, first.deck_id).unwrap(), 5);
        let (front, due): (String, i64) = conn
            .query_row(
                "SELECT json_extract(fields, '$.front'), MIN(c.due)
                 FROM notes n JOIN cards c ON c.note_id = n.id
                 WHERE n.deck_id=?1 AND json_extract(n.fields, '$.front')='Fresh front'",
                params![first.deck_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(front, "Fresh front");
        assert_eq!(due, 1_900_000_000);
        notes.clear();
    }

    #[test]
    fn imports_csv_with_quotes_newlines_headers_and_anki_comments() {
        let (conn, dir) = setup();
        let media_dir = dir.path().join("media");
        fs::create_dir_all(&media_dir).unwrap();
        let now = 1_750_000_000i64;

        let csv = b"Front,Back,Tags\n\"Hello, world\",\"Line one\nLine two\",\"tag1 tag2\"\n";
        let r = import_bytes(
            &conn,
            &media_dir,
            csv,
            "my cards.csv",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap();
        assert_eq!(r.format, ImportFormat::Csv);
        assert_eq!(r.notes_added, 1);
        let deck = db::get_deck(&conn, r.deck_id).unwrap().unwrap();
        assert_eq!(deck.name, "my cards");
        let notes = db::list_all_notes(&conn, r.deck_id).unwrap();
        let NoteContent::Basic(f) = notes[0].content().unwrap() else {
            panic!("expected basic note");
        };
        assert_eq!(f.front, "Hello, world");
        assert_eq!(f.back, "Line one\nLine two");
        assert_eq!(notes[0].tags, "tag1, tag2");

        let anki_csv = b"#separator:semicolon\n#columns:Question;Answer;Type;Tags\nWhat?;Because;basic;alpha beta\n";
        let r2 = import_bytes(
            &conn,
            &media_dir,
            anki_csv,
            "anki.csv",
            ImportMode::NewDeck,
            Some("CSV Two"),
            now,
        )
        .unwrap();
        let notes2 = db::list_all_notes(&conn, r2.deck_id).unwrap();
        assert_eq!(notes2.len(), 1);
        let NoteContent::Basic(f2) = notes2[0].content().unwrap() else {
            panic!("expected basic note");
        };
        assert_eq!(f2.front, "What?");
        assert_eq!(f2.back, "Because");
        assert_eq!(notes2[0].tags, "alpha, beta");
        assert_eq!(notes2[0].note_type, NoteType::Basic);

        let piped = b"#separator:pipe\n#columns:Front|Back|Tags\nPipe front|Pipe back|pipe-tag\n";
        let rp = import_bytes(
            &conn,
            &media_dir,
            piped,
            "pipe.csv",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap();
        let notesp = db::list_all_notes(&conn, rp.deck_id).unwrap();
        let NoteContent::Basic(fp) = notesp[0].content().unwrap() else {
            panic!("expected basic note");
        };
        assert_eq!(fp.front, "Pipe front");
        assert_eq!(fp.back, "Pipe back");
        assert_eq!(notesp[0].tags, "pipe-tag");

        let tabbed = b"#separator:tab\n#columns:Front\\tBack\\tTags\nYes\tNo\ttag-a tag-b\n";
        let r3 = import_bytes(
            &conn,
            &media_dir,
            tabbed,
            "notes.tsv",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap();
        let notes3 = db::list_all_notes(&conn, r3.deck_id).unwrap();
        let NoteContent::Basic(f3) = notes3[0].content().unwrap() else {
            panic!("expected basic note");
        };
        assert_eq!(f3.front, "Yes");
        assert_eq!(f3.back, "No");
        assert_eq!(notes3[0].tags, "tag-a, tag-b");

        let invalid = b"Front,Back\n,\n";
        let err = import_bytes(
            &conn,
            &media_dir,
            invalid,
            "bad.csv",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(err.code, "err_import_empty");
    }

    #[test]
    fn imports_markdown_sections_metadata_and_labels() {
        let (conn, dir) = setup();
        let media_dir = dir.path().join("media");
        fs::create_dir_all(&media_dir).unwrap();
        let now = 1_750_000_000i64;

        let md = r#"# Note 0001 — Basic

- **ID:** 1
- **Type:** Basic
- **Tags:** #one, #two
- **Cards:** 1

## Front

What is **2 + 2**?

## Back

4

---

# Note 0002 — Basic (and reversed card)

- **ID:** 2
- **Type:** Basic (and reversed card)
- **Tags:** —

## Front

Capital of France

## Back

Paris
"#;
        let r = import_bytes(
            &conn,
            &media_dir,
            md.as_bytes(),
            "export.md",
            ImportMode::NewDeck,
            Some("MD Deck"),
            now,
        )
        .unwrap();
        assert_eq!(r.format, ImportFormat::Markdown);
        assert_eq!(r.notes_added, 2);
        assert_eq!(r.cards_added, 3);
        let notes = db::list_all_notes(&conn, r.deck_id).unwrap();
        let first = notes
            .iter()
            .find(|n| matches!(&n.content(), Some(NoteContent::Basic(f)) if f.front == "What is **2 + 2**?"))
            .unwrap();
        let NoteContent::Basic(f) = first.content().unwrap() else {
            unreachable!()
        };
        assert_eq!(f.back, "4");
        assert_eq!(first.tags, "one, two");
        assert_eq!(first.note_type, NoteType::Basic);
        let second = notes
            .iter()
            .find(|n| matches!(&n.content(), Some(NoteContent::Basic(f)) if f.front == "Capital of France"))
            .unwrap();
        assert_eq!(second.note_type, NoteType::BasicReversed);
        assert_eq!(second.tags, "");
        assert_eq!(db::list_cards_for_note(&conn, second.id).unwrap().len(), 2);

        let labels =
            "Front: Yes\nBack: No\nTags: demo, sample\n\nQ: Second question\nA: Second answer\n";
        let r2 = import_bytes(
            &conn,
            &media_dir,
            labels.as_bytes(),
            "labels.md",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap();
        assert_eq!(r2.notes_added, 2);
        let notes2 = db::list_all_notes(&conn, r2.deck_id).unwrap();
        assert!(notes2.iter().any(|n| matches!(&n.content(), Some(NoteContent::Basic(f)) if f.front == "Yes" && f.back == "No")));
        assert!(notes2.iter().any(|n| matches!(&n.content(), Some(NoteContent::Basic(f)) if f.front == "Second question" && f.back == "Second answer")));
        assert!(notes2.iter().all(|n| n.tags == "demo, sample"));

        let portuguese = "P: Olá\nR: Oi\n";
        let r3 = import_bytes(
            &conn,
            &media_dir,
            portuguese.as_bytes(),
            "pt.md",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap();
        let notes3 = db::list_all_notes(&conn, r3.deck_id).unwrap();
        assert!(notes3.iter().any(|n| matches!(&n.content(), Some(NoteContent::Basic(f)) if f.front == "Olá" && f.back == "Oi")));
    }
}

#[cfg(test)]
mod tests_more {
    use super::tests::{make_zip, png_bytes, setup};
    use super::*;
    use crate::models::NoteContent;
    use rusqlite::params;
    use std::io::Cursor;

    const CRT: i64 = 1_600_000_000;

    fn add_anki_row(
        conn: &Connection,
        nid: i64,
        mid: i64,
        flds: &str,
        tags: &str,
        cards: &[(i64, i64, i64, i64, i64, i64, i64, i64, i64)],
    ) {
        // cards tuple: (did, ord, type, due, ivl, factor, reps, lapses, mod)
        conn.execute(
            "INSERT INTO notes (id, guid, mid, mod, usn, tags, flds, sfld, csum, flags, data)
             VALUES (?1, ?2, ?3, 0, 0, ?4, ?5, '', 0, 0, '')",
            params![nid, format!("guid-{nid}"), mid, tags, flds],
        )
        .unwrap();
        let mut card_id = nid * 100;
        for (did, ord, ty, due, ivl, factor, reps, lapses, mod_ts) in cards {
            card_id += 1;
            conn.execute(
                "INSERT INTO cards (id, nid, did, ord, mod, usn, type, queue, due, ivl, factor,
                    reps, lapses, left, odue, odid, flags, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, 2, ?7, ?8, ?9, ?10, ?11, 0, 0, 0, 0, '')",
                params![card_id, nid, did, ord, mod_ts, ty, due, ivl, factor, reps, lapses],
            )
            .unwrap();
        }
    }

    fn build_anki_db(models: &str, decks: &str, add: impl FnOnce(&Connection)) -> Vec<u8> {
        let dir = tempfile::Builder::new()
            .prefix("fn-anki-db-")
            .tempdir()
            .unwrap();
        let path = dir.path().join("collection.anki2");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE col (id INTEGER PRIMARY KEY, crt INTEGER NOT NULL, mod INTEGER NOT NULL,
                scm INTEGER NOT NULL, ver INTEGER NOT NULL, dty INTEGER NOT NULL, usn INTEGER NOT NULL,
                ls INTEGER NOT NULL, conf TEXT NOT NULL, models TEXT NOT NULL, decks TEXT NOT NULL,
                dconf TEXT NOT NULL, tags TEXT NOT NULL);
             CREATE TABLE notes (id INTEGER PRIMARY KEY, guid TEXT NOT NULL, mid INTEGER NOT NULL,
                mod INTEGER NOT NULL, usn INTEGER NOT NULL, tags TEXT NOT NULL, flds TEXT NOT NULL,
                sfld INTEGER NOT NULL, csum INTEGER NOT NULL, flags INTEGER NOT NULL, data TEXT NOT NULL);
             CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER NOT NULL, did INTEGER NOT NULL,
                ord INTEGER NOT NULL, mod INTEGER NOT NULL, usn INTEGER NOT NULL, type INTEGER NOT NULL,
                queue INTEGER NOT NULL, due INTEGER NOT NULL, ivl INTEGER NOT NULL,
                factor INTEGER NOT NULL, reps INTEGER NOT NULL, lapses INTEGER NOT NULL,
                left INTEGER NOT NULL, odue INTEGER NOT NULL, odid INTEGER NOT NULL,
                flags INTEGER NOT NULL, data TEXT NOT NULL);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO col (id, crt, mod, scm, ver, dty, usn, ls, conf, models, decks, dconf, tags)
             VALUES (1, ?1, 0, 0, 11, 0, 0, 0, '{}', ?2, ?3, '{}', '{}')",
            params![CRT, models, decks],
        )
        .unwrap();
        add(&conn);
        drop(conn);
        fs::read(&path).unwrap()
    }

    const MODELS: &str = r#"{
        "1001": {"id": 1001, "name": "Basic", "type": 0,
            "flds": [{"name": "Front"}, {"name": "Back"}],
            "tmpls": [{"name": "Card 1"}]},
        "1002": {"id": 1002, "name": "Basic (and reversed card)", "type": 0,
            "flds": [{"name": "Front"}, {"name": "Back"}],
            "tmpls": [{"name": "Card 1"}, {"name": "Card 2"}]},
        "1003": {"id": 1003, "name": "Cloze", "type": 1,
            "flds": [{"name": "Text"}, {"name": "Back Extra"}],
            "tmpls": [{"name": "Cloze"}]},
        "1004": {"id": 1004, "name": "Image Basic", "type": 0,
            "flds": [{"name": "Front"}, {"name": "Back"}],
            "tmpls": [{"name": "Card 1"}]}
    }"#;
    const DECKS: &str = r#"{
        "1": {"id": 1, "name": "Default"},
        "2001": {"id": 2001, "name": "Anki::Test Deck"}
    }"#;

    fn build_apkg() -> Vec<u8> {
        let png = png_bytes();
        let db_bytes = build_anki_db(MODELS, DECKS, |conn| {
            add_anki_row(
                conn,
                1,
                1001,
                "Hello &amp; welcome<br>Line two\u{1f}World <b>answer</b>",
                " alpha beta ",
                &[(2001, 0, 0, 5, 0, 2500, 0, 0, 0)],
            );
            add_anki_row(
                conn,
                2,
                1002,
                "Front two\u{1f}Back two",
                " rev ",
                &[
                    (2001, 0, 2, 10, 15, 2500, 7, 2, 1_580_000_000),
                    (2001, 1, 1, 1_700_000_500, 0, 2200, 2, 0, 1_600_000_100),
                ],
            );
            add_anki_row(
                conn,
                3,
                1003,
                "{{c1::Paris}} is in {{c2::France}}\u{1f}Cloze extra",
                " geo ",
                &[
                    (2001, 0, 0, 0, 0, 2500, 0, 0, 0),
                    (2001, 1, 0, 0, 0, 2500, 0, 0, 0),
                ],
            );
            add_anki_row(
                conn,
                4,
                1004,
                "<img src=\"pic.png\"> question text\u{1f}Answer text",
                " img ",
                &[(2001, 0, 0, 7, 0, 2500, 0, 0, 0)],
            );
        });
        let media = br#"{"0":"pic.png"}"#;
        make_zip(&[
            ("collection.anki2", db_bytes.as_slice()),
            ("media", media.as_slice()),
            ("0", png.as_slice()),
        ])
    }

    #[test]
    fn imports_anki_package_with_basic_reversed_cloze_images_and_schedule() {
        let pkg = build_apkg();
        let (conn, dir) = setup();
        let media_dir = dir.path().join("media");
        fs::create_dir_all(&media_dir).unwrap();
        let now = 1_750_000_000i64;

        let report = import_bytes(
            &conn,
            &media_dir,
            &pkg,
            "anki-export.apkg",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap();
        assert_eq!(report.format, ImportFormat::Anki);
        assert_eq!(report.notes_added, 5);
        assert_eq!(report.cards_added, 6);
        assert_eq!(report.images_added, 1);

        let deck = db::get_deck(&conn, report.deck_id).unwrap().unwrap();
        assert_eq!(deck.name, "Anki / Test Deck");
        let notes = db::list_all_notes(&conn, report.deck_id).unwrap();
        assert_eq!(notes.len(), 5);

        let basic = notes
            .iter()
            .find(|n| matches!(&n.content(), Some(NoteContent::Basic(f)) if f.front == "Hello & welcome\nLine two"))
            .unwrap();
        let NoteContent::Basic(bf) = basic.content().unwrap() else {
            unreachable!()
        };
        assert_eq!(bf.back, "World answer");
        assert_eq!(basic.tags, "alpha, beta");
        assert_eq!(basic.note_type, NoteType::Basic);
        let bcards = db::list_cards_for_note(&conn, basic.id).unwrap();
        assert_eq!(bcards.len(), 1);
        assert_eq!(bcards[0].state, CardState::New);
        assert_eq!(bcards[0].due, now);

        let reversed = notes
            .iter()
            .find(|n| matches!(&n.content(), Some(NoteContent::Basic(f)) if f.front == "Front two"))
            .unwrap();
        assert_eq!(reversed.note_type, NoteType::BasicReversed);
        let rcards = db::list_cards_for_note(&conn, reversed.id).unwrap();
        assert_eq!(rcards.len(), 2);
        let fwd = rcards.iter().find(|c| c.template_key == "fwd").unwrap();
        assert_eq!(fwd.state, CardState::Review);
        assert_eq!(fwd.due, CRT + 10 * 86_400);
        assert_eq!(fwd.stability, 15.0);
        assert_eq!(fwd.difficulty, 6.0);
        assert_eq!(fwd.reps, 7);
        assert_eq!(fwd.lapses, 2);
        assert_eq!(fwd.scheduled_days, 15);
        assert_eq!(fwd.last_review, Some(1_580_000_000));
        let rev = rcards.iter().find(|c| c.template_key == "rev").unwrap();
        assert_eq!(rev.state, CardState::Learning);
        assert_eq!(rev.due, 1_700_000_500);
        assert_eq!(rev.reps, 2);
        assert_eq!(rev.scheduled_days, 0);
        assert_eq!(rev.last_review, Some(1_600_000_100));

        let cloze_fronts: Vec<(String, String, String)> = notes
            .iter()
            .filter_map(|n| match n.content() {
                Some(NoteContent::Basic(f)) if n.tags == "geo" => {
                    Some((f.front, f.back, n.tags.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(cloze_fronts.len(), 2);
        assert!(cloze_fronts
            .iter()
            .any(|(f, b, _)| f == "[...] is in France" && b == "Paris is in France\nCloze extra"));
        assert!(cloze_fronts
            .iter()
            .any(|(f, b, _)| f == "Paris is in [...]" && b == "Paris is in France\nCloze extra"));

        let image_note = notes
            .iter()
            .find(|n| matches!(&n.content(), Some(NoteContent::ImageQa(_))))
            .unwrap();
        let NoteContent::ImageQa(iq) = image_note.content().unwrap() else {
            unreachable!()
        };
        assert_eq!(image_note.note_type, NoteType::ImageQa);
        assert_eq!(iq.question, "question text");
        assert_eq!(iq.answer, "Answer text");
        let media_id = iq.question_image.unwrap();
        assert!(iq.answer_image.is_none());
        let media = db::get_media(&conn, &media_id).unwrap().unwrap();
        assert_eq!(media.original_name, "pic.png");
        assert_eq!(media.width, 3);
        assert_eq!(media.height, 2);
        assert_eq!(
            fs::read(media_dir.join(&media.filename)).unwrap(),
            png_bytes()
        );
        let image_cards = db::list_cards_for_note(&conn, image_note.id).unwrap();
        assert_eq!(image_cards.len(), 1);
        assert_eq!(image_cards[0].state, CardState::New);
    }

    #[test]
    fn imports_zstd_anki21b_and_rejects_occlusion_model() {
        let (conn, dir) = setup();
        let media_dir = dir.path().join("media");
        fs::create_dir_all(&media_dir).unwrap();
        let now = 1_750_000_000i64;

        let db_bytes = build_anki_db(MODELS, DECKS, |conn| {
            add_anki_row(
                conn,
                1,
                1001,
                "F\u{1f}B",
                "",
                &[(2001, 0, 0, 0, 0, 2500, 0, 0, 0)],
            );
        });
        let compressed_db = zstd::encode_all(Cursor::new(db_bytes), 1).unwrap();
        let compressed_media = zstd::encode_all(Cursor::new(br#"{}"#.as_slice()), 1).unwrap();
        let zip = make_zip(&[
            ("collection.anki21b", compressed_db.as_slice()),
            ("media", compressed_media.as_slice()),
        ]);
        let report = import_bytes(
            &conn,
            &media_dir,
            &zip,
            "new.apkg",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap();
        assert_eq!(report.notes_added, 1);
        assert_eq!(report.cards_added, 1);

        let occlusion_models = r#"{
            "1005": {"id": 1005, "name": "Image Occlusion", "type": 2,
                "flds": [{"name": "Occlusion"}, {"name": "Image"}],
                "tmpls": [{"name": "Card 1"}]}
        }"#;
        let db_bytes = build_anki_db(occlusion_models, DECKS, |conn| {
            add_anki_row(
                conn,
                1,
                1005,
                "x\u{1f}y",
                "",
                &[(2001, 0, 0, 0, 0, 2500, 0, 0, 0)],
            );
        });
        let zip = make_zip(&[("collection.anki2", db_bytes.as_slice())]);
        let err = import_bytes(
            &conn,
            &media_dir,
            &zip,
            "occlusion.apkg",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(err.code, "err_import_unsupported_content");
        assert_eq!(db::list_decks(&conn).unwrap().len(), 1);
    }

    #[test]
    fn rejects_unsafe_archives_invalid_images_bad_files_and_limits() {
        let (conn, dir) = setup();
        let media_dir = dir.path().join("media");
        fs::create_dir_all(&media_dir).unwrap();
        let now = 1_750_000_000i64;

        // Path traversal entry.
        let deck_json = serde_json::to_vec(&serde_json::json!({
            "format": "flashnote-deck", "version": 1,
            "deck": {"name": "Safe"},
            "notes": [{"type": "basic", "fields": {"front": "a", "back": "b"}, "tags": []}]
        }))
        .unwrap();
        let bad_zip = make_zip(&[
            ("../evil.txt", b"x".as_slice()),
            ("deck.json", deck_json.as_slice()),
        ]);
        let err = import_bytes(
            &conn,
            &media_dir,
            &bad_zip,
            "trap.zip",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(err.code, "err_import_invalid_zip");
        assert!(db::list_decks(&conn).unwrap().is_empty());

        // Invalid image bytes referenced by a deck.
        let bad_deck = serde_json::to_vec(&serde_json::json!({
            "format": "flashnote-deck", "version": 1,
            "deck": {"name": "Bad Image"},
            "notes": [{
                "type": "image_qa",
                "fields": {"question": "q", "question_image": "m1", "answer": "a", "answer_image": null},
                "tags": [],
                "images": [{"id": "m1", "file": "images/broken.png"}],
                "cards": []
            }]
        }))
        .unwrap();
        let zip = make_zip(&[
            ("deck.json", bad_deck.as_slice()),
            ("images/broken.png", b"not an image"),
        ]);
        let err = import_bytes(
            &conn,
            &media_dir,
            &zip,
            "bad-img.zip",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(err.code, "err_import_image");
        assert!(db::list_decks(&conn).unwrap().is_empty());
        assert_eq!(fs::read_dir(&media_dir).unwrap().count(), 0);

        // Bad zip signature, unsupported text file and malformed Anki package.
        let err = import_bytes(
            &conn,
            &media_dir,
            b"PK\x03\x04broken",
            "broken.zip",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(err.code, "err_import_invalid_zip");
        let err = import_bytes(
            &conn,
            &media_dir,
            b"just random text",
            "notes.txt",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(err.code, "err_import_unsupported");
        let fake_pkg = make_zip(&[("collection.anki2", b"not sqlite")]);
        let err = import_bytes(
            &conn,
            &media_dir,
            &fake_pkg,
            "fake.apkg",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(err.code, "err_import_invalid_anki");

        // Oversized text payload.
        let huge = vec![b'a'; MAX_TEXT_IMPORT_BYTES + 1];
        let err = import_bytes(
            &conn,
            &media_dir,
            &huge,
            "big.csv",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(err.code, "err_import_too_large");

        // ZIP-bomb metadata: a central directory entry claiming > 512 MB uncompressed.
        let bomb = zip_with_declared_size("deck.json", 600_000_000);
        let err = import_bytes(
            &conn,
            &media_dir,
            &bomb,
            "bomb.zip",
            ImportMode::NewDeck,
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(err.code, "err_import_limit");

        // Missing merge target.
        let csv = b"Front,Back\nF,B\n";
        let err = import_bytes(
            &conn,
            &media_dir,
            csv,
            "cards.csv",
            ImportMode::Merge(999_999),
            None,
            now,
        )
        .unwrap_err();
        assert_eq!(err.code, "err_import_target");
        assert!(db::list_decks(&conn).unwrap().is_empty());
    }

    fn push_u16(out: &mut Vec<u8>, v: u16) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u32(out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&v.to_le_bytes());
    }

    fn zip_with_declared_size(name: &str, declared: u32) -> Vec<u8> {
        let name = name.as_bytes();
        let mut out = Vec::new();
        // Local file header
        push_u32(&mut out, 0x0403_4b50);
        push_u16(&mut out, 20);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u32(&mut out, 0);
        push_u32(&mut out, 0);
        push_u32(&mut out, declared);
        push_u16(&mut out, name.len() as u16);
        push_u16(&mut out, 0);
        out.extend_from_slice(name);
        let cd_offset = out.len() as u32;
        // Central directory header
        push_u32(&mut out, 0x0201_4b50);
        push_u16(&mut out, 20);
        push_u16(&mut out, 20);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u32(&mut out, 0);
        push_u32(&mut out, 0);
        push_u32(&mut out, declared);
        push_u16(&mut out, name.len() as u16);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u32(&mut out, 0);
        push_u32(&mut out, 0);
        out.extend_from_slice(name);
        let cd_size = out.len() as u32 - cd_offset;
        // End of central directory
        push_u32(&mut out, 0x0605_4b50);
        push_u16(&mut out, 0);
        push_u16(&mut out, 0);
        push_u16(&mut out, 1);
        push_u16(&mut out, 1);
        push_u32(&mut out, cd_size);
        push_u32(&mut out, cd_offset);
        push_u16(&mut out, 0);
        out
    }

    #[test]
    fn failed_write_rolls_back_database_and_removes_new_media_files() {
        let (conn, dir) = setup();
        let media_dir = dir.path().join("media");
        fs::create_dir_all(&media_dir).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_boom BEFORE INSERT ON notes
             WHEN NEW.fields LIKE '%BOOM%'
             BEGIN SELECT RAISE(ABORT, 'boom'); END;",
        )
        .unwrap();
        let png = png_bytes();
        let deck_json = serde_json::to_vec(&serde_json::json!({
            "format": "flashnote-deck", "version": 1,
            "deck": {"name": "Will Fail"},
            "notes": [
                {
                    "type": "image_qa",
                    "fields": {"question": "q", "question_image": "m1", "answer": "a"},
                    "tags": [],
                    "images": [{"id": "m1", "file": "images/ok.png"}],
                    "cards": []
                },
                {
                    "type": "basic",
                    "fields": {"front": "BOOM", "back": "back"},
                    "tags": [],
                    "images": [],
                    "cards": []
                }
            ]
        }))
        .unwrap();
        let zip = make_zip(&[
            ("deck.json", deck_json.as_slice()),
            ("images/ok.png", png.as_slice()),
        ]);
        let err = import_bytes(
            &conn,
            &media_dir,
            &zip,
            "fail.zip",
            ImportMode::NewDeck,
            None,
            1_750_000_000,
        )
        .unwrap_err();
        assert!(err.internal);
        let (decks, notes, cards, media): (i64, i64, i64, i64) = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM decks), (SELECT COUNT(*) FROM notes),
                        (SELECT COUNT(*) FROM cards), (SELECT COUNT(*) FROM media)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!((decks, notes, cards, media), (0, 0, 0, 0));
        assert_eq!(fs::read_dir(&media_dir).unwrap().count(), 0);
    }
}
