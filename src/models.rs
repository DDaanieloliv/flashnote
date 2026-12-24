//! Domain types shared by storage, scheduling, handlers and views.

use serde::{Deserialize, Serialize};

use crate::fsrs::{CardState, SchedCard};

pub const MAX_TEXT_LEN: usize = 20_000;
pub const MAX_SHAPES: usize = 300;
pub const MAX_POLY_POINTS: usize = 200;
pub const MAX_TAGS: usize = 30;
pub const MAX_TAG_LEN: usize = 40;

// ---------------------------------------------------------------------------
// Decks
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Deck {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub desired_retention: f64,
    pub new_per_day: i64,
    pub max_reviews_per_day: i64,
    /// Stored as comma-separated minutes, e.g. "1, 10".
    pub learning_steps: String,
    /// Stored as comma-separated minutes, e.g. "10".
    pub relearning_steps: String,
}

impl Deck {
    pub fn learning_steps_secs(&self) -> Vec<i64> {
        parse_steps_minutes(&self.learning_steps)
            .unwrap_or_else(|_| vec![60, 600])
            .into_iter()
            .map(|m| m * 60)
            .collect()
    }

    pub fn relearning_steps_secs(&self) -> Vec<i64> {
        parse_steps_minutes(&self.relearning_steps)
            .unwrap_or_else(|_| vec![600])
            .into_iter()
            .map(|m| m * 60)
            .collect()
    }

    pub fn fsrs_config(&self) -> crate::fsrs::DeckConfig {
        crate::fsrs::DeckConfig {
            desired_retention: self.desired_retention as f32,
            learning_steps: self.learning_steps_secs(),
            relearning_steps: self.relearning_steps_secs(),
        }
    }
}

/// Parse a comma-separated list of minute steps (1..=1440, 1..=6 steps).
pub fn parse_steps_minutes(input: &str) -> Result<Vec<i64>, ()> {
    let mut out = Vec::new();
    for part in input.split(',') {
        let p = part.trim();
        if p.is_empty() {
            return Err(());
        }
        let n: i64 = p.parse().map_err(|_| ())?;
        if !(1..=1440).contains(&n) {
            return Err(());
        }
        out.push(n);
    }
    if out.is_empty() || out.len() > 6 {
        return Err(());
    }
    Ok(out)
}

pub fn normalize_steps(input: &str) -> Result<String, ()> {
    let v = parse_steps_minutes(input)?;
    Ok(v.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(", "))
}

#[derive(Clone, Debug, Default)]
pub struct DeckCounts {
    pub total: i64,
    pub new_total: i64,
    pub new_available: i64,
    pub learning_total: i64,
    pub learning_due: i64,
    pub review_total: i64,
    pub review_due: i64,
    /// Raw number of review-state cards past due (ignores the daily cap).
    pub review_due_raw: i64,
    /// Informational counters (used by tests and diagnostics).
    #[allow(dead_code)]
    pub new_introduced_today: i64,
    #[allow(dead_code)]
    pub reviews_done_today: i64,
}

impl DeckCounts {
    pub fn due_now(&self) -> i64 {
        self.new_available + self.learning_due + self.review_due
    }
}

#[derive(Clone, Debug)]
pub struct ValidatedDeck {
    pub name: String,
    pub description: String,
    pub desired_retention: f64,
    pub new_per_day: i64,
    pub max_reviews_per_day: i64,
    pub learning_steps: String,
    pub relearning_steps: String,
}

/// Validate deck form fields. Errors are i18n keys (already resolved by the caller).
pub fn validate_deck_form(
    name: &str,
    description: &str,
    desired_retention: &str,
    new_per_day: &str,
    max_reviews_per_day: &str,
    learning_steps: &str,
    relearning_steps: &str,
) -> Result<ValidatedDeck, &'static str> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("err_deck_name");
    }
    if name.chars().count() > 120 {
        return Err("err_deck_name_long");
    }
    let description = description.trim().to_string();
    if description.chars().count() > 2000 {
        return Err("err_text_too_long");
    }
    let retention: f64 = desired_retention.trim().replace(',', ".").parse().map_err(|_| "err_retention")?;
    if !(0.70..=0.99).contains(&retention) || !retention.is_finite() {
        return Err("err_retention");
    }
    let new_per_day: i64 = new_per_day.trim().parse().map_err(|_| "err_new_per_day")?;
    if !(0..=9999).contains(&new_per_day) {
        return Err("err_new_per_day");
    }
    let max_reviews_per_day: i64 = max_reviews_per_day
        .trim()
        .parse()
        .map_err(|_| "err_reviews_per_day")?;
    if !(0..=99_999).contains(&max_reviews_per_day) {
        return Err("err_reviews_per_day");
    }
    let learning = normalize_steps(learning_steps).map_err(|_| "err_steps")?;
    let relearning = normalize_steps(relearning_steps).map_err(|_| "err_steps")?;
    Ok(ValidatedDeck {
        name,
        description,
        desired_retention: (retention * 100.0).round() / 100.0,
        new_per_day,
        max_reviews_per_day,
        learning_steps: learning,
        relearning_steps: relearning,
    })
}

// ---------------------------------------------------------------------------
// Media
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Media {
    pub id: String,
    pub filename: String,
    pub original_name: String,
    pub mime: String,
    pub width: i64,
    pub height: i64,
    pub size: i64,
    pub created_at: i64,
}

impl Media {
    pub fn url(&self) -> String {
        format!("/media/{}", self.filename)
    }
}

// ---------------------------------------------------------------------------
// Notes & fields
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteType {
    Basic,
    BasicReversed,
    ImageQa,
    ImageOcclusion,
}

impl NoteType {
    pub const ALL: [NoteType; 4] = [
        NoteType::Basic,
        NoteType::BasicReversed,
        NoteType::ImageQa,
        NoteType::ImageOcclusion,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            NoteType::Basic => "basic",
            NoteType::BasicReversed => "basic_reversed",
            NoteType::ImageQa => "image_qa",
            NoteType::ImageOcclusion => "image_occlusion",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "basic" => Some(NoteType::Basic),
            "basic_reversed" => Some(NoteType::BasicReversed),
            "image_qa" => Some(NoteType::ImageQa),
            "image_occlusion" => Some(NoteType::ImageOcclusion),
            _ => None,
        }
    }

    /// i18n key for the human readable name.
    pub fn title_key(self) -> &'static str {
        match self {
            NoteType::Basic => "type_basic",
            NoteType::BasicReversed => "type_basic_reversed",
            NoteType::ImageQa => "type_image_qa",
            NoteType::ImageOcclusion => "type_image_occlusion",
        }
    }

    pub fn desc_key(self) -> &'static str {
        match self {
            NoteType::Basic => "type_basic_desc",
            NoteType::BasicReversed => "type_basic_reversed_desc",
            NoteType::ImageQa => "type_image_qa_desc",
            NoteType::ImageOcclusion => "type_image_occlusion_desc",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BasicFields {
    #[serde(default)]
    pub front: String,
    #[serde(default)]
    pub back: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImageQaFields {
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub question_image: Option<String>,
    #[serde(default)]
    pub answer: String,
    #[serde(default)]
    pub answer_image: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcclusionMode {
    HideAllGuessOne,
    HideOneGuessOne,
    HideAllRevealAll,
}

impl OcclusionMode {
    pub const ALL: [OcclusionMode; 3] = [
        OcclusionMode::HideAllGuessOne,
        OcclusionMode::HideOneGuessOne,
        OcclusionMode::HideAllRevealAll,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            OcclusionMode::HideAllGuessOne => "hide_all_guess_one",
            OcclusionMode::HideOneGuessOne => "hide_one_guess_one",
            OcclusionMode::HideAllRevealAll => "hide_all_reveal_all",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "hide_all_guess_one" => Some(OcclusionMode::HideAllGuessOne),
            "hide_one_guess_one" => Some(OcclusionMode::HideOneGuessOne),
            "hide_all_reveal_all" => Some(OcclusionMode::HideAllRevealAll),
            _ => None,
        }
    }

    pub fn title_key(self) -> &'static str {
        match self {
            OcclusionMode::HideAllGuessOne => "mode_hide_all_guess_one",
            OcclusionMode::HideOneGuessOne => "mode_hide_one_guess_one",
            OcclusionMode::HideAllRevealAll => "mode_hide_all_reveal_all",
        }
    }

    pub fn desc_key(self) -> &'static str {
        match self {
            OcclusionMode::HideAllGuessOne => "mode_hide_all_guess_one_desc",
            OcclusionMode::HideOneGuessOne => "mode_hide_one_guess_one_desc",
            OcclusionMode::HideAllRevealAll => "mode_hide_all_reveal_all_desc",
        }
    }

    /// Guess-one modes create one card per shape; reveal-all creates a single card.
    pub fn one_card_per_shape(self) -> bool {
        !matches!(self, OcclusionMode::HideAllRevealAll)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    Rect,
    Ellipse,
    Polygon,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shape {
    #[serde(default)]
    pub id: String,
    pub kind: ShapeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub w: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<[f64; 2]>>,
}

impl Shape {
    pub fn is_valid(&self) -> bool {
        if self.id.is_empty()
            || self.id.len() > 64
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return false;
        }
        match self.kind {
            ShapeKind::Rect | ShapeKind::Ellipse => {
                let (Some(x), Some(y), Some(w), Some(h)) = (self.x, self.y, self.w, self.h) else {
                    return false;
                };
                let ok = |v: f64| v.is_finite();
                ok(x) && ok(y) && ok(w) && ok(h)
                    && x >= -1e-6
                    && y >= -1e-6
                    && w > 0.002
                    && h > 0.002
                    && x + w <= 1.000_001
                    && y + h <= 1.000_001
            }
            ShapeKind::Polygon => {
                let Some(points) = &self.points else {
                    return false;
                };
                if points.len() < 3 || points.len() > MAX_POLY_POINTS {
                    return false;
                }
                let mut area = 0.0;
                for (i, p) in points.iter().enumerate() {
                    if !p[0].is_finite() || !p[1].is_finite() {
                        return false;
                    }
                    if !(0.0..=1.0).contains(&p[0]) || !(0.0..=1.0).contains(&p[1]) {
                        return false;
                    }
                    let q = points[(i + 1) % points.len()];
                    area += p[0] * q[1] - q[0] * p[1];
                }
                area.abs() / 2.0 > 1e-5
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OcclusionFields {
    #[serde(default)]
    pub image_id: String,
    #[serde(default = "default_mode")]
    pub mode: OcclusionMode,
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub extra: String,
    #[serde(default)]
    pub shapes: Vec<Shape>,
}

fn default_mode() -> OcclusionMode {
    OcclusionMode::HideAllGuessOne
}

impl Default for OcclusionFields {
    fn default() -> Self {
        Self {
            image_id: String::new(),
            mode: OcclusionMode::HideAllGuessOne,
            header: String::new(),
            extra: String::new(),
            shapes: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum NoteContent {
    Basic(BasicFields),
    ImageQa(ImageQaFields),
    Occlusion(OcclusionFields),
}

#[derive(Clone, Debug)]
pub struct Note {
    pub id: i64,
    pub deck_id: i64,
    pub note_type: NoteType,
    pub fields_json: String,
    pub tags: String,
}

impl Note {
    pub fn content(&self) -> Option<NoteContent> {
        parse_content(self.note_type, &self.fields_json)
    }

    /// Comma-separated tags as a list.
    pub fn tag_list(&self) -> Vec<String> {
        self.tags
            .split(',')
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .map(|t| t.to_string())
            .collect()
    }
}

pub fn parse_content(note_type: NoteType, fields_json: &str) -> Option<NoteContent> {
    match note_type {
        NoteType::Basic | NoteType::BasicReversed => {
            serde_json::from_str::<BasicFields>(fields_json).ok().map(NoteContent::Basic)
        }
        NoteType::ImageQa => serde_json::from_str::<ImageQaFields>(fields_json)
            .ok()
            .map(NoteContent::ImageQa),
        NoteType::ImageOcclusion => serde_json::from_str::<OcclusionFields>(fields_json)
            .ok()
            .map(NoteContent::Occlusion),
    }
}

/// Shape IDs become template keys. Template keys drive card reconciliation on edits.
pub fn occlusion_template_key(shape_id: &str) -> String {
    format!("shape:{shape_id}")
}

pub fn template_keys(note_type: NoteType, fields_json: &str) -> Result<Vec<String>, &'static str> {
    match note_type {
        NoteType::Basic | NoteType::ImageQa => Ok(vec!["fwd".to_string()]),
        NoteType::BasicReversed => Ok(vec!["fwd".to_string(), "rev".to_string()]),
        NoteType::ImageOcclusion => {
            let f: OcclusionFields =
                serde_json::from_str(fields_json).map_err(|_| "err_occlusion_shapes_invalid")?;
            if f.mode.one_card_per_shape() {
                Ok(f.shapes.iter().map(|s| occlusion_template_key(&s.id)).collect())
            } else {
                Ok(vec!["all".to_string()])
            }
        }
    }
}

pub fn validate_occlusion_fields(f: &OcclusionFields) -> Result<(), &'static str> {
    if f.image_id.trim().is_empty() {
        return Err("err_occlusion_image_required");
    }
    if f.header.chars().count() > MAX_TEXT_LEN || f.extra.chars().count() > MAX_TEXT_LEN {
        return Err("err_text_too_long");
    }
    if f.shapes.is_empty() {
        return Err("err_occlusion_shapes_required");
    }
    if f.shapes.len() > MAX_SHAPES {
        return Err("err_too_many_shapes");
    }
    let mut seen = std::collections::HashSet::new();
    for s in &f.shapes {
        if !s.is_valid() || !seen.insert(s.id.as_str()) {
            return Err("err_occlusion_shapes_invalid");
        }
    }
    Ok(())
}

/// Normalize tags from free text: comma separated, trimmed, de-duplicated.
/// Returns (stored string, list).
pub fn normalize_tags(input: &str) -> Result<String, &'static str> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for raw in input.split(',') {
        let tag = raw.trim().trim_start_matches('#').trim();
        if tag.is_empty() {
            continue;
        }
        if tag.chars().count() > MAX_TAG_LEN {
            return Err("err_text_too_long");
        }
        let key = tag.to_lowercase();
        if !seen.contains(&key) {
            seen.push(key.clone());
            out.push(tag.to_string());
            if out.len() > MAX_TAGS {
                return Err("err_too_many_tags");
            }
        }
    }
    Ok(out.join(", "))
}

// ---------------------------------------------------------------------------
// Cards
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Card {
    pub id: i64,
    pub note_id: i64,
    pub deck_id: i64,
    pub template_key: String,
    pub state: CardState,
    pub due: i64,
    pub stability: f64,
    pub difficulty: f64,
    pub reps: i64,
    pub lapses: i64,
    pub last_review: Option<i64>,
    pub elapsed_days: i64,
    pub scheduled_days: i64,
    pub step_index: i64,
}

impl Card {
    pub fn sched(&self) -> SchedCard {
        SchedCard {
            state: self.state,
            due: self.due,
            stability: self.stability as f32,
            difficulty: self.difficulty as f32,
            reps: self.reps,
            lapses: self.lapses,
            last_review: self.last_review,
            elapsed_days: self.elapsed_days,
            scheduled_days: self.scheduled_days,
            step_index: self.step_index,
        }
    }
}

#[derive(Clone, Debug)]
pub struct NoteListItem {
    pub note: Note,
    pub card_count: i64,
    pub next_due: Option<i64>,
    pub has_new: bool,
    pub has_learning: bool,
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(id: &str, x: f64, y: f64, w: f64, h: f64) -> Shape {
        Shape {
            id: id.into(),
            kind: ShapeKind::Rect,
            x: Some(x),
            y: Some(y),
            w: Some(w),
            h: Some(h),
            points: None,
        }
    }

    #[test]
    fn shape_validation() {
        assert!(rect("abc-1", 0.1, 0.1, 0.2, 0.2).is_valid());
        assert!(!rect("abc", 0.9, 0.9, 0.2, 0.2).is_valid());
        assert!(!rect("abc", 0.1, 0.1, 0.0, 0.2).is_valid());
        assert!(!rect("bad id", 0.1, 0.1, 0.2, 0.2).is_valid());
        assert!(!rect("", 0.1, 0.1, 0.2, 0.2).is_valid());
        let poly = Shape {
            id: "p1".into(),
            kind: ShapeKind::Polygon,
            x: None,
            y: None,
            w: None,
            h: None,
            points: Some(vec![[0.1, 0.1], [0.5, 0.1], [0.3, 0.5]]),
        };
        assert!(poly.is_valid());
        let mut degenerate = poly.clone();
        degenerate.points = Some(vec![[0.1, 0.1], [0.2, 0.2], [0.3, 0.3]]);
        assert!(!degenerate.is_valid());
        let mut two_points = poly.clone();
        two_points.points = Some(vec![[0.1, 0.1], [0.2, 0.2]]);
        assert!(!two_points.is_valid());
    }

    #[test]
    fn template_keys_by_mode() {
        let mut f = OcclusionFields::default();
        f.image_id = "img".into();
        f.shapes = vec![rect("a", 0.1, 0.1, 0.2, 0.2), rect("b", 0.4, 0.4, 0.2, 0.2)];
        let json = serde_json::to_string(&f).unwrap();
        assert_eq!(
            template_keys(NoteType::ImageOcclusion, &json).unwrap(),
            vec!["shape:a".to_string(), "shape:b".to_string()]
        );
        f.mode = OcclusionMode::HideAllRevealAll;
        let json = serde_json::to_string(&f).unwrap();
        assert_eq!(template_keys(NoteType::ImageOcclusion, &json).unwrap(), vec!["all".to_string()]);
        assert_eq!(
            template_keys(NoteType::BasicReversed, "{}").unwrap(),
            vec!["fwd".to_string(), "rev".to_string()]
        );
        assert_eq!(template_keys(NoteType::Basic, "{}").unwrap(), vec!["fwd".to_string()]);
    }

    #[test]
    fn steps_parsing() {
        assert_eq!(parse_steps_minutes("1, 10"), Ok(vec![1, 10]));
        assert!(parse_steps_minutes("").is_err());
        assert!(parse_steps_minutes("0, 10").is_err());
        assert!(parse_steps_minutes("1, 2000").is_err());
        assert!(parse_steps_minutes("1,,2").is_err());
        assert_eq!(normalize_steps(" 5 ,10 ").unwrap(), "5, 10");
    }

    #[test]
    fn deck_validation() {
        let ok = validate_deck_form("Anatomy", "", "0.9", "20", "200", "1, 10", "10").unwrap();
        assert_eq!(ok.desired_retention, 0.9);
        assert!(validate_deck_form("", "", "0.9", "20", "200", "1, 10", "10").is_err());
        assert!(validate_deck_form("A", "", "0.5", "20", "200", "1, 10", "10").is_err());
        assert!(validate_deck_form("A", "", "0.9", "-1", "200", "1, 10", "10").is_err());
    }

    #[test]
    fn tags_normalization() {
        assert_eq!(normalize_tags(" anatomy, Anatomy, chapter 3 ").unwrap(), "anatomy, chapter 3");
        assert_eq!(normalize_tags("  ").unwrap(), "");
    }
}
