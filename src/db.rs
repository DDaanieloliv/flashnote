//! SQLite persistence and collection logic.

use std::path::Path;

use chrono::{Duration, Local, NaiveDate, TimeZone};
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::fsrs::{self, CardState, Rating};
use crate::models::{
    Card, Deck, DeckCounts, Media, Note, NoteListItem, NoteType, ValidatedDeck,
};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS decks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    desired_retention REAL NOT NULL DEFAULT 0.9,
    new_per_day INTEGER NOT NULL DEFAULT 20,
    max_reviews_per_day INTEGER NOT NULL DEFAULT 200,
    learning_steps TEXT NOT NULL DEFAULT '1, 10',
    relearning_steps TEXT NOT NULL DEFAULT '10',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS media (
    id TEXT PRIMARY KEY,
    filename TEXT NOT NULL UNIQUE,
    original_name TEXT NOT NULL,
    mime TEXT NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    size INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS notes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    deck_id INTEGER NOT NULL REFERENCES decks(id) ON DELETE CASCADE,
    note_type TEXT NOT NULL,
    fields TEXT NOT NULL,
    tags TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS cards (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    note_id INTEGER NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
    deck_id INTEGER NOT NULL REFERENCES decks(id) ON DELETE CASCADE,
    template_key TEXT NOT NULL,
    state INTEGER NOT NULL DEFAULT 0,
    due INTEGER NOT NULL,
    stability REAL NOT NULL DEFAULT 0,
    difficulty REAL NOT NULL DEFAULT 0,
    reps INTEGER NOT NULL DEFAULT 0,
    lapses INTEGER NOT NULL DEFAULT 0,
    last_review INTEGER,
    elapsed_days INTEGER NOT NULL DEFAULT 0,
    scheduled_days INTEGER NOT NULL DEFAULT 0,
    step_index INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    UNIQUE(note_id, template_key)
);

CREATE TABLE IF NOT EXISTS review_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
    deck_id INTEGER NOT NULL REFERENCES decks(id) ON DELETE CASCADE,
    rating INTEGER NOT NULL,
    state_before INTEGER NOT NULL,
    due_before INTEGER NOT NULL,
    stability_before REAL NOT NULL,
    difficulty_before REAL NOT NULL,
    reps_before INTEGER NOT NULL,
    lapses_before INTEGER NOT NULL,
    last_review_before INTEGER,
    elapsed_days_before INTEGER NOT NULL,
    scheduled_days_before INTEGER NOT NULL,
    step_index_before INTEGER NOT NULL,
    state_after INTEGER NOT NULL,
    due_after INTEGER NOT NULL,
    stability_after REAL NOT NULL,
    difficulty_after REAL NOT NULL,
    scheduled_days_after INTEGER NOT NULL,
    reviewed_at INTEGER NOT NULL,
    undone INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_notes_deck ON notes(deck_id);
CREATE INDEX IF NOT EXISTS idx_cards_deck_state_due ON cards(deck_id, state, due);
CREATE INDEX IF NOT EXISTS idx_cards_note ON cards(note_id);
CREATE INDEX IF NOT EXISTS idx_review_logs_deck_time ON review_logs(deck_id, reviewed_at, undone);
"#;

pub fn init_db(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

#[cfg(test)]
pub fn init_memory_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn
}

// ---------------------------------------------------------------------------
// Time helpers
// ---------------------------------------------------------------------------

pub fn local_midnight(date: NaiveDate) -> i64 {
    let naive = date.and_hms_opt(0, 0, 0).expect("valid midnight");
    naive
        .and_local_timezone(Local)
        .earliest()
        .map(|d| d.timestamp())
        .unwrap_or_else(|| naive.and_utc().timestamp())
}

pub fn today_start() -> i64 {
    local_midnight(Local::now().date_naive())
}

pub fn local_date(ts: i64) -> NaiveDate {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.date_naive())
        .unwrap_or_else(|| Local::now().date_naive())
}

// ---------------------------------------------------------------------------
// Row mappers
// ---------------------------------------------------------------------------

fn deck_from_row(row: &Row<'_>) -> rusqlite::Result<Deck> {
    Ok(Deck {
        id: row.get("id")?,
        name: row.get("name")?,
        description: row.get("description")?,
        desired_retention: row.get("desired_retention")?,
        new_per_day: row.get("new_per_day")?,
        max_reviews_per_day: row.get("max_reviews_per_day")?,
        learning_steps: row.get("learning_steps")?,
        relearning_steps: row.get("relearning_steps")?,
    })
}

fn note_from_row(row: &Row<'_>) -> rusqlite::Result<Note> {
    let note_type_str: String = row.get("note_type")?;
    let note_type = NoteType::from_str(&note_type_str).unwrap_or(NoteType::Basic);
    Ok(Note {
        id: row.get("id")?,
        deck_id: row.get("deck_id")?,
        note_type,
        fields_json: row.get("fields")?,
        tags: row.get("tags")?,
    })
}

fn card_from_row(row: &Row<'_>) -> rusqlite::Result<Card> {
    let state: i64 = row.get("state")?;
    Ok(Card {
        id: row.get("id")?,
        note_id: row.get("note_id")?,
        deck_id: row.get("deck_id")?,
        template_key: row.get("template_key")?,
        state: CardState::from_i64(state),
        due: row.get("due")?,
        stability: row.get("stability")?,
        difficulty: row.get("difficulty")?,
        reps: row.get("reps")?,
        lapses: row.get("lapses")?,
        last_review: row.get("last_review")?,
        elapsed_days: row.get("elapsed_days")?,
        scheduled_days: row.get("scheduled_days")?,
        step_index: row.get("step_index")?,
    })
}

fn media_from_row(row: &Row<'_>) -> rusqlite::Result<Media> {
    Ok(Media {
        id: row.get("id")?,
        filename: row.get("filename")?,
        original_name: row.get("original_name")?,
        mime: row.get("mime")?,
        width: row.get("width")?,
        height: row.get("height")?,
        size: row.get("size")?,
        created_at: row.get("created_at")?,
    })
}

// ---------------------------------------------------------------------------
// Decks
// ---------------------------------------------------------------------------

pub fn list_decks(conn: &Connection) -> rusqlite::Result<Vec<Deck>> {
    let mut stmt = conn.prepare("SELECT * FROM decks ORDER BY name COLLATE NOCASE, id")?;
    let rows = stmt.query_map([], deck_from_row)?;
    rows.collect()
}

pub fn get_deck(conn: &Connection, id: i64) -> rusqlite::Result<Option<Deck>> {
    conn.query_row("SELECT * FROM decks WHERE id=?1", params![id], deck_from_row)
        .optional()
}

pub fn create_deck(conn: &Connection, v: &ValidatedDeck, now: i64) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO decks (name, description, desired_retention, new_per_day, max_reviews_per_day, learning_steps, relearning_steps, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            v.name,
            v.description,
            v.desired_retention,
            v.new_per_day,
            v.max_reviews_per_day,
            v.learning_steps,
            v.relearning_steps,
            now,
            now
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn update_deck(conn: &Connection, id: i64, v: &ValidatedDeck, now: i64) -> rusqlite::Result<bool> {
    let n = conn.execute(
        "UPDATE decks SET name=?1, description=?2, desired_retention=?3, new_per_day=?4, max_reviews_per_day=?5, learning_steps=?6, relearning_steps=?7, updated_at=?8 WHERE id=?9",
        params![
            v.name,
            v.description,
            v.desired_retention,
            v.new_per_day,
            v.max_reviews_per_day,
            v.learning_steps,
            v.relearning_steps,
            now,
            id
        ],
    )?;
    Ok(n > 0)
}

pub fn delete_deck(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM decks WHERE id=?1", params![id])? > 0)
}

// ---------------------------------------------------------------------------
// Media
// ---------------------------------------------------------------------------

pub fn insert_media(conn: &Connection, m: &Media) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO media (id, filename, original_name, mime, width, height, size, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![m.id, m.filename, m.original_name, m.mime, m.width, m.height, m.size, m.created_at],
    )?;
    Ok(())
}

pub fn get_media(conn: &Connection, id: &str) -> rusqlite::Result<Option<Media>> {
    conn.query_row("SELECT * FROM media WHERE id=?1", params![id], media_from_row)
        .optional()
}

// ---------------------------------------------------------------------------
// Deck counts & queue picking
// ---------------------------------------------------------------------------

pub fn deck_counts(
    conn: &Connection,
    deck: &Deck,
    now: i64,
    today_start: i64,
) -> rusqlite::Result<DeckCounts> {
    let (new_introduced_today, reviews_done_today): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(CASE WHEN state_before=0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state_before=2 THEN 1 ELSE 0 END), 0)
         FROM review_logs WHERE deck_id=?1 AND reviewed_at>=?2 AND undone=0",
        params![deck.id, today_start],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    let mut c = DeckCounts {
        new_introduced_today,
        reviews_done_today,
        ..Default::default()
    };

    let mut stmt = conn.prepare(
        "SELECT state, COUNT(*), COALESCE(SUM(CASE WHEN due<=?2 THEN 1 ELSE 0 END), 0)
         FROM cards WHERE deck_id=?1 GROUP BY state",
    )?;
    let mut rows = stmt.query(params![deck.id, now])?;
    while let Some(row) = rows.next()? {
        let state: i64 = row.get(0)?;
        let total: i64 = row.get(1)?;
        let due: i64 = row.get(2)?;
        match CardState::from_i64(state) {
            CardState::New => c.new_total = total,
            CardState::Learning | CardState::Relearning => {
                c.learning_total += total;
                c.learning_due += due;
            }
            CardState::Review => {
                c.review_total = total;
                c.review_due_raw = due;
            }
        }
    }
    c.total = c.new_total + c.learning_total + c.review_total;

    let remaining_new = (deck.new_per_day - new_introduced_today).max(0);
    c.new_available = remaining_new.min(c.new_total);
    c.review_due = if reviews_done_today >= deck.max_reviews_per_day {
        0
    } else {
        c.review_due_raw
    };
    Ok(c)
}

pub fn next_future_due(conn: &Connection, deck_id: i64, now: i64) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT MIN(due) FROM cards WHERE deck_id=?1 AND state != 0 AND due > ?2",
        params![deck_id, now],
        |r| r.get(0),
    )
}

pub fn pick_next_card(
    conn: &Connection,
    deck: &Deck,
    now: i64,
    today_start: i64,
) -> rusqlite::Result<Option<Card>> {
    let counts = deck_counts(conn, deck, now, today_start)?;
    if counts.learning_due > 0 {
        return conn
            .query_row(
                "SELECT * FROM cards WHERE deck_id=?1 AND state IN (1, 3) AND due<=?2 ORDER BY due ASC, id ASC LIMIT 1",
                params![deck.id, now],
                card_from_row,
            )
            .optional();
    }
    if counts.review_due > 0 {
        return conn
            .query_row(
                "SELECT * FROM cards WHERE deck_id=?1 AND state=2 AND due<=?2 ORDER BY due ASC, id ASC LIMIT 1",
                params![deck.id, now],
                card_from_row,
            )
            .optional();
    }
    if counts.new_available > 0 {
        return conn
            .query_row(
                "SELECT * FROM cards WHERE deck_id=?1 AND state=0 ORDER BY due ASC, id ASC LIMIT 1",
                params![deck.id],
                card_from_row,
            )
            .optional();
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Notes & card generation
// ---------------------------------------------------------------------------

fn insert_new_card(
    conn: &Connection,
    note_id: i64,
    deck_id: i64,
    template_key: &str,
    now: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO cards (note_id, deck_id, template_key, state, due, created_at) VALUES (?1, ?2, ?3, 0, ?4, ?5)",
        params![note_id, deck_id, template_key, now, now],
    )?;
    Ok(())
}

/// Scheduling snapshot for a card imported from a deck export or Anki package.
#[derive(Clone, Debug)]
pub struct ImportedCard {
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

/// Insert a note together with pre-built cards (used by the importers).
/// The caller is responsible for running this inside a transaction.
pub fn insert_imported_note(
    conn: &Connection,
    deck_id: i64,
    note_type: NoteType,
    fields_json: &str,
    tags: &str,
    cards: &[ImportedCard],
    now: i64,
) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO notes (deck_id, note_type, fields, tags, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![deck_id, note_type.as_str(), fields_json, tags, now, now],
    )?;
    let note_id = conn.last_insert_rowid();
    for card in cards {
        conn.execute(
            "INSERT INTO cards (
                note_id, deck_id, template_key, state, due, stability, difficulty,
                reps, lapses, last_review, elapsed_days, scheduled_days, step_index, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                note_id,
                deck_id,
                card.template_key,
                card.state.as_i64(),
                card.due,
                card.stability,
                card.difficulty,
                card.reps,
                card.lapses,
                card.last_review,
                card.elapsed_days,
                card.scheduled_days,
                card.step_index,
                now
            ],
        )?;
    }
    Ok(note_id)
}

/// True when the deck already contains an identical note (type, fields and tags).
pub fn note_exists_exact(
    conn: &Connection,
    deck_id: i64,
    note_type: NoteType,
    fields_json: &str,
    tags: &str,
) -> rusqlite::Result<bool> {
    let found: i64 = conn.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM notes
            WHERE deck_id=?1 AND note_type=?2 AND fields=?3 AND tags=?4
         )",
        params![deck_id, note_type.as_str(), fields_json, tags],
        |r| r.get(0),
    )?;
    Ok(found != 0)
}

/// Find existing media rows with the same original name and byte size. Used by
/// importers to reuse identical images instead of creating duplicates.
pub fn find_media_by_name_size(
    conn: &Connection,
    original_name: &str,
    size: i64,
) -> rusqlite::Result<Vec<Media>> {
    let mut stmt = conn.prepare(
        "SELECT * FROM media WHERE original_name=?1 AND size=?2 ORDER BY created_at ASC, id ASC",
    )?;
    let rows = stmt.query_map(params![original_name, size], media_from_row)?;
    rows.collect()
}

pub fn create_note(
    conn: &Connection,
    deck_id: i64,
    note_type: NoteType,
    fields_json: &str,
    tags: &str,
    keys: &[String],
    now: i64,
) -> rusqlite::Result<i64> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO notes (deck_id, note_type, fields, tags, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![deck_id, note_type.as_str(), fields_json, tags, now, now],
    )?;
    let note_id = tx.last_insert_rowid();
    for key in keys {
        insert_new_card(&tx, note_id, deck_id, key, now)?;
    }
    tx.commit()?;
    Ok(note_id)
}

/// Update a note and reconcile its cards. Existing cards with the same template key keep
/// their scheduling state; removed keys are deleted (their review logs cascade); new keys
/// are added as fresh cards.
pub fn update_note(
    conn: &Connection,
    note_id: i64,
    note_type: NoteType,
    fields_json: &str,
    tags: &str,
    keys: &[String],
    now: i64,
) -> rusqlite::Result<bool> {
    let tx = conn.unchecked_transaction()?;
    let old = get_note(&tx, note_id)?;
    let Some(old) = old else {
        return Ok(false);
    };

    if old.note_type != note_type {
        // Type switch: every template key is conceptually new, reset all cards.
        tx.execute("DELETE FROM cards WHERE note_id=?1", params![note_id])?;
        for key in keys {
            insert_new_card(&tx, note_id, old.deck_id, key, now)?;
        }
    } else {
        let mut stmt = tx.prepare("SELECT id, template_key FROM cards WHERE note_id=?1")?;
        let existing: Vec<(i64, String)> = stmt
            .query_map(params![note_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        for (id, key) in &existing {
            if !keys.iter().any(|k| k == key) {
                tx.execute("DELETE FROM cards WHERE id=?1", params![id])?;
            }
        }
        for key in keys {
            if !existing.iter().any(|(_, k)| k == key) {
                insert_new_card(&tx, note_id, old.deck_id, key, now)?;
            }
        }
    }

    tx.execute(
        "UPDATE notes SET note_type=?1, fields=?2, tags=?3, updated_at=?4 WHERE id=?5",
        params![note_type.as_str(), fields_json, tags, now, note_id],
    )?;
    tx.commit()?;
    Ok(true)
}

pub fn delete_note(conn: &Connection, note_id: i64) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM notes WHERE id=?1", params![note_id])? > 0)
}

pub fn get_note(conn: &Connection, note_id: i64) -> rusqlite::Result<Option<Note>> {
    conn.query_row("SELECT * FROM notes WHERE id=?1", params![note_id], note_from_row)
        .optional()
}

pub fn list_notes(conn: &Connection, deck_id: i64, query: &str) -> rusqlite::Result<Vec<NoteListItem>> {
    let q = query.trim();
    let mut sql = String::from(
        "SELECT n.id, n.deck_id, n.note_type, n.fields, n.tags,
                COUNT(c.id) AS card_count,
                MIN(CASE WHEN c.state != 0 THEN c.due END) AS next_due,
                COALESCE(MAX(CASE WHEN c.state=0 THEN 1 ELSE 0 END), 0) AS has_new,
                COALESCE(MAX(CASE WHEN c.state IN (1, 3) THEN 1 ELSE 0 END), 0) AS has_learning
         FROM notes n LEFT JOIN cards c ON c.note_id = n.id
         WHERE n.deck_id = ?1",
    );
    let pattern;
    if !q.is_empty() {
        // Search card text values (not raw JSON keys) and tags.
        sql.push_str(
            " AND (COALESCE(json_extract(n.fields, '$.front'), '') LIKE ?2 ESCAPE '\\' \
                OR COALESCE(json_extract(n.fields, '$.back'), '') LIKE ?2 ESCAPE '\\' \
                OR COALESCE(json_extract(n.fields, '$.question'), '') LIKE ?2 ESCAPE '\\' \
                OR COALESCE(json_extract(n.fields, '$.answer'), '') LIKE ?2 ESCAPE '\\' \
                OR COALESCE(json_extract(n.fields, '$.header'), '') LIKE ?2 ESCAPE '\\' \
                OR COALESCE(json_extract(n.fields, '$.extra'), '') LIKE ?2 ESCAPE '\\' \
                OR n.tags LIKE ?2 ESCAPE '\\')",
        );
        let escaped = q
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        pattern = format!("%{escaped}%");
    } else {
        pattern = String::new();
    }
    sql.push_str(" GROUP BY n.id ORDER BY n.updated_at DESC, n.id DESC LIMIT 200");

    let mut stmt = conn.prepare(&sql)?;
    let map_row = |row: &Row<'_>| -> rusqlite::Result<NoteListItem> {
        let note_type_str: String = row.get("note_type")?;
        let note = Note {
            id: row.get("id")?,
            deck_id: row.get("deck_id")?,
            note_type: NoteType::from_str(&note_type_str).unwrap_or(NoteType::Basic),
            fields_json: row.get("fields")?,
            tags: row.get("tags")?,
        };
        Ok(NoteListItem {
            note,
            card_count: row.get("card_count")?,
            next_due: row.get("next_due")?,
            has_new: row.get::<_, i64>("has_new")? != 0,
            has_learning: row.get::<_, i64>("has_learning")? != 0,
        })
    };

    let items = if q.is_empty() {
        stmt.query_map(params![deck_id], map_row)?.collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        stmt.query_map(params![deck_id, pattern], map_row)?.collect::<rusqlite::Result<Vec<_>>>()?
    };
    Ok(items)
}

pub fn count_notes(conn: &Connection, deck_id: i64) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COUNT(*) FROM notes WHERE deck_id=?1",
        params![deck_id],
        |r| r.get(0),
    )
}

/// All note ids in a deck, in the same order shown in the deck's note list.
pub fn list_note_ids(conn: &Connection, deck_id: i64) -> rusqlite::Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM notes WHERE deck_id=?1 ORDER BY updated_at DESC, id DESC",
    )?;
    let rows = stmt.query_map(params![deck_id], |r| r.get(0))?;
    rows.collect()
}

/// Every note in a deck without the list pagination limit, ordered by id for exports.
pub fn list_all_notes(conn: &Connection, deck_id: i64) -> rusqlite::Result<Vec<Note>> {
    let mut stmt = conn.prepare("SELECT * FROM notes WHERE deck_id=?1 ORDER BY id ASC")?;
    let rows = stmt.query_map(params![deck_id], note_from_row)?;
    rows.collect()
}

pub fn list_cards_for_note(conn: &Connection, note_id: i64) -> rusqlite::Result<Vec<Card>> {
    let mut stmt = conn.prepare("SELECT * FROM cards WHERE note_id=?1 ORDER BY id ASC")?;
    let rows = stmt.query_map(params![note_id], card_from_row)?;
    rows.collect()
}

pub fn list_cards_for_deck(conn: &Connection, deck_id: i64) -> rusqlite::Result<Vec<Card>> {
    let mut stmt = conn.prepare(
        "SELECT * FROM cards WHERE deck_id=?1 ORDER BY note_id ASC, id ASC",
    )?;
    let rows = stmt.query_map(params![deck_id], card_from_row)?;
    rows.collect()
}

// ---------------------------------------------------------------------------
// Cards & review
// ---------------------------------------------------------------------------

pub fn get_card(conn: &Connection, card_id: i64) -> rusqlite::Result<Option<Card>> {
    conn.query_row("SELECT * FROM cards WHERE id=?1", params![card_id], card_from_row)
        .optional()
}

pub fn answer_card(
    conn: &Connection,
    card_id: i64,
    rating: Rating,
    now: i64,
) -> rusqlite::Result<Option<Card>> {
    let tx = conn.unchecked_transaction()?;
    let Some(card) = get_card(&tx, card_id)? else {
        return Ok(None);
    };
    let Some(deck) = get_deck(&tx, card.deck_id)? else {
        return Ok(None);
    };
    let cfg = deck.fsrs_config();
    let next = fsrs::schedule(&card.sched(), rating, now, &cfg);

    tx.execute(
        "UPDATE cards SET state=?1, due=?2, stability=?3, difficulty=?4, reps=?5, lapses=?6,
                last_review=?7, elapsed_days=?8, scheduled_days=?9, step_index=?10 WHERE id=?11",
        params![
            next.state.as_i64(),
            next.due,
            next.stability as f64,
            next.difficulty as f64,
            next.reps,
            next.lapses,
            next.last_review,
            next.elapsed_days,
            next.scheduled_days,
            next.step_index,
            card_id
        ],
    )?;

    tx.execute(
        "INSERT INTO review_logs (
            card_id, deck_id, rating,
            state_before, due_before, stability_before, difficulty_before, reps_before, lapses_before,
            last_review_before, elapsed_days_before, scheduled_days_before, step_index_before,
            state_after, due_after, stability_after, difficulty_after, scheduled_days_after,
            reviewed_at, undone
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, 0)",
        params![
            card_id,
            card.deck_id,
            rating.as_i64(),
            card.state.as_i64(),
            card.due,
            card.stability,
            card.difficulty,
            card.reps,
            card.lapses,
            card.last_review,
            card.elapsed_days,
            card.scheduled_days,
            card.step_index,
            next.state.as_i64(),
            next.due,
            next.stability as f64,
            next.difficulty as f64,
            next.scheduled_days,
            now
        ],
    )?;

    tx.commit()?;
    get_card(conn, card_id)
}

struct UndoLog {
    id: i64,
    card_id: i64,
    state_before: i64,
    due_before: i64,
    stability_before: f64,
    difficulty_before: f64,
    reps_before: i64,
    lapses_before: i64,
    last_review_before: Option<i64>,
    elapsed_days_before: i64,
    scheduled_days_before: i64,
    step_index_before: i64,
}

/// Undo the most recent non-undone review, restoring the card snapshot. Returns the card id.
pub fn undo_last_review(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    let tx = conn.unchecked_transaction()?;
    let log = tx
        .query_row(
            "SELECT id, card_id, state_before, due_before, stability_before, difficulty_before,
                    reps_before, lapses_before, last_review_before, elapsed_days_before,
                    scheduled_days_before, step_index_before
             FROM review_logs WHERE undone=0 ORDER BY id DESC LIMIT 1",
            [],
            |r| {
                Ok(UndoLog {
                    id: r.get(0)?,
                    card_id: r.get(1)?,
                    state_before: r.get(2)?,
                    due_before: r.get(3)?,
                    stability_before: r.get(4)?,
                    difficulty_before: r.get(5)?,
                    reps_before: r.get(6)?,
                    lapses_before: r.get(7)?,
                    last_review_before: r.get(8)?,
                    elapsed_days_before: r.get(9)?,
                    scheduled_days_before: r.get(10)?,
                    step_index_before: r.get(11)?,
                })
            },
        )
        .optional()?;
    let Some(log) = log else {
        return Ok(None);
    };
    tx.execute(
        "UPDATE cards SET state=?1, due=?2, stability=?3, difficulty=?4, reps=?5, lapses=?6,
                last_review=?7, elapsed_days=?8, scheduled_days=?9, step_index=?10 WHERE id=?11",
        params![
            log.state_before,
            log.due_before,
            log.stability_before,
            log.difficulty_before,
            log.reps_before,
            log.lapses_before,
            log.last_review_before,
            log.elapsed_days_before,
            log.scheduled_days_before,
            log.step_index_before,
            log.card_id
        ],
    )?;
    tx.execute("UPDATE review_logs SET undone=1 WHERE id=?1", params![log.id])?;
    tx.commit()?;
    Ok(Some(log.card_id))
}

pub fn has_undoable_review(conn: &Connection) -> rusqlite::Result<bool> {
    let exists: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM review_logs WHERE undone=0)",
        [],
        |r| r.get(0),
    )?;
    Ok(exists != 0)
}

// ---------------------------------------------------------------------------
// Statistics
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct DayStat {
    pub date: NaiveDate,
    pub total: i64,
    pub correct: i64,
}

#[derive(Clone, Debug, Default)]
pub struct GlobalStats {
    pub total_cards: i64,
    pub due_now: i64,
    pub new_available: i64,
    pub reviews_today: i64,
    pub reviews_30d: i64,
    pub correct_30d: i64,
    pub retention_30d: Option<f64>,
    pub days: Vec<DayStat>,
    pub per_deck: Vec<(Deck, DeckCounts)>,
}

pub fn global_stats(conn: &Connection, now: i64, today_start: i64) -> rusqlite::Result<GlobalStats> {
    let mut stats = GlobalStats::default();

    for deck in list_decks(conn)? {
        let counts = deck_counts(conn, &deck, now, today_start)?;
        stats.total_cards += counts.total;
        stats.due_now += counts.due_now();
        stats.new_available += counts.new_available;
        stats.per_deck.push((deck, counts));
    }

    stats.reviews_today = conn.query_row(
        "SELECT COUNT(*) FROM review_logs WHERE undone=0 AND reviewed_at>=?1",
        params![today_start],
        |r| r.get(0),
    )?;

    let since_30d = now - 30 * 86_400;
    let (total_30, correct_30): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN rating>=3 THEN 1 ELSE 0 END), 0)
         FROM review_logs WHERE undone=0 AND reviewed_at>=?1 AND reviewed_at<=?2",
        params![since_30d, now],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    stats.reviews_30d = total_30;
    stats.correct_30d = correct_30;
    stats.retention_30d = if total_30 > 0 {
        Some(correct_30 as f64 / total_30 as f64)
    } else {
        None
    };

    // Last 14 local days, oldest first.
    let today = local_date(now);
    let first_day = today - Duration::days(13);
    let start = local_midnight(first_day);
    let end = local_midnight(today + Duration::days(1));
    let mut stmt = conn.prepare(
        "SELECT reviewed_at, rating FROM review_logs WHERE undone=0 AND reviewed_at>=?1 AND reviewed_at<?2",
    )?;
    let rows: Vec<(i64, i64)> = stmt
        .query_map(params![start, end], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut days: Vec<DayStat> = (0..14)
        .map(|i| DayStat {
            date: first_day + Duration::days(i),
            total: 0,
            correct: 0,
        })
        .collect();
    for (ts, rating) in rows {
        let d = local_date(ts);
        let idx = (d - first_day).num_days();
        if (0..14).contains(&idx) {
            let slot = &mut days[idx as usize];
            slot.total += 1;
            if rating >= 3 {
                slot.correct += 1;
            }
        }
    }
    stats.days = days;
    Ok(stats)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        occlusion_template_key, parse_content, template_keys, validate_occlusion_fields,
        BasicFields, ImageQaFields, NoteContent, OcclusionFields, OcclusionMode, Shape, ShapeKind,
        ValidatedDeck,
    };

    fn deck_v(name: &str) -> ValidatedDeck {
        ValidatedDeck {
            name: name.to_string(),
            description: String::new(),
            desired_retention: 0.9,
            new_per_day: 20,
            max_reviews_per_day: 200,
            learning_steps: "1, 10".to_string(),
            relearning_steps: "10".to_string(),
        }
    }

    fn setup_deck(conn: &Connection) -> (i64, Deck, i64) {
        let now = 1_700_000_000;
        let id = create_deck(conn, &deck_v("Test"), now).unwrap();
        let deck = get_deck(conn, id).unwrap().unwrap();
        (id, deck, now)
    }

    fn add_basic(conn: &Connection, deck_id: i64, now: i64, front: &str) -> i64 {
        let f = BasicFields {
            front: front.into(),
            back: "back".into(),
        };
        let json = serde_json::to_string(&f).unwrap();
        let keys = template_keys(NoteType::Basic, &json).unwrap();
        create_note(conn, deck_id, NoteType::Basic, &json, "tag1", &keys, now).unwrap()
    }

    #[test]
    fn deck_and_note_crud_generates_cards() {
        let conn = init_memory_db();
        let (deck_id, deck, now) = setup_deck(&conn);
        assert_eq!(list_decks(&conn).unwrap().len(), 1);
        assert_eq!(deck.name, "Test");

        let rev = BasicFields {
            front: "F".into(),
            back: "B".into(),
        };
        let json = serde_json::to_string(&rev).unwrap();
        let keys = template_keys(NoteType::BasicReversed, &json).unwrap();
        assert_eq!(keys.len(), 2);
        let note_id = create_note(&conn, deck_id, NoteType::BasicReversed, &json, "tag1", &keys, now).unwrap();
        let cards: i64 = conn
            .query_row("SELECT COUNT(*) FROM cards WHERE note_id=?1", params![note_id], |r| r.get(0))
            .unwrap();
        assert_eq!(cards, 2);

        let counts = deck_counts(&conn, &deck, now, now - 10).unwrap();
        assert_eq!(counts.new_total, 2);
        assert_eq!(counts.new_available, 2);
        assert_eq!(counts.total, 2);

        let items = list_notes(&conn, deck_id, "").unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].card_count, 2);
        assert!(items[0].has_new);

        // Search finds tags and text, misses unrelated terms.
        assert_eq!(list_notes(&conn, deck_id, "tag1").unwrap().len(), 1);
        assert_eq!(list_notes(&conn, deck_id, "front").unwrap().len(), 0);
        assert_eq!(list_notes(&conn, deck_id, "zzz").unwrap().len(), 0);

        assert!(delete_note(&conn, note_id).unwrap());
        let counts = deck_counts(&conn, &deck, now, now - 10).unwrap();
        assert_eq!(counts.total, 0);
        assert!(delete_deck(&conn, deck_id).unwrap());
        assert!(get_deck(&conn, deck_id).unwrap().is_none());
    }

    #[test]
    fn edit_note_reconciles_cards_and_keeps_scheduling() {
        let conn = init_memory_db();
        let (deck_id, _deck, now) = setup_deck(&conn);
        let shape = |id: &str, x: f64| Shape {
            id: id.into(),
            kind: ShapeKind::Rect,
            x: Some(x),
            y: Some(0.1),
            w: Some(0.2),
            h: Some(0.2),
            points: None,
        };
        let mut f = OcclusionFields {
            image_id: "img".into(),
            mode: OcclusionMode::HideAllGuessOne,
            header: String::new(),
            extra: String::new(),
            shapes: vec![shape("a", 0.1), shape("b", 0.5)],
        };
        assert!(validate_occlusion_fields(&f).is_ok());
        let json = serde_json::to_string(&f).unwrap();
        let keys = template_keys(NoteType::ImageOcclusion, &json).unwrap();
        assert_eq!(keys, vec!["shape:a", "shape:b"]);
        let note_id =
            create_note(&conn, deck_id, NoteType::ImageOcclusion, &json, "", &keys, now).unwrap();

        // Review card shape:a so it has non-new scheduling state.
        let card_a: i64 = conn
            .query_row(
                "SELECT id FROM cards WHERE note_id=?1 AND template_key=?2",
                params![note_id, occlusion_template_key("a")],
                |r| r.get(0),
            )
            .unwrap();
        let answered = answer_card(&conn, card_a, Rating::Good, now).unwrap().unwrap();
        assert_eq!(answered.reps, 1);
        let due_before = answered.due;
        let stability_before = answered.stability;

        // Remove shape b, keep a (move it slightly) -> b's card goes away, a keeps state.
        f.shapes = vec![shape("a", 0.15)];
        let json = serde_json::to_string(&f).unwrap();
        let keys = template_keys(NoteType::ImageOcclusion, &json).unwrap();
        assert!(update_note(&conn, note_id, NoteType::ImageOcclusion, &json, "t", &keys, now + 5).unwrap());
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM cards WHERE note_id=?1", params![note_id], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
        let kept = get_card(&conn, card_a).unwrap().unwrap();
        assert_eq!(kept.state, CardState::Learning);
        assert_eq!(kept.due, due_before);
        assert_eq!(kept.stability, stability_before);
        // Kept card's review log must survive.
        let logs: i64 = conn
            .query_row("SELECT COUNT(*) FROM review_logs WHERE card_id=?1", params![card_a], |r| r.get(0))
            .unwrap();
        assert_eq!(logs, 1);

        // Add shape c -> new card, plus keep a.
        f.shapes.push(shape("c", 0.7));
        let json = serde_json::to_string(&f).unwrap();
        let keys = template_keys(NoteType::ImageOcclusion, &json).unwrap();
        update_note(&conn, note_id, NoteType::ImageOcclusion, &json, "", &keys, now + 10).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM cards WHERE note_id=?1", params![note_id], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);

        // Switch to reveal-all -> single fresh 'all' card.
        f.mode = OcclusionMode::HideAllRevealAll;
        let json = serde_json::to_string(&f).unwrap();
        let keys = template_keys(NoteType::ImageOcclusion, &json).unwrap();
        assert_eq!(keys, vec!["all"]);
        update_note(&conn, note_id, NoteType::ImageOcclusion, &json, "", &keys, now + 20).unwrap();
        let keys_in_db: Vec<String> = {
            let mut stmt = conn.prepare("SELECT template_key FROM cards WHERE note_id=?1").unwrap();
            let v = stmt
                .query_map(params![note_id], |r| r.get(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<String>>>()
                .unwrap();
            v
        };
        assert_eq!(keys_in_db, vec!["all"]);
    }

    #[test]
    fn queue_respects_learning_and_daily_new_limit_and_undo() {
        let conn = init_memory_db();
        let (deck_id, _deck, now) = setup_deck(&conn);
        let today_start = now; // treat now as start of day
        for i in 0..3 {
            add_basic(&conn, deck_id, now + i, &format!("front {i}"));
        }
        // Limit new cards to 1 per day.
        let mut v = deck_v("Test");
        v.new_per_day = 1;
        update_deck(&conn, deck_id, &v, now).unwrap();
        let deck = get_deck(&conn, deck_id).unwrap().unwrap();

        let first = pick_next_card(&conn, &deck, now, today_start).unwrap().unwrap();
        assert_eq!(first.state, CardState::New);
        let after = answer_card(&conn, first.id, Rating::Good, now).unwrap().unwrap();
        assert_eq!(after.state, CardState::Learning);
        assert_eq!(after.due, now + 600);

        let counts = deck_counts(&conn, &deck, now, today_start).unwrap();
        assert_eq!(counts.new_introduced_today, 1);
        assert_eq!(counts.new_available, 0);
        assert_eq!(counts.learning_due, 0); // due in 10 minutes

        // No new card can start today, and the learning card is not due yet.
        assert!(pick_next_card(&conn, &deck, now, today_start).unwrap().is_none());

        // At due time, the learning card is picked and graduated.
        let later = now + 600;
        let learning = pick_next_card(&conn, &deck, later, today_start).unwrap().unwrap();
        assert_eq!(learning.id, first.id);
        let graduated = answer_card(&conn, learning.id, Rating::Good, later).unwrap().unwrap();
        assert_eq!(graduated.state, CardState::Review);
        assert!(graduated.scheduled_days >= 1);

        // Undo twice: first the graduation, then the initial Good.
        let undone = undo_last_review(&conn).unwrap().unwrap();
        assert_eq!(undone, first.id);
        let restored = get_card(&conn, first.id).unwrap().unwrap();
        assert_eq!(restored.state, CardState::Learning);
        assert_eq!(restored.reps, 1);
        assert_eq!(restored.due, now + 600);

        let undone = undo_last_review(&conn).unwrap().unwrap();
        assert_eq!(undone, first.id);
        let restored = get_card(&conn, first.id).unwrap().unwrap();
        assert_eq!(restored.state, CardState::New);
        assert_eq!(restored.reps, 0);
        assert!(restored.last_review.is_none());
        assert_eq!(restored.due, now); // original due timestamp

        let counts = deck_counts(&conn, &deck, now, today_start).unwrap();
        assert_eq!(counts.new_introduced_today, 0);
        assert_eq!(counts.new_available, 1);
        assert!(undo_last_review(&conn).unwrap().is_none());
        assert!(!has_undoable_review(&conn).unwrap());
    }

    #[test]
    fn review_limit_blocks_review_cards_only() {
        let conn = init_memory_db();
        let (deck_id, _deck, now) = setup_deck(&conn);
        let note_id = add_basic(&conn, deck_id, now, "f");
        let card_id: i64 = conn
            .query_row("SELECT id FROM cards WHERE note_id=?1", params![note_id], |r| r.get(0))
            .unwrap();
        // Make card a due review card.
        conn.execute(
            "UPDATE cards SET state=2, due=?1, stability=5, difficulty=5, reps=4, last_review=?2 WHERE id=?3",
            params![now - 10, now - 10 * 86_400, card_id],
        )
        .unwrap();
        let mut v = deck_v("Test");
        v.new_per_day = 5;
        v.max_reviews_per_day = 1;
        update_deck(&conn, deck_id, &v, now).unwrap();
        let deck = get_deck(&conn, deck_id).unwrap().unwrap();

        let counts = deck_counts(&conn, &deck, now, now).unwrap();
        assert_eq!(counts.review_due, 1);
        let picked = pick_next_card(&conn, &deck, now, now).unwrap().unwrap();
        assert_eq!(picked.id, card_id);
        let after = answer_card(&conn, card_id, Rating::Good, now).unwrap().unwrap();
        assert_eq!(after.state, CardState::Review);

        let fresh_deck = get_deck(&conn, deck_id).unwrap().unwrap();
        let counts = deck_counts(&conn, &fresh_deck, now, now).unwrap();
        assert_eq!(counts.reviews_done_today, 1);
        assert_eq!(counts.review_due, 0);
        assert_eq!(counts.review_due_raw, 0); // card rescheduled into the future
        // We only have this review card; nothing to pick now.
        assert!(pick_next_card(&conn, &fresh_deck, now, now).unwrap().is_none());

        // Even if another review card were due, the daily cap would hide it.
        conn.execute("UPDATE cards SET due=?1 WHERE id=?2", params![now - 1, card_id]).unwrap();
        let counts = deck_counts(&conn, &fresh_deck, now, now).unwrap();
        assert_eq!(counts.review_due_raw, 1);
        assert_eq!(counts.review_due, 0);
    }

    #[test]
    fn review_again_creates_lapse_and_relearning() {
        let conn = init_memory_db();
        let (deck_id, _deck, now) = setup_deck(&conn);
        let note_id = add_basic(&conn, deck_id, now, "f");
        let card_id: i64 = conn
            .query_row("SELECT id FROM cards WHERE note_id=?1", params![note_id], |r| r.get(0))
            .unwrap();
        conn.execute(
            "UPDATE cards SET state=2, due=?1, stability=5, difficulty=5, reps=4, last_review=?2 WHERE id=?3",
            params![now - 10, now - 5 * 86_400, card_id],
        )
        .unwrap();
        let failed = answer_card(&conn, card_id, Rating::Again, now).unwrap().unwrap();
        assert_eq!(failed.state, CardState::Relearning);
        assert_eq!(failed.lapses, 1);
        assert_eq!(failed.due, now + 600);
        assert_eq!(failed.reps, 5);
        let rating: i64 = conn
            .query_row("SELECT rating FROM review_logs WHERE card_id=?1", params![card_id], |r| r.get(0))
            .unwrap();
        assert_eq!(rating, 1);
    }

    #[test]
    fn stats_count_days_and_retention() {
        let conn = init_memory_db();
        let (deck_id, _deck, now) = setup_deck(&conn);
        let note_id = add_basic(&conn, deck_id, now, "f");
        let card_id: i64 = conn
            .query_row("SELECT id FROM cards WHERE note_id=?1", params![note_id], |r| r.get(0))
            .unwrap();
        answer_card(&conn, card_id, Rating::Good, now).unwrap();
        let stats = global_stats(&conn, now, now).unwrap();
        assert_eq!(stats.total_cards, 1);
        assert_eq!(stats.reviews_today, 1);
        assert_eq!(stats.reviews_30d, 1);
        assert_eq!(stats.retention_30d, Some(1.0));
        assert_eq!(stats.days.len(), 14);
        assert_eq!(stats.days.last().unwrap().total, 1);
        assert_eq!(stats.days.last().unwrap().correct, 1);
        assert_eq!(stats.per_deck.len(), 1);

        // Undo removes it from statistics.
        undo_last_review(&conn).unwrap();
        let stats = global_stats(&conn, now, now).unwrap();
        assert_eq!(stats.reviews_today, 0);
        assert_eq!(stats.retention_30d, None);
        assert_eq!(stats.days.last().unwrap().total, 0);
    }

    #[test]
    fn image_qa_content_roundtrips() {
        let f = ImageQaFields {
            question: "Q".into(),
            question_image: Some("m1".into()),
            answer: "A".into(),
            answer_image: None,
        };
        let json = serde_json::to_string(&f).unwrap();
        let parsed = parse_content(NoteType::ImageQa, &json).unwrap();
        match parsed {
            NoteContent::ImageQa(v) => {
                assert_eq!(v.question_image.as_deref(), Some("m1"));
                assert!(v.answer_image.is_none());
            }
            _ => panic!("wrong content"),
        }
    }

    #[test]
    fn ordered_note_and_card_queries_for_viewer_and_export() {
        let conn = init_memory_db();
        let (deck_id, _deck, now) = setup_deck(&conn);
        let first = add_basic(&conn, deck_id, now, "first");
        let second = add_basic(&conn, deck_id, now + 5, "second");

        // Viewer order matches the deck detail list: most recently updated first.
        assert_eq!(list_note_ids(&conn, deck_id).unwrap(), vec![second, first]);

        // Export order is stable (oldest first) and includes every note.
        let all = list_all_notes(&conn, deck_id).unwrap();
        assert_eq!(all.iter().map(|n| n.id).collect::<Vec<_>>(), vec![first, second]);

        let cards = list_cards_for_deck(&conn, deck_id).unwrap();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].note_id, first);
        assert_eq!(cards[1].note_id, second);
        assert_eq!(list_cards_for_note(&conn, first).unwrap().len(), 1);
    }
}
