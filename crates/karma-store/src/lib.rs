//! Karma's persistent state in SQLite, starting with the download queue.
//!
//! The store follows the client: feed it every [`DownloadUpdate`] and it
//! keeps the queue on disk. After a restart, [`Store::unfinished`] returns the
//! downloads to hand back to the client; partial files resume on their own.

mod messages;
mod sources;
mod users;
mod wishes;

pub use messages::{StoredConversation, StoredMessage};
pub use sources::StoredSource;
pub use users::StoredUser;
pub use wishes::{StoredWish, StoredWishResult};

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{env, fs};

use karma_core::{DownloadId, DownloadRequest, DownloadState, DownloadUpdate};
use karma_proto::peer::FileAttributes;
use karma_shares::{CacheEntry, MetadataCache};
use rusqlite::{Connection, OptionalExtension, Row, params};
use thiserror::Error;

/// Schema migrations, applied in order; the index is `user_version`.
const MIGRATIONS: &[&str] = &[
    "CREATE TABLE downloads (
        id          INTEGER PRIMARY KEY,
        username    TEXT NOT NULL,
        path        TEXT NOT NULL,
        directory   TEXT NOT NULL,
        state       TEXT NOT NULL,
        place       INTEGER,
        size        INTEGER,
        bytes       INTEGER,
        final_path  TEXT,
        reason      TEXT,
        created_at  INTEGER NOT NULL,
        updated_at  INTEGER NOT NULL
    );
    CREATE INDEX downloads_state ON downloads (state);",
    "CREATE TABLE share_metadata (
        path        TEXT PRIMARY KEY,
        size        INTEGER NOT NULL,
        mtime       INTEGER NOT NULL,
        bitrate     INTEGER,
        duration    INTEGER,
        vbr         INTEGER,
        sample_rate INTEGER,
        bit_depth   INTEGER
    ) WITHOUT ROWID;",
    "CREATE TABLE messages (
        id          INTEGER PRIMARY KEY AUTOINCREMENT,
        username    TEXT NOT NULL,
        outgoing    INTEGER NOT NULL,
        text        TEXT NOT NULL,
        at          INTEGER NOT NULL,
        read        INTEGER NOT NULL,
        server_id   INTEGER
    );
    CREATE INDEX messages_user ON messages (username, id);
    CREATE UNIQUE INDEX messages_received ON messages (username, server_id, at)
        WHERE server_id IS NOT NULL;
    CREATE TABLE wishes (
        id          INTEGER PRIMARY KEY AUTOINCREMENT,
        query       TEXT NOT NULL UNIQUE COLLATE NOCASE,
        lossless    INTEGER NOT NULL,
        created_at  INTEGER NOT NULL,
        searched_at INTEGER
    );
    CREATE TABLE wish_results (
        wish_id     INTEGER NOT NULL,
        username    TEXT NOT NULL,
        result      TEXT NOT NULL,
        found_at    INTEGER NOT NULL,
        fresh       INTEGER NOT NULL,
        PRIMARY KEY (wish_id, username)
    ) WITHOUT ROWID;",
    // Where a download was first wanted from, if it's another source now,
    // and other users who have the file.
    "ALTER TABLE downloads ADD COLUMN save_as TEXT;
    ALTER TABLE downloads ADD COLUMN expected_size INTEGER;
    ALTER TABLE downloads ADD COLUMN origin_username TEXT;
    ALTER TABLE downloads ADD COLUMN origin_path TEXT;
    CREATE TABLE download_sources (
        download_id  INTEGER NOT NULL,
        username     TEXT NOT NULL,
        path         TEXT NOT NULL,
        slot_free    INTEGER NOT NULL,
        upload_speed INTEGER NOT NULL,
        queue_length INTEGER NOT NULL,
        tried_at     INTEGER,
        PRIMARY KEY (download_id, username, path)
    ) WITHOUT ROWID;",
    "CREATE TABLE users (
        username  TEXT PRIMARY KEY,
        buddy     INTEGER NOT NULL,
        blocked   INTEGER NOT NULL,
        preferred INTEGER NOT NULL,
        note      TEXT NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE rooms (name TEXT PRIMARY KEY) WITHOUT ROWID;",
    "CREATE INDEX messages_user_read_id ON messages (username, read, id);",
    "ALTER TABLE wishes ADD COLUMN paused INTEGER NOT NULL DEFAULT 0;",
];

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("could not create {}: {source}", path.display())]
    CreateDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("could not determine the state directory: neither XDG_STATE_HOME nor HOME is set")]
    NoStateDir,
    #[error("database was written by a newer Karma (schema {found}, we know {known})")]
    TooNew { found: usize, known: usize },
}

/// A download as remembered by the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredDownload {
    pub id: DownloadId,
    /// Where it comes from now.
    pub request: DownloadRequest,
    pub state: DownloadState,
    /// The file's size, if known before it's offered.
    pub expected_size: Option<u64>,
    /// Who it was first wanted from, if that's someone else: user and path.
    pub origin: Option<(String, String)>,
    /// Other sources we know of.
    pub sources: u32,
}

const DOWNLOAD: &str = "SELECT d.*,
        (SELECT count(*) FROM download_sources s WHERE s.download_id = d.id
            AND (s.username <> d.username OR s.path <> d.path)
            AND NOT EXISTS (SELECT 1 FROM users u WHERE u.username = s.username AND u.blocked = 1)) AS sources
    FROM downloads d";

pub struct Store {
    conn: Connection,
}

impl Store {
    /// `$XDG_STATE_HOME/karma/karma.db`, falling back to `~/.local/state`.
    pub fn default_path() -> Result<PathBuf, StoreError> {
        let base = env::var_os("XDG_STATE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
            .ok_or(StoreError::NoStateDir)?;
        Ok(base.join("karma").join("karma.db"))
    }

    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Ok(Self {
            conn: connect(path)?,
        })
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Ok(Self {
            conn: migrate(Connection::open_in_memory()?)?,
        })
    }
    /// Records a new download and returns its id, to pass to
    /// `Client::download_with_id`.
    pub fn add_download(&self, request: &DownloadRequest) -> Result<DownloadId, StoreError> {
        let now = now();
        self.conn.execute(
            "INSERT INTO downloads (username, path, directory, state, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'waiting', ?4, ?4)",
            params![
                request.username,
                request.path,
                request.directory.to_string_lossy(),
                now
            ],
        )?;
        Ok(id_from_row(self.conn.last_insert_rowid()))
    }

    /// Remembers the latest state of a download. Unknown ids are ignored, and
    /// so is news about a source it doesn't come from anymore, unless it's
    /// that it got here.
    pub fn record(&self, update: &DownloadUpdate) -> Result<(), StoreError> {
        if let DownloadState::Starting { size } = update.state {
            let tx = self.conn.unchecked_transaction()?;
            let id = id_to_row(update.id);
            if tx.execute(
                "UPDATE downloads SET expected_size = ?4 WHERE id = ?1 AND username = ?2
                 AND path = ?3 AND origin_username IS NULL AND expected_size IS NOT ?4",
                params![id, update.username, update.path, to_i64(size)],
            )? > 0
            {
                // These candidates matched the old byte count.
                tx.execute("DELETE FROM download_sources WHERE download_id = ?1", [id])?;
            }
            tx.commit()?;
        }
        let row = StateRow::from(&update.state);
        self.conn.execute(
            "UPDATE downloads SET state = ?2, place = ?3, size = ?4, bytes = ?5,
                 final_path = ?6, reason = ?7, updated_at = ?8
             WHERE id = ?1
                 AND ((username = ?9 AND path = ?10) OR ?2 = 'completed')",
            params![
                id_to_row(update.id),
                row.state,
                row.place,
                row.size,
                row.bytes,
                row.final_path,
                row.reason,
                now(),
                update.username,
                update.path
            ],
        )?;
        Ok(())
    }

    /// Downloads that haven't completed, failed or been cancelled, oldest
    /// first.
    pub fn unfinished(&self) -> Result<Vec<StoredDownload>, StoreError> {
        self.query("WHERE state NOT IN ('completed', 'failed', 'cancelled') ORDER BY id")
    }

    /// Return unfinished transfers to the queue when going offline.
    pub fn pause_downloads(&self) -> Result<Vec<StoredDownload>, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut paused = self.unfinished()?;
        paused.retain(|d| d.state != DownloadState::Waiting);
        for download in &mut paused {
            download.state = DownloadState::Waiting;
            self.record(&DownloadUpdate {
                id: download.id,
                username: download.request.username.clone(),
                path: download.request.path.clone(),
                state: DownloadState::Waiting,
            })?;
        }
        tx.commit()?;
        Ok(paused)
    }

    /// Every download, oldest first.
    pub fn downloads(&self) -> Result<Vec<StoredDownload>, StoreError> {
        self.query("ORDER BY id")
    }

    /// Forgets every download in one of `states` (`completed`, `failed`,
    /// `cancelled`, …) and returns their ids.
    pub fn remove_in_states(&self, states: &[&str]) -> Result<Vec<DownloadId>, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut ids = Vec::new();
        for state in states {
            let mut stmt = tx.prepare("DELETE FROM downloads WHERE state = ?1 RETURNING id")?;
            let rows = stmt.query_map([state], |row| row.get::<_, i64>(0))?;
            for id in rows {
                ids.push(id_from_row(id?));
            }
        }
        tx.execute(
            "DELETE FROM download_sources
             WHERE download_id NOT IN (SELECT id FROM downloads)",
            [],
        )?;
        tx.commit()?;
        ids.sort_unstable();
        Ok(ids)
    }

    /// Forgets a download. Returns whether it existed.
    pub fn remove(&self, id: DownloadId) -> Result<bool, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM download_sources WHERE download_id = ?1",
            [id_to_row(id)],
        )?;
        let removed = tx.execute("DELETE FROM downloads WHERE id = ?1", [id_to_row(id)])?;
        tx.commit()?;
        Ok(removed > 0)
    }

    pub fn download(&self, id: DownloadId) -> Result<Option<StoredDownload>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!("{DOWNLOAD} WHERE id = ?1"),
                [id_to_row(id)],
                read_download,
            )
            .optional()?)
    }

    fn query(&self, rest: &str) -> Result<Vec<StoredDownload>, StoreError> {
        let mut stmt = self.conn.prepare(&format!("{DOWNLOAD} {rest}"))?;
        let rows = stmt.query_map([], read_download)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

/// Opens the database at `path`, creating its folder, and brings the schema
/// up to date.
fn connect(path: &Path) -> Result<Connection, StoreError> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|source| StoreError::CreateDir {
            path: dir.to_owned(),
            source,
        })?;
        restrict_dir(dir);
    }
    precreate_private(path);
    let conn = migrate(Connection::open(path)?)?;
    restrict_db_files(path);
    Ok(conn)
}

#[cfg(unix)]
fn restrict_dir(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn restrict_dir(_dir: &Path) {}

#[cfg(unix)]
fn precreate_private(path: &Path) {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let _ = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path);
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn precreate_private(_path: &Path) {}

#[cfg(unix)]
fn restrict_db_files(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::Permissions::from_mode(0o600);
    let _ = fs::set_permissions(path, mode.clone());
    let mut wal = path.as_os_str().to_os_string();
    wal.push("-wal");
    let _ = fs::set_permissions(&wal, mode.clone());
    let mut shm = path.as_os_str().to_os_string();
    shm.push("-shm");
    let _ = fs::set_permissions(&shm, mode);
}

#[cfg(not(unix))]
fn restrict_db_files(_path: &Path) {}

fn migrate(mut conn: Connection) -> Result<Connection, StoreError> {
    let _ = conn.pragma_update(None, "auto_vacuum", "INCREMENTAL");
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let version = usize::try_from(version).unwrap_or(usize::MAX);
    if version > MIGRATIONS.len() {
        return Err(StoreError::TooNew {
            found: version,
            known: MIGRATIONS.len(),
        });
    }
    for (i, migration) in MIGRATIONS.iter().enumerate().skip(version) {
        let tx = conn.transaction()?;
        tx.execute_batch(migration)?;
        tx.pragma_update(
            None,
            "user_version",
            i64::try_from(i + 1).unwrap_or(i64::MAX),
        )?;
        tx.commit()?;
    }
    Ok(conn)
}

/// Audio attributes of shared files, so rescans only read new or changed
/// files. A separate connection, so a long scan doesn't hold up the store.
pub struct ShareCache {
    conn: Connection,
}

impl ShareCache {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Ok(Self {
            conn: connect(path)?,
        })
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        Ok(Self {
            conn: migrate(Connection::open_in_memory()?)?,
        })
    }

    fn try_get(
        &self,
        path: &Path,
        size: u64,
        mtime: i64,
    ) -> rusqlite::Result<Option<FileAttributes>> {
        self.conn
            .query_row(
                "SELECT bitrate, duration, vbr, sample_rate, bit_depth FROM share_metadata
                 WHERE path = ?1 AND size = ?2 AND mtime = ?3",
                params![path.to_string_lossy(), to_i64(size), mtime],
                |row| {
                    let u = |i: usize| -> rusqlite::Result<Option<u32>> {
                        Ok(row
                            .get::<_, Option<i64>>(i)?
                            .and_then(|v| u32::try_from(v).ok()))
                    };
                    Ok(FileAttributes {
                        bitrate: u(0)?,
                        duration: u(1)?,
                        vbr: row.get::<_, Option<bool>>(2)?,
                        sample_rate: u(3)?,
                        bit_depth: u(4)?,
                    })
                },
            )
            .optional()
    }

    fn try_put(&mut self, entries: &[CacheEntry]) -> rusqlite::Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO share_metadata
                 (path, size, mtime, bitrate, duration, vbr, sample_rate, bit_depth)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for e in entries {
                let a = &e.attributes;
                stmt.execute(params![
                    e.path.to_string_lossy(),
                    to_i64(e.size),
                    e.mtime,
                    a.bitrate,
                    a.duration,
                    a.vbr,
                    a.sample_rate,
                    a.bit_depth
                ])?;
            }
        }
        tx.commit()
    }
}

impl MetadataCache for ShareCache {
    fn get(&self, path: &Path, size: u64, mtime: i64) -> Option<FileAttributes> {
        self.try_get(path, size, mtime).unwrap_or_else(|error| {
            tracing::warn!(%error, "share cache lookup failed");
            None
        })
    }

    fn put(&mut self, entries: &[CacheEntry]) {
        if let Err(error) = self.try_put(entries) {
            tracing::warn!(%error, "could not save share metadata");
        }
    }
}

/// A [`DownloadState`] flattened into columns.
struct StateRow {
    state: &'static str,
    place: Option<i64>,
    size: Option<i64>,
    bytes: Option<i64>,
    final_path: Option<String>,
    reason: Option<String>,
}

impl From<&DownloadState> for StateRow {
    fn from(state: &DownloadState) -> Self {
        let mut row = Self {
            state: "",
            place: None,
            size: None,
            bytes: None,
            final_path: None,
            reason: None,
        };
        row.state = match state {
            DownloadState::Waiting => "waiting",
            DownloadState::Offline => "offline",
            DownloadState::Unreachable { reason } => {
                row.reason = Some(reason.clone());
                "unreachable"
            }
            DownloadState::Connecting => "connecting",
            DownloadState::Queued { place } => {
                row.place = place.map(i64::from);
                "queued"
            }
            DownloadState::Starting { size } => {
                row.size = Some(to_i64(*size));
                "starting"
            }
            DownloadState::Transferring { bytes, size } => {
                row.size = Some(to_i64(*size));
                row.bytes = Some(to_i64(*bytes));
                "transferring"
            }
            DownloadState::Completed { path, size } => {
                row.size = Some(to_i64(*size));
                row.bytes = Some(to_i64(*size));
                row.final_path = Some(path.to_string_lossy().into_owned());
                "completed"
            }
            DownloadState::Failed { reason } => {
                row.reason = Some(reason.clone());
                "failed"
            }
            DownloadState::Cancelled => "cancelled",
        };
        row
    }
}

fn read_download(row: &Row<'_>) -> rusqlite::Result<StoredDownload> {
    let size = || {
        row.get::<_, Option<i64>>("size")
            .map(|v| v.map_or(0, to_u64))
    };
    let state: String = row.get("state")?;
    let state = match state.as_str() {
        "waiting" => DownloadState::Waiting,
        "offline" => DownloadState::Offline,
        "unreachable" => DownloadState::Unreachable {
            reason: row.get::<_, Option<String>>("reason")?.unwrap_or_default(),
        },
        "connecting" => DownloadState::Connecting,
        "queued" => DownloadState::Queued {
            place: row
                .get::<_, Option<i64>>("place")?
                .and_then(|p| u32::try_from(p).ok()),
        },
        "starting" => DownloadState::Starting { size: size()? },
        "transferring" => DownloadState::Transferring {
            bytes: row.get::<_, Option<i64>>("bytes")?.map_or(0, to_u64),
            size: size()?,
        },
        "completed" => DownloadState::Completed {
            path: PathBuf::from(
                row.get::<_, Option<String>>("final_path")?
                    .unwrap_or_default(),
            ),
            size: size()?,
        },
        "cancelled" => DownloadState::Cancelled,
        other => DownloadState::Failed {
            reason: row
                .get::<_, Option<String>>("reason")?
                .unwrap_or_else(|| format!("unknown state {other}")),
        },
    };
    let expected_size = row.get::<_, Option<i64>>("expected_size")?.map(to_u64);
    let origin = row
        .get::<_, Option<String>>("origin_username")?
        .zip(row.get::<_, Option<String>>("origin_path")?);
    Ok(StoredDownload {
        id: id_from_row(row.get("id")?),
        request: DownloadRequest {
            username: row.get("username")?,
            path: row.get("path")?,
            directory: PathBuf::from(row.get::<_, String>("directory")?),
            save_as: row.get("save_as")?,
            allow_size_change: origin.is_none(),
            size: expected_size,
        },
        state,
        expected_size,
        origin,
        sources: row.get("sources")?,
    })
}

// SQLite integers are i64; ids and sizes never get near the sign bit.
fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn id_to_row(id: DownloadId) -> i64 {
    to_i64(id)
}

fn id_from_row(id: i64) -> DownloadId {
    to_u64(id)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| to_i64(d.as_secs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(path: &str) -> DownloadRequest {
        DownloadRequest {
            username: "alice".into(),
            path: path.into(),
            directory: PathBuf::from("/dl/Album"),
            save_as: None,
            allow_size_change: true,
            size: None,
        }
    }

    /// An update as the client would send it, for the download as stored.
    fn update(store: &Store, id: DownloadId, state: DownloadState) -> DownloadUpdate {
        let path = store
            .download(id)
            .unwrap()
            .map_or_else(|| "gone".to_owned(), |d| d.request.path);
        DownloadUpdate {
            id,
            username: "alice".into(),
            path,
            state,
        }
    }

    #[test]
    fn corrected_size_survives_retry() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_download(&request("a.flac")).unwrap();
        store.expect_size(id, 301_800).unwrap();
        for state in [DownloadState::Starting { size: 300_000 }, DownloadState::Waiting] {
            store.record(&update(&store, id, state)).unwrap();
        }
        let saved = store.download(id).unwrap().unwrap();
        assert_eq!(saved.request.size, Some(300_000));
        assert!(saved.request.allow_size_change);
    }

    #[test]
    fn every_state_round_trips() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_download(&request("a.flac")).unwrap();
        for state in [
            DownloadState::Waiting,
            DownloadState::Offline,
            DownloadState::Unreachable {
                reason: "timed out".into(),
            },
            DownloadState::Connecting,
            DownloadState::Queued { place: None },
            DownloadState::Queued { place: Some(7) },
            DownloadState::Starting {
                size: 5_000_000_000,
            },
            DownloadState::Transferring {
                bytes: 10,
                size: 5_000_000_000,
            },
            DownloadState::Completed {
                path: PathBuf::from("/dl/Album/a (1).flac"),
                size: 5_000_000_000,
            },
            DownloadState::Failed {
                reason: "Too many files".into(),
            },
            DownloadState::Cancelled,
        ] {
            store.record(&update(&store, id, state.clone())).unwrap();
            assert_eq!(store.download(id).unwrap().unwrap().state, state);
        }
    }

    #[test]
    fn pausing_returns_active_downloads_to_waiting() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_download(&request("half.flac")).unwrap();
        let active = DownloadState::Transferring { bytes: 5, size: 10 };
        store.record(&update(&store, id, active)).unwrap();
        let paused = store.pause_downloads().unwrap();
        assert_eq!(paused.len(), 1);
        assert_eq!(paused[0].state, DownloadState::Waiting);
        assert_eq!(store.unfinished().unwrap(), paused);
        assert!(store.pause_downloads().unwrap().is_empty());
    }

    #[test]
    fn unfinished_downloads_survive_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/karma.db");
        {
            let store = Store::open(&path).unwrap();
            let done = store.add_download(&request("done.flac")).unwrap();
            let failed = store.add_download(&request("failed.flac")).unwrap();
            store.add_download(&request("queued.flac")).unwrap();
            store.add_download(&request("half.flac")).unwrap();
            store
                .record(&update(
                    &store,
                    done,
                    DownloadState::Completed {
                        path: "/dl/done.flac".into(),
                        size: 1,
                    },
                ))
                .unwrap();
            store
                .record(&update(
                    &store,
                    failed,
                    DownloadState::Failed {
                        reason: "nope".into(),
                    },
                ))
                .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let unfinished: Vec<String> = store
            .unfinished()
            .unwrap()
            .into_iter()
            .map(|d| d.request.path)
            .collect();
        assert_eq!(unfinished, ["queued.flac", "half.flac"]);
        assert_eq!(store.downloads().unwrap().len(), 4);
        assert_eq!(
            store.unfinished().unwrap()[0].request,
            request("queued.flac")
        );
    }

    #[test]
    fn rejects_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("karma.db");
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        assert!(matches!(
            Store::open(&path),
            Err(StoreError::TooNew { found: 99, .. })
        ));
    }

    #[test]
    fn remove_forgets_a_download() {
        let store = Store::open_in_memory().unwrap();
        let id = store.add_download(&request("a.flac")).unwrap();
        assert!(store.remove(id).unwrap());
        assert!(!store.remove(id).unwrap());
        assert_eq!(store.downloads().unwrap(), Vec::<StoredDownload>::new());
    }

    #[test]
    fn remove_by_state() {
        let store = Store::open_in_memory().unwrap();
        let done = store.add_download(&request("done.flac")).unwrap();
        let failed = store.add_download(&request("failed.flac")).unwrap();
        let waiting = store.add_download(&request("waiting.flac")).unwrap();
        store
            .record(&update(
                &store,
                done,
                DownloadState::Completed {
                    path: "/dl/done.flac".into(),
                    size: 1,
                },
            ))
            .unwrap();
        store
            .record(&update(
                &store,
                failed,
                DownloadState::Failed {
                    reason: "nope".into(),
                },
            ))
            .unwrap();
        let removed = store
            .remove_in_states(&["completed", "failed", "cancelled"])
            .unwrap();
        assert_eq!(removed, [done, failed]);
        let left: Vec<_> = store.downloads().unwrap().iter().map(|d| d.id).collect();
        assert_eq!(left, [waiting]);
    }

    #[test]
    fn share_cache_matches_size_and_mtime() {
        let mut cache = ShareCache::open_in_memory().unwrap();
        let attrs = FileAttributes {
            duration: Some(200),
            sample_rate: Some(44_100),
            bit_depth: Some(16),
            ..FileAttributes::default()
        };
        let path = PathBuf::from("/music/a.flac");
        cache.put(&[CacheEntry {
            path: path.clone(),
            size: 100,
            mtime: 7,
            attributes: attrs,
        }]);
        assert_eq!(cache.get(&path, 100, 7), Some(attrs));
        assert_eq!(cache.get(&path, 101, 7), None, "changed size");
        assert_eq!(cache.get(&path, 100, 8), None, "changed mtime");
    }

    #[test]
    fn unknown_ids_are_ignored() {
        let store = Store::open_in_memory().unwrap();
        store
            .record(&update(&store, 42, DownloadState::Cancelled))
            .unwrap();
        assert!(store.download(42).unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn restricts_state_dir_and_database_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let db = state.join("karma.db");
        let _store = Store::open(&db).unwrap();
        assert_eq!(fs::metadata(&state).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&db).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
