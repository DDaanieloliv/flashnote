//! Collection snapshots, portable ZIP archives, integrity checks and optional S3 sync.
//!
//! The live collection still uses SQLite + the media directory. This module adds the
//! durable storage layer around it:
//!
//! * `create_backup` takes a consistent SQLite snapshot with `VACUUM`/backup API,
//!   collects media, writes a ZIP with a SHA-256 manifest and a sidecar checksum.
//! * `restore_archive` verifies every hash before replacing the live database/media.
//! * `S3Client` uploads/downloads those archives to an S3-compatible bucket.
//!
//! Scheduled backups are driven from `main.rs`; the UI lives in `views.rs` and
//! `handlers.rs`.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{Local, Utc};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, MAIN_DB};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::Builder as TempBuilder;
use url::Url;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const FORMAT: &str = "flashnote-backup";
const FORMAT_VERSION: u32 = 1;
const MANIFEST_NAME: &str = "manifest.json";
const DB_NAME: &str = "flashnote.db";
const MEDIA_PREFIX: &str = "media/";
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug)]
pub struct StorageError(pub String);

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StorageError {}

impl From<std::io::Error> for StorageError {
    fn from(value: std::io::Error) -> Self {
        Self(value.to_string())
    }
}

impl From<rusqlite::Error> for StorageError {
    fn from(value: rusqlite::Error) -> Self {
        Self(value.to_string())
    }
}

impl From<serde_json::Error> for StorageError {
    fn from(value: serde_json::Error) -> Self {
        Self(value.to_string())
    }
}

impl From<zip::result::ZipError> for StorageError {
    fn from(value: zip::result::ZipError) -> Self {
        Self(value.to_string())
    }
}

pub type Result<T> = std::result::Result<T, StorageError>;

fn storage_err(message: impl Into<String>) -> StorageError {
    StorageError(message.into())
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn hash_file(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn hash_and_copy<R: Read, W: Write>(mut reader: R, mut writer: W) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        writer.write_all(&buf[..n])?;
    }
    Ok(hex::encode(hasher.finalize()))
}

fn sidecar_path(archive: &Path) -> PathBuf {
    let mut name = archive.file_name().unwrap_or_default().to_os_string();
    name.push(".sha256");
    archive.with_file_name(name)
}

fn safe_backup_name(name: &str) -> bool {
    !name.is_empty()
        && name.ends_with(".zip")
        && !name.contains('/')
        && !name.contains('\\')
        && name != "."
        && name != ".."
}

#[derive(Clone, Debug)]
pub struct BackupInfo {
    pub filename: String,
    pub path: PathBuf,
    pub size: u64,
    pub created_at: i64,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug)]
pub struct RemoteBackup {
    pub key: String,
    pub last_modified: String,
}

#[derive(Clone, Debug)]
pub struct RestoreReport {
    pub safety_backup: BackupInfo,
    pub files: usize,
    pub database_sha256: String,
}

#[derive(Clone)]
pub struct Storage {
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub media_dir: PathBuf,
    pub backup_dir: PathBuf,
    pub interval_secs: u64,
    pub s3: Option<S3Client>,
}

#[derive(Serialize, Deserialize, Debug)]
struct BackupManifest {
    format: String,
    version: u32,
    created_at: i64,
    app_version: String,
    database_sha256: String,
    files: BTreeMap<String, String>,
}

impl Storage {
    pub fn new(
        data_dir: PathBuf,
        db_path: PathBuf,
        media_dir: PathBuf,
        backup_dir: PathBuf,
        interval_secs: u64,
        s3: Option<S3Client>,
    ) -> Self {
        Self {
            data_dir,
            db_path,
            media_dir,
            backup_dir,
            interval_secs,
            s3,
        }
    }

    pub fn media_stats(&self) -> Result<(i64, u64)> {
        let mut count = 0i64;
        let mut bytes = 0u64;
        if !self.media_dir.exists() {
            return Ok((0, 0));
        }
        for entry in fs::read_dir(&self.media_dir)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                count += 1;
                bytes += entry.metadata()?.len();
            }
        }
        Ok((count, bytes))
    }

    pub fn db_size(&self) -> u64 {
        fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0)
    }

    pub fn latest_backup(&self) -> Result<Option<BackupInfo>> {
        Ok(self.list_backups()?.into_iter().next())
    }

    pub fn backup_due(&self) -> Result<bool> {
        if self.interval_secs == 0 {
            return Ok(false);
        }
        let Some(latest) = self.latest_backup()? else {
            return Ok(true);
        };
        let now = Local::now().timestamp();
        Ok(now.saturating_sub(latest.created_at) >= self.interval_secs as i64)
    }

    pub fn list_backups(&self) -> Result<Vec<BackupInfo>> {
        if !self.backup_dir.exists() {
            return Ok(Vec::new());
        }
        let mut backups = Vec::new();
        for entry in fs::read_dir(&self.backup_dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !safe_backup_name(&name) {
                continue;
            }
            let path = entry.path();
            let meta = entry.metadata()?;
            let sha256 = fs::read_to_string(sidecar_path(&path))
                .ok()
                .and_then(|text| text.split_whitespace().next().map(str::to_string));
            backups.push(BackupInfo {
                filename: name,
                path,
                size: meta.len(),
                created_at: meta
                    .modified()
                    .ok()
                    .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or_else(|| Local::now().timestamp()),
                sha256,
            });
        }
        backups.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| b.filename.cmp(&a.filename)));
        Ok(backups)
    }

    pub fn create_backup(&self, conn: &Connection) -> Result<BackupInfo> {
        fs::create_dir_all(&self.backup_dir)?;
        let work = TempBuilder::new()
            .prefix(".flashnote-backup-")
            .tempdir_in(&self.data_dir)?;
        let db_snapshot = work.path().join(DB_NAME);

        // SQLite's backup API produces a consistent copy even while WAL mode is active.
        conn.backup(MAIN_DB, &db_snapshot, None::<fn(rusqlite::backup::Progress)>)?;
        let database_sha256 = hash_file(&db_snapshot)?;

        let mut media_files: Vec<(String, PathBuf)> = Vec::new();
        if self.media_dir.exists() {
            for entry in fs::read_dir(&self.media_dir)? {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if name.is_empty() || name.contains('/') || name.contains('\\') {
                    continue;
                }
                media_files.push((name, entry.path()));
            }
        }
        media_files.sort_by(|a, b| a.0.cmp(&b.0));

        let mut files = BTreeMap::new();
        files.insert(DB_NAME.to_string(), database_sha256.clone());
        for (name, path) in &media_files {
            files.insert(format!("{MEDIA_PREFIX}{name}"), hash_file(path)?);
        }

        let created_at = Local::now().timestamp();
        let manifest = BackupManifest {
            format: FORMAT.to_string(),
            version: FORMAT_VERSION,
            created_at,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            database_sha256: database_sha256.clone(),
            files,
        };

        let stamp = Local::now().format("%Y%m%d-%H%M%S");
        let short = Uuid::new_v4().simple().to_string();
        let filename = format!("flashnote-{stamp}-{}.zip", &short[..8]);
        let temp_zip = work.path().join(&filename);
        let file = File::create(&temp_zip)?;
        let mut zip = ZipWriter::new(file);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .unix_permissions(0o644);

        zip.start_file(MANIFEST_NAME, options)?;
        zip.write_all(&serde_json::to_vec_pretty(&manifest)?)?;

        zip.start_file(DB_NAME, options)?;
        copy_file_to_zip(&db_snapshot, &mut zip)?;

        for (name, path) in &media_files {
            zip.start_file(format!("{MEDIA_PREFIX}{name}"), options)?;
            copy_file_to_zip(path, &mut zip)?;
        }
        zip.finish()?;

        let archive_sha256 = hash_file(&temp_zip)?;
        let final_path = self.backup_dir.join(&filename);
        fs::rename(&temp_zip, &final_path)?;
        let sidecar = format!("{archive_sha256}  {filename}\n");
        fs::write(sidecar_path(&final_path), sidecar)?;

        let size = fs::metadata(&final_path)?.len();
        Ok(BackupInfo {
            filename,
            path: final_path,
            size,
            created_at,
            sha256: Some(archive_sha256),
        })
    }

    pub fn delete_backup(&self, filename: &str) -> Result<bool> {
        if !safe_backup_name(filename) {
            return Err(storage_err("invalid backup filename"));
        }
        let path = self.backup_dir.join(filename);
        if !path.exists() {
            return Ok(false);
        }
        fs::remove_file(&path)?;
        let sidecar = sidecar_path(&path);
        if sidecar.exists() {
            let _ = fs::remove_file(sidecar);
        }
        Ok(true)
    }

    pub fn backup_path(&self, filename: &str) -> Result<PathBuf> {
        if !safe_backup_name(filename) {
            return Err(storage_err("invalid backup filename"));
        }
        let path = self.backup_dir.join(filename);
        if !path.is_file() {
            return Err(storage_err("backup not found"));
        }
        Ok(path)
    }

    pub fn restore_archive(
        &self,
        archive: &Path,
        conn: &mut Connection,
    ) -> Result<RestoreReport> {
        let extracted = TempBuilder::new()
            .prefix(".flashnote-restore-")
            .tempdir_in(&self.data_dir)?;
        let manifest = extract_and_verify(archive, extracted.path())?;
        let restored_db = extracted.path().join(DB_NAME);
        validate_database(&restored_db)?;

        // Always keep a recovery snapshot before touching live data.
        let safety_backup = self.create_backup(conn)?;

        let restored_media = extracted.path().join("media");
        let staged_media = self
            .data_dir
            .join(format!(".media-new-{}", Uuid::new_v4().simple()));
        if restored_media.is_dir() {
            fs::rename(&restored_media, &staged_media)?;
        } else {
            fs::create_dir_all(&staged_media)?;
        }

        let old_media = self
            .data_dir
            .join(format!(".media-old-{}", Uuid::new_v4().simple()));
        let had_media = self.media_dir.exists();
        if had_media {
            fs::rename(&self.media_dir, &old_media)?;
        }
        if let Err(err) = fs::rename(&staged_media, &self.media_dir) {
            if had_media {
                let _ = fs::rename(&old_media, &self.media_dir);
            }
            return Err(err.into());
        }

        if let Err(err) = conn.restore(MAIN_DB, &restored_db, None::<fn(rusqlite::backup::Progress)>) {
            // Roll media back; the safety archive remains available even if SQLite
            // reported a partial restore.
            let _ = fs::remove_dir_all(&self.media_dir);
            if had_media {
                let _ = fs::rename(&old_media, &self.media_dir);
            }
            return Err(storage_err(format!("database restore failed: {err}")));
        }
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        if had_media {
            let _ = fs::remove_dir_all(&old_media);
        }

        Ok(RestoreReport {
            safety_backup,
            files: manifest.files.len(),
            database_sha256: manifest.database_sha256,
        })
    }

    pub fn upload_backup(&self, backup: &BackupInfo) -> Result<()> {
        let s3 = self
            .s3
            .as_ref()
            .ok_or_else(|| storage_err("cloud sync is not configured"))?;
        s3.upload_backup(backup)
    }

    pub fn pull_latest(&self) -> Result<BackupInfo> {
        let s3 = self
            .s3
            .as_ref()
            .ok_or_else(|| storage_err("cloud sync is not configured"))?;
        let remote = s3
            .latest_backup()?
            .ok_or_else(|| storage_err("no remote backups found"))?;
        fs::create_dir_all(&self.backup_dir)?;
        s3.download_backup(&remote, &self.backup_dir)
    }
}

fn copy_file_to_zip(path: &Path, zip: &mut ZipWriter<File>) -> Result<()> {
    let mut file = File::open(path)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        zip.write_all(&buf[..n])?;
    }
    Ok(())
}

fn validate_database(path: &Path) -> Result<()> {
    let conn = Connection::open(path)?;
    let check: String = conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    if check.to_ascii_lowercase() != "ok" {
        return Err(storage_err(format!("database integrity check failed: {check}")));
    }
    let required: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN
         ('decks','notes','cards','media','review_logs')",
        [],
        |r| r.get(0),
    )?;
    if required != 5 {
        return Err(storage_err("archive database is missing FlashNote tables"));
    }
    Ok(())
}

fn extract_and_verify(archive: &Path, destination: &Path) -> Result<BackupManifest> {
    let meta = fs::metadata(archive)?;
    if meta.len() > MAX_ARCHIVE_BYTES {
        return Err(storage_err("archive is too large"));
    }
    let file = File::open(archive)?;
    let mut zip = ZipArchive::new(file)?;

    let manifest: BackupManifest = {
        let mut entry = zip
            .by_name(MANIFEST_NAME)
            .map_err(|_| storage_err("archive manifest is missing"))?;
        if entry.size() > 2 * 1024 * 1024 {
            return Err(storage_err("archive manifest is too large"));
        }
        let mut text = String::new();
        entry.read_to_string(&mut text)?;
        serde_json::from_str(&text)?
    };

    if manifest.format != FORMAT || manifest.version != FORMAT_VERSION {
        return Err(storage_err("unsupported backup format"));
    }
    let expected_db_hash = manifest
        .files
        .get(DB_NAME)
        .ok_or_else(|| storage_err("archive manifest has no database"))?;
    if expected_db_hash != &manifest.database_sha256 {
        return Err(storage_err("archive database checksum mismatch in manifest"));
    }

    fs::create_dir_all(destination.join("media"))?;
    let mut seen = HashSet::new();
    let mut verified = 0usize;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        let name = entry.name().to_string();
        if name == MANIFEST_NAME {
            continue;
        }
        if !seen.insert(name.clone()) {
            return Err(storage_err("archive contains duplicate files"));
        }
        if name != DB_NAME && !name.starts_with(MEDIA_PREFIX) {
            return Err(storage_err(format!("unexpected file in archive: {name}")));
        }
        if name.starts_with(MEDIA_PREFIX) {
            let media_name = &name[MEDIA_PREFIX.len()..];
            if media_name.is_empty() || media_name.contains('/') || media_name.contains('\\') {
                return Err(storage_err("unsafe media path in archive"));
            }
        }
        let expected = manifest
            .files
            .get(&name)
            .ok_or_else(|| storage_err(format!("archive manifest is missing {name}")))?;
        let out_path = destination.join(&name);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = File::create(&out_path)?;
        let actual = hash_and_copy(&mut entry, &mut out)?;
        if &actual != expected {
            return Err(storage_err(format!("checksum mismatch for {name}")));
        }
        verified += 1;
    }

    if !seen.contains(DB_NAME) {
        return Err(storage_err("archive does not contain flashnote.db"));
    }
    if verified != manifest.files.len() {
        return Err(storage_err("archive file count does not match manifest"));
    }
    Ok(manifest)
}

// ---------------------------------------------------------------------------
// S3-compatible object storage
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct S3Config {
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    pub session_token: Option<String>,
    pub prefix: String,
    pub path_style: bool,
}

impl S3Config {
    /// Build a config from `FLASHNOTE_S3_*`. Returns `Ok(None)` when cloud sync is
    /// intentionally disabled. A partial config is reported as an error so the
    /// server can warn instead of silently skipping backups.
    pub fn from_env() -> std::result::Result<Option<Self>, String> {
        let bucket = env_trim("FLASHNOTE_S3_BUCKET");
        let access_key = env_trim("FLASHNOTE_S3_ACCESS_KEY");
        let secret_key = env_trim("FLASHNOTE_S3_SECRET_KEY");
        if bucket.is_empty() && access_key.is_empty() && secret_key.is_empty() {
            return Ok(None);
        }
        if bucket.is_empty() || access_key.is_empty() || secret_key.is_empty() {
            return Err(
                "FLASHNOTE_S3_BUCKET, FLASHNOTE_S3_ACCESS_KEY and FLASHNOTE_S3_SECRET_KEY are all required"
                    .to_string(),
            );
        }
        let region = {
            let value = env_trim("FLASHNOTE_S3_REGION");
            if value.is_empty() {
                "us-east-1".to_string()
            } else {
                value
            }
        };
        let endpoint = {
            let value = env_trim("FLASHNOTE_S3_ENDPOINT");
            if value.is_empty() {
                format!("https://s3.{region}.amazonaws.com")
            } else {
                value
            }
        };
        let mut prefix = env_trim("FLASHNOTE_S3_PREFIX");
        if prefix.is_empty() {
            prefix = "flashnote/".to_string();
        }
        if !prefix.ends_with('/') {
            prefix.push('/');
        }
        let path_style = env_trim("FLASHNOTE_S3_PATH_STYLE") != "false";
        Ok(Some(Self {
            endpoint,
            region,
            bucket,
            access_key,
            secret_key,
            session_token: {
                let value = env_trim("FLASHNOTE_S3_SESSION_TOKEN");
                if value.is_empty() {
                    None
                } else {
                    Some(value)
                }
            },
            prefix,
            path_style,
        }))
    }
}

fn env_trim(key: &str) -> String {
    std::env::var(key).unwrap_or_default().trim().to_string()
}

#[derive(Clone)]
pub struct S3Client {
    config: S3Config,
    http: reqwest::blocking::Client,
}

impl S3Client {
    pub fn new(config: S3Config) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent(format!("FlashNote/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| storage_err(format!("could not create cloud client: {e}")))?;
        Ok(Self { config, http })
    }

    pub fn prefix(&self) -> &str {
        &self.config.prefix
    }

    pub fn list_backups(&self) -> Result<Vec<RemoteBackup>> {
        let query = format!(
            "list-type=2&prefix={}",
            aws_uri_encode(&self.config.prefix, true)
        );
        let body = self.request("GET", "", Some(&query), None, None)?;
        let text = String::from_utf8_lossy(&body);
        let mut items = Vec::new();
        for block in xml_blocks(&text, "Contents") {
            let key = xml_tag(block, "Key").unwrap_or_default();
            if !key.ends_with(".zip") || !key.starts_with(&self.config.prefix) {
                continue;
            }
            let last_modified = xml_tag(block, "LastModified").unwrap_or_default();
            items.push(RemoteBackup {
                key,
                last_modified,
            });
        }
        items.sort_by(|a, b| b.last_modified.cmp(&a.last_modified).then_with(|| b.key.cmp(&a.key)));
        Ok(items)
    }

    pub fn latest_backup(&self) -> Result<Option<RemoteBackup>> {
        Ok(self.list_backups()?.into_iter().next())
    }

    pub fn upload_backup(&self, backup: &BackupInfo) -> Result<()> {
        let sha = backup
            .sha256
            .clone()
            .ok_or_else(|| storage_err("backup has no SHA-256 checksum"))?;
        let key = format!("{}{}", self.config.prefix, backup.filename);
        let bytes = fs::read(&backup.path)?;
        self.request(
            "PUT",
            &key,
            None,
            Some(&bytes),
            Some(("application/zip", &sha)),
        )?;
        let sidecar = format!("{sha}  {}\n", backup.filename);
        self.request(
            "PUT",
            &format!("{key}.sha256"),
            None,
            Some(sidecar.as_bytes()),
            Some(("text/plain; charset=utf-8", &sha)),
        )?;
        Ok(())
    }

    pub fn download_backup(&self, remote: &RemoteBackup, destination: &Path) -> Result<BackupInfo> {
        if !remote.key.starts_with(&self.config.prefix) {
            return Err(storage_err("remote key is outside the configured prefix"));
        }
        let filename = remote
            .key
            .rsplit('/')
            .next()
            .filter(|name| safe_backup_name(name))
            .ok_or_else(|| storage_err("remote backup has an unsafe filename"))?
            .to_string();
        let sidecar_key = format!("{}.sha256", remote.key);
        let sidecar = self.request("GET", &sidecar_key, None, None, None)?;
        let expected = String::from_utf8_lossy(&sidecar)
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string();
        if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(storage_err("remote checksum is invalid"));
        }

        let body = self.request("GET", &remote.key, None, None, None)?;
        let actual = sha256_hex(&body);
        if !actual.eq_ignore_ascii_case(&expected) {
            return Err(storage_err("remote archive checksum mismatch"));
        }
        fs::create_dir_all(destination)?;
        let path = destination.join(&filename);
        let tmp = destination.join(format!(".download-{}.part", Uuid::new_v4().simple()));
        fs::write(&tmp, &body)?;
        fs::rename(&tmp, &path)?;
        fs::write(
            sidecar_path(&path),
            format!("{actual}  {filename}\n"),
        )?;
        Ok(BackupInfo {
            filename,
            path,
            size: body.len() as u64,
            created_at: Local::now().timestamp(),
            sha256: Some(actual),
        })
    }

    fn request(
        &self,
        method: &str,
        key: &str,
        query: Option<&str>,
        body: Option<&[u8]>,
        content: Option<(&str, &str)>,
    ) -> Result<Vec<u8>> {
        let mut url = Url::parse(&self.config.endpoint)
            .map_err(|e| storage_err(format!("invalid S3 endpoint: {e}")))?;
        let base_host = url
            .host_str()
            .ok_or_else(|| storage_err("S3 endpoint has no host"))?
            .to_string();
        let base_port = url.port();
        let host = if self.config.path_style {
            match base_port {
                Some(port) => format!("{base_host}:{port}"),
                None => base_host.clone(),
            }
        } else {
            match base_port {
                Some(port) => format!("{}.{}:{}", self.config.bucket, base_host, port),
                None => format!("{}.{}", self.config.bucket, base_host),
            }
        };
        if !self.config.path_style {
            url.set_host(Some(&host))
                .map_err(|_| storage_err("could not build virtual-hosted S3 URL"))?;
        }
        let mut path = url.path().trim_end_matches('/').to_string();
        if self.config.path_style {
            path.push('/');
            path.push_str(&self.config.bucket);
        }
        if !key.is_empty() {
            path.push('/');
            path.push_str(&aws_uri_encode(key, false));
        }
        url.set_path(&path);
        if let Some(query) = query {
            url.set_query(Some(query));
        }

        let payload_hash = body.map(sha256_hex).unwrap_or_else(|| sha256_hex(b""));
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();

        let mut canonical_headers = vec![
            ("host".to_string(), host.clone()),
            ("x-amz-content-sha256".to_string(), payload_hash.clone()),
            ("x-amz-date".to_string(), amz_date.clone()),
        ];
        if let Some(token) = &self.config.session_token {
            canonical_headers.push(("x-amz-security-token".to_string(), token.clone()));
        }
        if let Some((content_type, sha)) = content {
            canonical_headers.push(("content-type".to_string(), content_type.to_string()));
            canonical_headers.push(("x-amz-meta-sha256".to_string(), sha.to_string()));
        }
        canonical_headers.sort_by(|a, b| a.0.cmp(&b.0));

        let canonical_headers_text = canonical_headers
            .iter()
            .map(|(k, v)| format!("{k}:{}\n", v.trim()))
            .collect::<String>();
        let signed_headers = canonical_headers
            .iter()
            .map(|(k, _)| k.as_str())
            .collect::<Vec<_>>()
            .join(";");
        let canonical_uri = url.path().to_string();
        let canonical_query = url.query().unwrap_or("").to_string();
        let canonical_request = format!(
            "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers_text}\n{signed_headers}\n{payload_hash}"
        );
        let scope = format!("{date_stamp}/{}/s3/aws4_request", self.config.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            sha256_hex(canonical_request.as_bytes())
        );
        let signing_key = signing_key(
            &self.config.secret_key,
            &date_stamp,
            &self.config.region,
        );
        let signature = hex::encode(hmac_sha256(&signing_key, string_to_sign.as_bytes()));
        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            self.config.access_key
        );

        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|e| storage_err(format!("invalid S3 method: {e}")))?;
        let mut request = self
            .http
            .request(method, url.clone())
            .header("host", &host)
            .header("x-amz-content-sha256", &payload_hash)
            .header("x-amz-date", &amz_date)
            .header("authorization", authorization);
        if let Some(token) = &self.config.session_token {
            request = request.header("x-amz-security-token", token);
        }
        if let Some((content_type, sha)) = content {
            request = request
                .header("content-type", content_type)
                .header("x-amz-meta-sha256", sha);
        }
        if let Some(body) = body {
            request = request.body(body.to_vec());
        }
        let response = request
            .send()
            .map_err(|e| storage_err(format!("cloud request failed: {e}")))?;
        let status = response.status();
        let bytes = response
            .bytes()
            .map_err(|e| storage_err(format!("could not read cloud response: {e}")))?
            .to_vec();
        if !status.is_success() {
            let detail = String::from_utf8_lossy(&bytes);
            return Err(storage_err(format!(
                "cloud storage returned HTTP {status}: {}",
                detail.chars().take(300).collect::<String>()
            )));
        }
        Ok(bytes)
    }
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn signing_key(secret: &str, date: &str, region: &str) -> Vec<u8> {
    let k_date = hmac_sha256(format!("AWS4{secret}").as_bytes(), date.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    hmac_sha256(&k_service, b"aws4_request")
}

/// AWS SigV4 URI encoding. `encode_slash` is false for paths and true for query values.
fn aws_uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::new();
    for byte in input.as_bytes() {
        let c = *byte as char;
        let safe = c.is_ascii_alphanumeric()
            || c == '-'
            || c == '_'
            || c == '.'
            || c == '~'
            || (!encode_slash && c == '/');
        if safe {
            out.push(c);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn xml_blocks<'a>(text: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut result = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let Some(end) = after.find(&close) else {
            break;
        };
        result.push(&after[..end]);
        rest = &after[end + close.len()..];
    }
    result
}

fn xml_tag(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    Some(xml_unescape(&text[start..end]))
}

fn xml_unescape(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// Default data directory: XDG data home when available, then `~/.local/share`, then `./data`.
pub fn default_data_dir() -> PathBuf {
    if let Ok(value) = std::env::var("XDG_DATA_HOME") {
        let value = value.trim();
        if !value.is_empty() {
            return PathBuf::from(value).join("flashnote");
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let home = home.trim();
        if !home.is_empty() {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("flashnote");
        }
    }
    PathBuf::from("data")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha_and_uri_encoding() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(aws_uri_encode("flashnote/a b.zip", false), "flashnote/a%20b.zip");
        assert_eq!(aws_uri_encode("a/b", true), "a%2Fb");
    }

    fn test_storage() -> (tempfile::TempDir, Storage) {
        let root = TempBuilder::new().prefix("fn-storage-test-").tempdir().unwrap();
        let data_dir = root.path().join("data");
        let media_dir = data_dir.join("media");
        let backup_dir = data_dir.join("backups");
        fs::create_dir_all(&media_dir).unwrap();
        fs::create_dir_all(&backup_dir).unwrap();
        let storage = Storage::new(
            data_dir.clone(),
            data_dir.join("flashnote.db"),
            media_dir,
            backup_dir,
            0,
            None,
        );
        (root, storage)
    }

    fn valid_deck(name: &str) -> crate::models::ValidatedDeck {
        crate::models::ValidatedDeck {
            name: name.to_string(),
            description: String::new(),
            desired_retention: 0.9,
            new_per_day: 20,
            max_reviews_per_day: 200,
            learning_steps: "1 10".to_string(),
            relearning_steps: "10".to_string(),
        }
    }

    #[test]
    fn backup_roundtrip_restores_database_and_media() {
        let (_root, storage) = test_storage();
        fs::write(storage.media_dir.join("pic.png"), b"fake-png-bytes").unwrap();
        let mut conn = crate::db::init_memory_db();
        crate::db::create_deck(&conn, &valid_deck("Biology"), 100).unwrap();

        let info = storage.create_backup(&conn).unwrap();
        let actual = hash_file(&info.path).unwrap();
        assert_eq!(info.sha256.as_deref(), Some(actual.as_str()));
        let sidecar = fs::read_to_string(sidecar_path(&info.path)).unwrap();
        assert!(sidecar.starts_with(&actual));
        assert_eq!(storage.list_backups().unwrap().len(), 1);
        assert_eq!(storage.list_backups().unwrap()[0].sha256.as_deref(), Some(actual.as_str()));

        conn.execute("DELETE FROM decks", []).unwrap();
        assert!(crate::db::list_decks(&conn).unwrap().is_empty());
        fs::write(storage.media_dir.join("pic.png"), b"changed").unwrap();

        let report = storage.restore_archive(&info.path, &mut conn).unwrap();
        assert_eq!(report.files, 2);
        assert_eq!(report.database_sha256, actual_db_hash(&info.path));
        let decks = crate::db::list_decks(&conn).unwrap();
        assert_eq!(decks.len(), 1);
        assert_eq!(decks[0].name, "Biology");
        assert_eq!(fs::read(storage.media_dir.join("pic.png")).unwrap(), b"fake-png-bytes");
        // A safety archive of the previous live state is kept.
        assert_eq!(storage.list_backups().unwrap().len(), 2);
    }

    fn actual_db_hash(archive: &Path) -> String {
        let file = File::open(archive).unwrap();
        let mut zip = ZipArchive::new(file).unwrap();
        let mut entry = zip.by_name(DB_NAME).unwrap();
        let mut hasher = Sha256::new();
        std::io::copy(&mut entry, &mut hasher).unwrap();
        hex::encode(hasher.finalize())
    }

    #[test]
    fn tampered_archive_is_rejected() {
        let (root, storage) = test_storage();
        fs::write(storage.media_dir.join("pic.png"), b"original-image").unwrap();
        let mut conn = crate::db::init_memory_db();
        crate::db::create_deck(&conn, &valid_deck("Chemistry"), 100).unwrap();
        let info = storage.create_backup(&conn).unwrap();

        // Rebuild the same archive but with altered media bytes.
        let tampered_path = root.path().join("tampered.zip");
        {
            let mut source = ZipArchive::new(File::open(&info.path).unwrap()).unwrap();
            let mut writer = ZipWriter::new(File::create(&tampered_path).unwrap());
            let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for index in 0..source.len() {
                let mut entry = source.by_index(index).unwrap();
                let name = entry.name().to_string();
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes).unwrap();
                if name == "media/pic.png" {
                    bytes = b"tampered-image".to_vec();
                }
                writer.start_file(name, options).unwrap();
                writer.write_all(&bytes).unwrap();
            }
            writer.finish().unwrap();
        }

        conn.execute("DELETE FROM decks", []).unwrap();
        let err = storage.restore_archive(&tampered_path, &mut conn).unwrap_err();
        assert!(err.to_string().contains("checksum mismatch"), "unexpected error: {err}");
        assert!(crate::db::list_decks(&conn).unwrap().is_empty());
        assert_eq!(fs::read(storage.media_dir.join("pic.png")).unwrap(), b"original-image");
    }

    #[test]
    fn s3_upload_list_and_download_roundtrip() {
        use std::collections::HashMap;
        use std::io::Write as _;
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
            haystack.windows(needle.len()).position(|w| w == needle)
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let objects: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::new(Mutex::new(HashMap::new()));
        let objects_bg = objects.clone();

        let server = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut buf = Vec::new();
                let mut header_end = None;
                let mut tmp = [0u8; 4096];
                while header_end.is_none() {
                    let n = match stream.read(&mut tmp) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&tmp[..n]);
                    header_end = find_bytes(&buf, b"\r\n\r\n");
                }
                let Some(header_end) = header_end else { continue };
                let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let mut lines = head.split("\r\n");
                let request_line = lines.next().unwrap_or_default();
                let mut parts = request_line.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let target = parts.next().unwrap_or_default().to_string();
                let mut content_length = 0usize;
                let mut auth_ok = false;
                let mut payload_hash: Option<String> = None;
                for line in lines {
                    if let Some((name, value)) = line.split_once(':') {
                        let name = name.trim().to_ascii_lowercase();
                        let value = value.trim().to_string();
                        match name.as_str() {
                            "content-length" => content_length = value.parse().unwrap_or(0),
                            "authorization" => {
                                auth_ok = value.starts_with("AWS4-HMAC-SHA256 Credential=AKIAEXAMPLE/")
                            }
                            "x-amz-content-sha256" => payload_hash = Some(value),
                            _ => {}
                        }
                    }
                }
                let mut body = buf[header_end + 4..].to_vec();
                while body.len() < content_length {
                    match stream.read(&mut tmp) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => body.extend_from_slice(&tmp[..n]),
                    }
                }
                body.truncate(content_length);
                let body_ok = payload_hash.as_deref() == Some(sha256_hex(&body).as_str());
                let path = target.split('?').next().unwrap_or_default().to_string();
                let is_list = target.contains("list-type=2");
                let (status, response_body, content_type) = if !auth_ok || !body_ok {
                    (403, b"signature check failed".to_vec(), "text/plain")
                } else if method == "PUT" {
                    objects_bg.lock().unwrap().insert(path, body);
                    (200, Vec::new(), "application/octet-stream")
                } else if method == "GET" && is_list {
                    let guard = objects_bg.lock().unwrap();
                    let mut xml = String::from("<ListBucketResult>");
                    let mut keys: Vec<&String> = guard
                        .keys()
                        .filter(|k| k.ends_with(".zip") && k.starts_with("/flashnote-test/flashnote/"))
                        .collect();
                    keys.sort();
                    for key in keys {
                        let object_key = key.trim_start_matches("/flashnote-test/");
                        xml.push_str(&format!(
                            "<Contents><Key>{object_key}</Key><LastModified>2026-12-19T00:00:00.000Z</LastModified></Contents>"
                        ));
                    }
                    xml.push_str("</ListBucketResult>");
                    (200, xml.into_bytes(), "application/xml")
                } else if method == "GET" {
                    match objects_bg.lock().unwrap().get(&path) {
                        Some(bytes) => (200, bytes.clone(), "application/zip"),
                        None => (404, b"NoSuchKey".to_vec(), "text/plain"),
                    }
                } else {
                    (405, Vec::new(), "text/plain")
                };
                let head = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    response_body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&response_body);
                let _ = stream.flush();
            }
        });

        let (_root, base) = test_storage();
        fs::write(base.media_dir.join("img.jpg"), b"jpeg-bytes").unwrap();
        let mut conn = crate::db::init_memory_db();
        crate::db::create_deck(&conn, &valid_deck("Cloud Deck"), 100).unwrap();

        let config = S3Config {
            endpoint: format!("http://{addr}"),
            region: "us-east-1".to_string(),
            bucket: "flashnote-test".to_string(),
            access_key: "AKIAEXAMPLE".to_string(),
            secret_key: "secret-example".to_string(),
            session_token: None,
            prefix: "flashnote/".to_string(),
            path_style: true,
        };
        let client = S3Client::new(config).unwrap();
        let storage = Storage::new(
            base.data_dir.clone(),
            base.db_path.clone(),
            base.media_dir.clone(),
            base.backup_dir.clone(),
            0,
            Some(client),
        );

        let info = storage.create_backup(&conn).unwrap();
        let original_bytes = fs::read(&info.path).unwrap();
        storage.upload_backup(&info).unwrap();
        {
            let guard = objects.lock().unwrap();
            assert!(guard.contains_key(&format!("/flashnote-test/flashnote/{}", info.filename)));
            assert!(guard.contains_key(&format!(
                "/flashnote-test/flashnote/{}.sha256",
                info.filename
            )));
        }

        // Delete the local archive, then pull the remote one back.
        storage.delete_backup(&info.filename).unwrap();
        assert!(storage.list_backups().unwrap().is_empty());
        let pulled = storage.pull_latest().unwrap();
        assert_eq!(pulled.filename, info.filename);
        assert_eq!(pulled.sha256, info.sha256);
        assert_eq!(fs::read(&pulled.path).unwrap(), original_bytes);

        // The pulled archive restores the database and media.
        conn.execute("DELETE FROM decks", []).unwrap();
        fs::remove_file(storage.media_dir.join("img.jpg")).unwrap();
        let report = storage.restore_archive(&pulled.path, &mut conn).unwrap();
        assert_eq!(report.files, 2);
        assert_eq!(crate::db::list_decks(&conn).unwrap()[0].name, "Cloud Deck");
        assert_eq!(fs::read(storage.media_dir.join("img.jpg")).unwrap(), b"jpeg-bytes");

        stop.store(true, Ordering::SeqCst);
        let _ = server.join();
    }

    #[test]
    fn xml_parser_extracts_contents() {
        let xml = r#"<ListBucketResult>
          <Contents><Key>flashnote/a.zip</Key><Size>12</Size><LastModified>2026-01-01T00:00:00Z</LastModified></Contents>
          <Contents><Key>flashnote/b.zip</Key><Size>34</Size><LastModified>2026-02-01T00:00:00Z</LastModified></Contents>
        </ListBucketResult>"#;
        let blocks = xml_blocks(xml, "Contents");
        assert_eq!(blocks.len(), 2);
        assert_eq!(xml_tag(blocks[1], "Key").as_deref(), Some("flashnote/b.zip"));
        assert_eq!(xml_tag(blocks[1], "Size").as_deref(), Some("34"));
    }
}
