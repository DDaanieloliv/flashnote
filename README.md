# FlashNote

A self-hosted, Anki-style flashcard app for the web, written in Rust. It combines plain text cards, Image Q&A and an image-occlusion editor with FSRS-6 scheduling, undo, statistics and a bilingual English / Português (Brasil) interface.

FlashNote is designed as a small single-user collection: no login, no external services, one SQLite database, a local media folder, and durable ZIP/S3 backups.

## Quick start

Requires a recent stable Rust toolchain (edition 2021).

```bash
cargo run
# open http://127.0.0.1:3000
```

For a smaller/faster development binary, use `cargo run --release`. Run the tests with:

```bash
cargo test
```

## Persistence and backups

FlashNote keeps live data in an external data directory (not inside the source tree):

- **Live database:** `<data_dir>/flashnote.db` (SQLite)
- **Live media:** `<data_dir>/media/` (uploaded images)
- **Local backup archives:** `<backup_dir>/` (defaults to `<data_dir>/backups/`)

The default data directory is external/XDG-aware:

- Linux: `$XDG_DATA_HOME/flashnote` or `~/.local/share/flashnote`
- macOS: `~/Library/Application Support/flashnote`
- Windows: `%APPDATA%\flashnote`

You can point FlashNote at any external folder with `FLASHNOTE_DATA_DIR`.

### ZIP archive format (SHA-256 verified)

Manual and scheduled backups create a `.zip` archive with:

- `manifest.json` (format `flashnote-backup` v1, creation time, file list)
- `flashnote.db`
- `media/<file>` for each uploaded image (only when media exists)

Every file in the manifest includes a SHA-256 checksum. A sidecar file `<archive>.zip.sha256` is also written next to the archive. Restore is only performed after the archive is fully extracted and every SHA-256 checksum is verified. Before a restore is applied, FlashNote creates a safety backup of the current live data.

### Scheduled snapshots

The built-in backup scheduler creates snapshots automatically:

- runs on startup if no backup exists yet
- then runs every `FLASHNOTE_BACKUP_INTERVAL_HOURS` hours (default: 24)
- set `FLASHNOTE_BACKUP_INTERVAL_HOURS=0` to disable scheduled snapshots (manual backups still work)

### Cloud sync (optional, S3-compatible)

Cloud sync is optional and uses an S3-compatible bucket (AWS S3, MinIO, etc.). Configure it with environment variables; when configured, the Storage page can upload the latest local archive and pull the latest remote archive.

Cloud uploads include both the `.zip` archive and its `.sha256` sidecar object. Cloud pulls download the archive, verify the SHA-256 checksum, store the verified archive locally, and then restore it.

## Configuration

| Variable | Default | Purpose |
| --- | --- | --- |
| `FLASHNOTE_DATA_DIR` | XDG data dir / platform app-data dir | External directory for live `flashnote.db` and `media/` |
| `FLASHNOTE_BACKUP_DIR` | `<FLASHNOTE_DATA_DIR>/backups` | Directory for local ZIP backup archives |
| `FLASHNOTE_BACKUP_INTERVAL_HOURS` | `24` | Scheduled snapshot interval; `0` disables scheduled snapshots |
| `FLASHNOTE_HOST` | `127.0.0.1` | Address to bind |
| `FLASHNOTE_PORT` | `3000` | Port to listen on |
| `FLASHNOTE_S3_BUCKET` | _(unset)_ | S3 bucket name (enables cloud sync when credentials are also set) |
| `FLASHNOTE_S3_ACCESS_KEY` | _(unset)_ | S3 access key |
| `FLASHNOTE_S3_SECRET_KEY` | _(unset)_ | S3 secret key |
| `FLASHNOTE_S3_REGION` | `us-east-1` | S3 signing region |
| `FLASHNOTE_S3_ENDPOINT` | AWS endpoint for region | Custom S3-compatible endpoint (e.g. MinIO) |
| `FLASHNOTE_S3_PREFIX` | `flashnote/` | Object key prefix for archives |
| `FLASHNOTE_S3_PATH_STYLE` | `true` | Use path-style S3 URLs (`true` recommended for MinIO) |
| `FLASHNOTE_S3_SESSION_TOKEN` | _(unset)_ | Optional session token |

Example:

```bash
FLASHNOTE_DATA_DIR="$HOME/.local/share/flashnote" \
FLASHNOTE_BACKUP_DIR="$HOME/.local/share/flashnote/backups" \
FLASHNOTE_BACKUP_INTERVAL_HOURS=24 \
FLASHNOTE_HOST=127.0.0.1 FLASHNOTE_PORT=3000 \
cargo run --release
```

S3-compatible example (MinIO):

```bash
FLASHNOTE_S3_BUCKET=flashnote \
FLASHNOTE_S3_ACCESS_KEY=minioadmin \
FLASHNOTE_S3_SECRET_KEY=minioadmin \
FLASHNOTE_S3_REGION=us-east-1 \
FLASHNOTE_S3_ENDPOINT=http://127.0.0.1:9000 \
FLASHNOTE_S3_PATH_STYLE=true \
cargo run --release
```

The server binds to localhost by default and has no authentication. If you expose it to a network, put it behind a reverse proxy or tunnel that you trust.

## Features

### Decks and notes

- Create, edit and delete decks. Each deck has its own settings:
  - desired retention (0.70–0.99, default 0.90)
  - new cards per day (default 20)
  - maximum reviews per day (default 200)
  - learning steps and relearning steps in minutes (defaults `1, 10` and `10`)
- Browse notes in a deck, search by card text or tag, edit, or delete them.
- Open **View notes** to step through every note in the deck one by one (with `←` / `→` keys), see its full content, edit it, and download the image used by the note. Image occlusion notes offer both the original image and a rendered copy with the occlusion masks applied.
- Download a deck on demand from its detail page (a discreet link below the deck statistics) as a self-contained ZIP with `README.md`, `deck.json`, one Markdown file per note under `notes/`, all card scheduling data in `cards.csv`, and the used images in a separate `images/` folder.
- Tags are comma/space separated and shown as `#tag` chips.
- Deleting a note removes its cards and review history; deleting a deck removes its notes and cards.

### Importing and merging

Open **Import** from the deck list (or **Import / merge** on a deck page) to bring existing material into FlashNote. The destination can be a new deck (with an optional name override) or an existing deck for merging.

Supported inputs:

- **FlashNote deck ZIP** (`deck.json` v1): restores deck settings, Basic / Basic reversed / Image Q&A / Image occlusion notes, tags, images and card scheduling. Merging into an existing deck keeps its settings and skips notes with identical type, fields and tags.
- **Anki package** (`.apkg` / `.colpkg`, including zstd-compressed `collection.anki21b` databases and media maps): imports Basic, Basic reversed, Cloze (split into one Basic note per cloze number) and image-bearing Basic cards (converted to Image Q&A). Scheduling state, due dates, reps/lapses and review history approximations are mapped into FSRS fields. Anki Image Occlusion note types are rejected as unsupported rather than imported partially.
- **CSV / TSV** (`.csv`, `.tsv` or delimiter-detected text): quoted fields, embedded newlines, comma / semicolon / tab / pipe delimiters, optional header row (`front`/`back`, `question`/`answer`, `type`, `tags` and Portuguese equivalents), and Anki-style `#separator`, `#columns`, `#html`, `#tags column` and `#notetype column` directives.
- **Markdown** (`.md` / `.markdown` or recognized text): `## Front` / `## Back` or `## Question` / `## Answer` sections separated by `---`, `Front:` / `Back:` / `Q:` / `A:` blocks, and simple two-block fallbacks. Metadata such as `Type` and `Tags` is honored.

Import safety and limits:

- Uploads are capped at **128 MB**; text imports at 32 MB; archives are capped at 10,000 entries and 512 MB total uncompressed data.
- ZIP entries are never extracted by path; traversal names, backslashes and absolute paths are rejected. Parsed collection SQLite databases are opened from a temporary copy in read-only, query-only mode.
- Images are validated by content (PNG/JPEG/WebP/GIF, dimensions 1–30,000, max 15 MB each) and stored under server-generated UUID filenames. Identical existing images can be reused during merge.
- Imports are atomic: all media writes and database rows happen in one transaction, with newly written files removed on failure. Duplicate imports can be repeated safely in merge mode.

### Note types

| Type | Fields | Cards generated |
| --- | --- | --- |
| **Text – Basic** | front, back | 1 (`fwd`) |
| **Text – Basic (and reversed)** | front, back | 2 (`fwd`, `rev`) |
| **Image Q&A** | question, optional question image, answer, optional answer image | 1 (`fwd`) |
| **Image Occlusion** | image, occlusion shapes, review mode, optional header/extra | one per shape (or one card in reveal-all mode) |

Images are uploaded from the note editor (or dropped onto the editor) and stored under `<data_dir>/media/`. PNG, JPEG, WebP and GIF are accepted up to 15 MB per image; files are serviced from `/media/...`.

### Image occlusion editor

The occlusion editor is a small vanilla JavaScript + SVG canvas with no build step:

- Upload or replace the base image.
- Draw **rectangles**, **ellipses**, and **polygons** (click points, click the first point / double-click / press `Enter` to close; `Esc` cancels).
- Select, drag-move, delete, clear, and undo edits (`Ctrl/Cmd+Z`). `Delete`/`Backspace` removes the selected shape or the last polygon point.
- Preview, then edit existing notes; shapes are kept in normalized image coordinates so they scale with the displayed image.

Three review modes control how shapes become cards:

| Mode | Cards | Behaviour |
| --- | --- | --- |
| **Hide all, guess one** | one card per shape | All shapes are masked; one shape is highlighted per card and you recall what it hides. |
| **Hide one, guess one** | one card per shape | Each card masks only one shape; the rest of the image remains visible as context. |
| **Hide all, reveal all** | one card total | Every shape is masked at once and all are revealed together on the answer side. |

Saving an edited note reconciles generated cards by template key, so existing scheduling and review history are preserved where possible. Adding a shape creates a card for it; removing one deletes its card.

### Reviewing

- Study a deck from its **Study now** button. Cards are chosen from due learning/relearning cards, due review cards, then new cards, respecting the deck's daily limits.
- Reveal the answer with the button or `Space` / `Enter`, then rate **Again**, **Hard**, **Good**, or **Easy**. Each button previews the resulting delay/interval.
- Keyboard shortcuts: `Space` / `Enter` reveal, `1`–`4` rate Again/Hard/Good/Easy, `U` undo the last review (works on either side of the card).
- In learning/relearning, steps come from the deck settings. Once graduated, intervals are derived from FSRS-6 memory state and the deck's desired retention.
- The last review can be undone from the review page or the session-done page. Undo restores the card's previous scheduling state and marks the review log entry as undone so it is excluded from statistics and daily limits.

### Storage page

The `/storage` page provides the persistence UI:

- shows live data/media/backup locations and cloud configuration state
- creates a manual ZIP backup
- downloads, restores, or deletes local backup archives
- uploads the latest local backup to S3-compatible cloud storage
- pulls and restores the latest cloud backup (SHA-256 verified before restore)

### Statistics

The `/stats` page shows:

- total cards, including due/now counts and available new cards today
- reviews completed today
- retention over the last 30 days (or “insufficient data” when empty)
- a 14-day bar chart of successful (Hard/Good/Easy) vs. Again reviews
- a per-deck summary table with study links

### Languages

The UI defaults from the browser `Accept-Language` header and can be switched between **English** and **Português (Brasil)** from the header. The choice is stored in a `lang` cookie. New-card content and tags stay exactly as entered. Language switches preserve the current page where possible.

## UI design and where UI functionality lives

The UI uses a monochrome open-book/typewriter visual direction:

- palette: `#1f1f1f`, `#4d4d4d`, `#8a8a8a`, `#c7c7c7`, `#ececec` (with light/dark grayscale variants)
- open-book composition: every screen is a two-page spread (`BookSpread` in `src/views.rs`) with verso/recto leaves, a shaded center gutter/spine, Internet Archive BookReader-style leaf edges (vertical fore-edges tiled with the same 3px stacked-page stripe texture, their width proportional to the number of pages still unturned on that side), running heads (verso `FlashNote`, recto chapter), typed folio numbers and CSS-counter chapter numbers in the top nav; on narrow screens the leaves stack into successive pages
- turning leaves: hovering an edge reveals a scrub hairline and a `Page N` label, and clicking anywhere along it jumps directly to the leaf under the cursor (deck-scoped leaves are skipped when no deck is open); any jump — including nav options such as Decks → Statistics — plays BookReader's 2-up leaf flip around the center gutter (outgoing leaf `0→±180°`, incoming leaf `∓180°→0°`), while the leaf edges remain stationary; duration is `400ms + leaves skipped` and `prefers-reduced-motion` is respected
- typed brand: `FlashNote` is rendered in a monospace wordmark with a blinking caret (`_`) in the top bar and in the verso running head; page titles, labels, folios and card text stay monospace/typewritten
- notebook inputs: text inputs/textareas use ruled-paper styling (line rules and margin rule) to feel like writing on lined paper; pages themselves carry faint horizontal rules
- spread mapping: decks index | new deck, deck settings | notes, review question | answer/reveal & rating, stats cards | chart & per-deck ledger, storage overview/cloud | archives, note front | back (with `form="note-form"` associating split fields); the image occlusion editor sits on a fold-out plate below the spread
- distraction-free surfaces: flat grayscale panels, minimal shadows, grayscale review rating buttons

UI responsibilities are split by file:

| File | UI responsibility |
| --- | --- |
| `src/views.rs` | Server-rendered HTML structure for every page (Maud templates): `BookSpread` verso/recto composition, ordered leaf slots and BookReader-style edge strips, running heads/folios, top bar/brand markup, deck/note/review/stats/storage/import pages, forms, tables, SVG occlusion rendering in review cards. |
| `static/app.css` | Visual design and layout: palette/tokens, typography, open-book spread (gutter, striped leaf edges, hover hairline/label, running heads, folios, fold-out plate, responsive stacking, leaf-flip stage), notebook ruled inputs, typed brand/caret animation, review/stats/storage styling, light/dark theme behavior. |
| `static/app.js` | Progressive UI behavior: review keyboard shortcuts, confirm dialogs, submit locking, image upload/drag-drop widgets, BookReader-style edge scrubbing and 2-up page-turn animation, small form UX. |
| `static/occlusion-editor.js` | Interactive occlusion editor UI: SVG canvas drawing (rect/ellipse/polygon), selection/drag/delete/undo, preview rendering, shape serialization for note forms. |
| `src/handlers.rs` | UI-facing request handling: renders pages, validates form input, sets flash messages/redirects, serves embedded static assets/media, handles note image downloads, deck export/import and storage/backup/cloud actions. |
| `src/i18n.rs` | UI text/localization (EN/PT-BR labels, messages, errors, flash strings). |

Static CSS/JS are embedded into the binary at compile time via `include_str!`; rebuild (`cargo build` / `cargo run`) after editing files in `static/`.

## Scheduling

`src/fsrs.rs` implements the FSRS-6 memory model directly in Rust: the 21 default FSRS-6 weights, initial stability/difficulty, success/failure stability updates, difficulty updates with mean reversion, short-term (same-day) stability, the power forgetting curve, and desired-retention interval calculation. Learning and relearning steps wrap around that model in an Anki-like way, including short-term updates for same-day reviews and lapse/relearning behaviour.

The scheduling tests include a check against the reference FSRS-6 memory-state vector and cover learning steps, lapses, desired retention, and interval ordering.

## Project layout

```text
src/
  main.rs       Axum router, data/backup dir setup, backup scheduler, server bootstrap
  handlers.rs   HTTP handlers, form validation, media upload, storage/backup/cloud actions, JSON API
  views.rs      Maud server-rendered templates and SVG views
  models.rs     note types, occlusion shape validation, template keys
  db.rs         SQLite schema, queries, scheduling queue, stats
  fsrs.rs       FSRS-6 memory model + scheduler tests
  storage.rs    External data paths, ZIP backup/restore, on-demand deck export, SHA-256 verification, S3-compatible sync
  import.rs     Safe importers for FlashNote decks, Anki packages, CSV/TSV and Markdown (validation, media reuse, transactions)
  media_render.rs  Rasterizes occlusion shapes onto images for downloads
  i18n.rs       EN / PT-BR strings and helpers
static/
  app.css                 Full responsive light/dark stylesheet (open-book typed monochrome theme)
  app.js                  Progressive enhancements, image widgets, review keys, upload helpers
  occlusion-editor.js     SVG occlusion editor
```

## HTTP overview

| Route | Purpose |
| --- | --- |
| `GET /` | Redirect to `/decks` |
| `GET/POST /decks` | Deck list / create deck |
| `GET /decks/{id}` | Deck detail, notes, search, settings form |
| `POST /decks/{id}/edit` | Update deck settings |
| `POST /decks/{id}/delete` | Delete deck |
| `GET /decks/{id}/review` | Start review or show session-done page |
| `GET /decks/{id}/notes` | Note viewer (`?note={id}` selects the current note) |
| `GET /decks/{id}/download` | Build and download a deck ZIP on demand |
| `GET/POST /decks/{id}/notes/new` | Choose note type / create note |
| `GET/POST /notes/{id}/edit` | Edit note |
| `POST /notes/{id}/delete` | Delete note |
| `GET /notes/{id}/image` | Download a note image (`?slot=question\|answer` for Image Q&A; `?occluded=1` renders occlusion masks) |
| `GET /review/{id}` | Show question (`?show=1` for answer) |
| `POST /review/{id}/answer` | Submit rating (`rating=1..4`) |
| `POST /review/undo` | Undo last review |
| `GET /stats` | Statistics |
| `GET/POST /import` | Import page / upload a FlashNote deck, Anki package, CSV/TSV or Markdown file (`multipart/form-data` fields `file`, optional `name`, `deck_id`) |
| `POST /decks/import` | Alias for import upload |
| `GET /storage` | Storage/backups/cloud sync page |
| `POST /storage/backup` | Create manual ZIP backup |
| `POST /storage/restore` | Restore uploaded ZIP backup |
| `POST /storage/restore/{filename}` | Restore a local backup archive |
| `GET /storage/download/{filename}` | Download a local backup archive |
| `POST /storage/delete/{filename}` | Delete a local backup archive |
| `POST /storage/cloud/sync` | Upload latest local backup to configured S3 bucket |
| `POST /storage/cloud/pull` | Pull and restore latest cloud backup |
| `GET /lang/{code}?next=...` | Switch UI language |
| `POST /api/media` | Upload image (`multipart/form-data`, field `file`); returns JSON `{id,url,width,height}` |
| `GET /media/...` | Serve uploaded images |
| `GET /static/...` | Embedded CSS/JS |

Forms use POST-redirect-GET with `?flash=...` feedback messages. The media API returns JSON errors (localized according to the current language) with HTTP 400, 413 or 415 responses for invalid uploads.

## Notes / limitations

- Single shared collection with no user accounts or authentication by design.
- SQLite uses a single connection guarded by a mutex; this is appropriate for a personal, low-concurrency use.
- Dates for day boundaries use the server's local timezone.
- Cloud sync targets S3-compatible object storage; the built-in client signs requests (SigV4) and verifies archive SHA-256 before restore.
- Anki import approximates scheduling (including due-date mapping and factor-to-difficulty); Anki note types other than Basic, Basic reversed, Cloze and basic image-bearing models (notably Image Occlusion) are not imported.
- `cargo test` runs unit tests for FSRS, validation, i18n coverage, database flows, importers (FlashNote deck/merge, CSV, Markdown, Anki, limits and rollback), and storage/backup/S3 round-trip behavior (including tampered-archive rejection).
