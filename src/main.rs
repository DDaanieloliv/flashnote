mod db;
mod fsrs;
mod handlers;
mod i18n;
mod import;
mod media_render;
mod models;
mod storage;
mod views;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post};
use axum::Router;
use parking_lot::Mutex;
use tower_http::services::ServeDir;

use crate::handlers::AppState;
use crate::storage::{S3Client, S3Config, Storage, StorageError};

#[tokio::main]
async fn main() {
    let data_dir = std::env::var("FLASHNOTE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| storage::default_data_dir());
    let media_dir = data_dir.join("media");
    if let Err(e) = std::fs::create_dir_all(&media_dir) {
        eprintln!(
            "Could not create data directory {}: {e}",
            media_dir.display()
        );
        std::process::exit(1);
    }
    let db_path = data_dir.join("flashnote.db");
    let conn = match db::init_db(&db_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Could not open database {}: {e}", db_path.display());
            std::process::exit(1);
        }
    };

    let backup_dir = std::env::var("FLASHNOTE_BACKUP_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| data_dir.join("backups"));
    if let Err(e) = std::fs::create_dir_all(&backup_dir) {
        eprintln!(
            "Could not create backup directory {}: {e}",
            backup_dir.display()
        );
        std::process::exit(1);
    }
    let interval_hours = std::env::var("FLASHNOTE_BACKUP_INTERVAL_HOURS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(24);
    let interval_secs = interval_hours.saturating_mul(3600);
    let s3 = match S3Config::from_env() {
        Ok(Some(config)) => match S3Client::new(config) {
            Ok(client) => Some(client),
            Err(e) => {
                eprintln!("[flashnote] cloud sync disabled: {e}");
                None
            }
        },
        Ok(None) => None,
        Err(e) => {
            eprintln!("[flashnote] cloud sync disabled: {e}");
            None
        }
    };
    let storage = Arc::new(Storage::new(
        data_dir.clone(),
        db_path,
        media_dir.clone(),
        backup_dir.clone(),
        interval_secs,
        s3,
    ));

    let state = AppState {
        db: Arc::new(Mutex::new(conn)),
        media_dir: Arc::new(media_dir.clone()),
        storage: storage.clone(),
    };

    if interval_secs > 0 {
        spawn_backup_scheduler(state.clone());
    }

    let app = Router::new()
        .route("/", get(|| async { axum::response::Redirect::to("/decks") }))
        .route(
            "/decks",
            get(handlers::decks_page).post(handlers::create_deck),
        )
        .route("/decks/{id}", get(handlers::deck_detail))
        .route("/decks/{id}/edit", post(handlers::update_deck))
        .route("/decks/{id}/notes", get(handlers::deck_notes))
        .route("/decks/{id}/download", get(handlers::download_deck))
        .route("/decks/{id}/delete", post(handlers::delete_deck))
        .route("/decks/{id}/review", get(handlers::review_start))
        .route(
            "/decks/{id}/notes/new",
            get(handlers::new_note_page).post(handlers::create_note),
        )
        .route(
            "/notes/{id}/edit",
            get(handlers::edit_note_page).post(handlers::update_note),
        )
        .route("/notes/{id}/delete", post(handlers::delete_note))
        .route("/notes/{id}/image", get(handlers::download_note_image))
        .route("/review/undo", post(handlers::undo_review))
        .route("/review/{id}", get(handlers::review_card))
        .route("/review/{id}/answer", post(handlers::answer_card))
        .route("/stats", get(handlers::stats_page))
        .route(
            "/import",
            get(handlers::import_page)
                .post(handlers::import_submit)
                .layer(DefaultBodyLimit::max(import::MAX_IMPORT_UPLOAD_BYTES + 1024 * 1024)),
        )
        .route(
            "/decks/import",
            post(handlers::import_submit)
                .layer(DefaultBodyLimit::max(import::MAX_IMPORT_UPLOAD_BYTES + 1024 * 1024)),
        )
        .route("/storage", get(handlers::storage_page))
        .route("/storage/backup", post(handlers::create_backup))
        .route(
            "/storage/restore",
            post(handlers::restore_backup).layer(DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
        .route("/storage/download/{filename}", get(handlers::download_backup))
        .route(
            "/storage/restore/{filename}",
            post(handlers::restore_local_backup),
        )
        .route("/storage/delete/{filename}", post(handlers::delete_backup))
        .route("/storage/cloud/sync", post(handlers::cloud_sync))
        .route("/storage/cloud/pull", post(handlers::cloud_pull))
        .route("/api/media", post(handlers::upload_media))
        .route("/lang/{code}", get(handlers::switch_lang))
        .route("/static/app.css", get(handlers::app_css))
        .route("/static/app.js", get(handlers::app_js))
        .route("/static/occlusion-editor.js", get(handlers::occlusion_js))
        .nest_service("/media", ServeDir::new(media_dir))
        .fallback(handlers::not_found)
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(state);

    let host = std::env::var("FLASHNOTE_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = std::env::var("FLASHNOTE_PORT")
        .ok()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(3000);
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 3000)));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Could not bind {addr}: {e}");
            std::process::exit(1);
        }
    };
    println!("FlashNote is running at http://{addr}");
    println!("Data directory: {}", data_dir.display());
    println!("Backup directory: {}", backup_dir.display());
    if interval_secs == 0 {
        println!("Scheduled backups: disabled");
    } else {
        println!(
            "Scheduled backups: every {} hour(s)",
            interval_secs / 3600
        );
    }
    if storage.s3.is_some() {
        println!("Cloud sync: enabled");
    } else {
        println!("Cloud sync: disabled");
    }

    let shutdown = async {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        #[cfg(unix)]
        let terminate = async {
            if let Ok(mut sig) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                sig.recv().await;
            }
        };
        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();
        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
        }
    };

    if let Err(e) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
    {
        eprintln!("Server error: {e}");
        let _ = Body::empty();
        std::process::exit(1);
    }
}

/// Create scheduled snapshots (and upload them when cloud sync is configured).
/// The loop checks hourly but only writes a new archive when the configured
/// interval has elapsed, so restarts do not produce duplicate backups.
fn spawn_backup_scheduler(state: AppState) {
    tokio::spawn(async move {
        let check_secs = state.storage.interval_secs.min(3600).max(60);
        let mut ticker = tokio::time::interval(Duration::from_secs(check_secs));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let storage = state.storage.clone();
            let due = match storage.backup_due() {
                Ok(due) => due,
                Err(e) => {
                    eprintln!("[flashnote] scheduled backup check failed: {e}");
                    continue;
                }
            };
            if !due {
                continue;
            }
            let db = state.db.clone();
            let result = tokio::task::spawn_blocking(
                move || -> std::result::Result<(String, Option<String>), StorageError> {
                    let guard = db.lock();
                    let info = storage.create_backup(&guard)?;
                    let mut cloud_error = None;
                    if storage.s3.is_some() {
                        if let Err(e) = storage.upload_backup(&info) {
                            cloud_error = Some(e.to_string());
                        }
                    }
                    Ok((info.filename, cloud_error))
                },
            )
            .await;
            match result {
                Ok(Ok((filename, None))) => {
                    println!("[flashnote] scheduled backup created: {filename}");
                }
                Ok(Ok((filename, Some(error)))) => {
                    eprintln!(
                        "[flashnote] scheduled backup {filename} created, cloud upload failed: {error}"
                    );
                }
                Ok(Err(e)) => eprintln!("[flashnote] scheduled backup failed: {e}"),
                Err(e) => eprintln!("[flashnote] scheduled backup task failed: {e}"),
            }
        }
    });
}
