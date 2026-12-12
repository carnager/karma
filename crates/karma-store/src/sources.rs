//! Who else has the file of a download.

use karma_core::{DownloadId, download};
use rusqlite::{Row, params};

use crate::{Store, StoreError, StoredDownload, id_to_row, now, to_i64};

/// A user who has the file of a download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSource {
    pub username: String,
    pub path: String,
    /// As of when they last turned up in a search.
    pub slot_free: bool,
    pub upload_speed: u32,
    pub queue_length: u32,
    /// When we last gave up on them, Unix time in seconds.
    pub tried_at: Option<i64>,
}

impl Store {
    /// Remembers how big a download's file is.
    pub fn expect_size(&self, id: DownloadId, size: u64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE downloads SET expected_size = ?2 WHERE id = ?1",
            params![id_to_row(id), to_i64(size)],
        )?;
        Ok(())
    }

    /// Adds sources, or updates what's known about them. Returns whether any
    /// was new.
    pub fn add_sources(&self, id: DownloadId, found: &[StoredSource]) -> Result<bool, StoreError> {
        let before = self.source_count(id)?;
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO download_sources
                     (download_id, username, path, slot_free, upload_speed, queue_length)
                 SELECT id, ?2, ?3, ?4, ?5, ?6 FROM downloads WHERE id = ?1
                 ON CONFLICT DO UPDATE SET
                     slot_free = excluded.slot_free,
                     upload_speed = excluded.upload_speed,
                     queue_length = excluded.queue_length",
            )?;
            for s in found {
                stmt.execute(params![
                    id_to_row(id),
                    s.username,
                    s.path,
                    s.slot_free,
                    s.upload_speed,
                    s.queue_length
                ])?;
            }
        }
        tx.commit()?;
        Ok(self.source_count(id)? > before)
    }

    fn source_count(&self, id: DownloadId) -> Result<u32, StoreError> {
        Ok(self.conn.query_row(
            "SELECT count(*) FROM download_sources WHERE download_id = ?1",
            [id_to_row(id)],
            |row| row.get(0),
        )?)
    }

    /// Every non-blocked source but the current one, the most promising first:
    /// those not given up on yet, then those given up on the longest ago.
    pub fn sources(&self, id: DownloadId) -> Result<Vec<StoredSource>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT s.* FROM download_sources s JOIN downloads d ON d.id = s.download_id
             WHERE d.id = ?1 AND (s.username <> d.username OR s.path <> d.path)
               AND NOT EXISTS (SELECT 1 FROM users u WHERE u.username = s.username AND u.blocked = 1)
             ORDER BY s.tried_at NULLS FIRST, s.slot_free DESC, s.queue_length,
                 s.upload_speed DESC, s.username, s.path",
        )?;
        let rows = stmt.query_map([id_to_row(id)], read_source)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Removes all queued alternate sources belonging to `username`.
    pub fn delete_sources_for_user(&self, username: &str) -> Result<usize, StoreError> {
        Ok(self.conn.execute(
            "DELETE FROM download_sources WHERE username = ?1",
            [username],
        )?)
    }

    /// Gets a download from another source from now on, and remembers that
    /// the one it had was given up on. Returns the download as it is then;
    /// `None` if it's gone or completed.
    pub fn switch_source(
        &self,
        id: DownloadId,
        username: &str,
        path: &str,
    ) -> Result<Option<StoredDownload>, StoreError> {
        let Some(old) = self.download(id)? else {
            return Ok(None);
        };
        if matches!(old.state, karma_core::DownloadState::Completed { .. }) {
            return Ok(None);
        }
        // The file keeps the name it would have had.
        let name = old
            .request
            .save_as
            .unwrap_or_else(|| download::safe_file_name(&old.request.path));
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO download_sources
                 (download_id, username, path, slot_free, upload_speed, queue_length, tried_at)
             VALUES (?1, ?2, ?3, 0, 0, 0, ?4)
             ON CONFLICT DO UPDATE SET tried_at = excluded.tried_at",
            params![id_to_row(id), old.request.username, old.request.path, now()],
        )?;
        tx.execute(
            "UPDATE downloads SET
                 origin_username = coalesce(origin_username, username),
                 origin_path = coalesce(origin_path, path),
                 username = ?2, path = ?3, save_as = ?4, state = 'waiting',
                 place = NULL, size = NULL, bytes = NULL, reason = NULL, updated_at = ?5
             WHERE id = ?1",
            params![id_to_row(id), username, path, name, now()],
        )?;
        // Back where it started.
        tx.execute(
            "UPDATE downloads SET origin_username = NULL, origin_path = NULL
             WHERE id = ?1 AND origin_username = username AND origin_path = path",
            [id_to_row(id)],
        )?;
        tx.commit()?;
        self.download(id)
    }
}

fn read_source(row: &Row<'_>) -> rusqlite::Result<StoredSource> {
    Ok(StoredSource {
        username: row.get("username")?,
        path: row.get("path")?,
        slot_free: row.get("slot_free")?,
        upload_speed: row.get("upload_speed")?,
        queue_length: row.get("queue_length")?,
        tried_at: row.get("tried_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use karma_core::{DownloadRequest, DownloadState, DownloadUpdate};

    fn source(username: &str, slot_free: bool, queue_length: u32) -> StoredSource {
        StoredSource {
            username: username.into(),
            path: format!("{username}\\one.flac"),
            slot_free,
            upload_speed: 1,
            queue_length,
            tried_at: None,
        }
    }

    fn setup() -> (Store, DownloadId) {
        let store = Store::open_in_memory().unwrap();
        let request = DownloadRequest::new("alice", "M\\01 one.flac", "/dl/M");
        let id = store.add_download(&request).unwrap();
        store.expect_size(id, 100).unwrap();
        (store, id)
    }

    fn names(store: &Store, id: DownloadId) -> Vec<String> {
        let sources = store.sources(id).unwrap();
        sources.into_iter().map(|s| s.username).collect()
    }

    #[test]
    fn the_most_promising_first() {
        let (store, id) = setup();
        let found = [
            source("busy", false, 9),
            source("free", true, 0),
            source("short", false, 2),
        ];
        assert!(store.add_sources(id, &found).unwrap());
        assert!(!store.add_sources(id, &found).unwrap());
        assert_eq!(names(&store, id), ["free", "short", "busy"]);
        assert_eq!(store.download(id).unwrap().unwrap().sources, 3);
        // For a download that's gone.
        assert!(!store.add_sources(99, &found).unwrap());
    }

    #[test]
    fn switching_and_back() {
        let (store, id) = setup();
        store.add_sources(id, &[source("bob", true, 0)]).unwrap();
        assert_eq!(
            store.download(id).unwrap().unwrap().request.size,
            Some(100)
        );

        let d = store
            .switch_source(id, "bob", "bob\\one.flac")
            .unwrap()
            .unwrap();
        assert_eq!(d.request.username, "bob");
        assert_eq!(d.request.size, Some(100), "has to be the same file");
        assert_eq!(d.request.save_as.as_deref(), Some("01 one.flac"));
        assert_eq!(d.origin, Some(("alice".into(), "M\\01 one.flac".into())));
        assert_eq!(d.state, DownloadState::Waiting);
        // The one we gave up on is a source like any other, but comes last.
        store
            .add_sources(id, &[source("carol", false, 50)])
            .unwrap();
        assert_eq!(names(&store, id), ["carol", "alice"]);

        let d = store
            .switch_source(id, "alice", "M\\01 one.flac")
            .unwrap()
            .unwrap();
        assert_eq!((d.origin, d.request.size), (None, Some(100)));
        assert_eq!(d.request.save_as.as_deref(), Some("01 one.flac"));
    }

    #[test]
    fn blocked_users_are_excluded_from_sources() {
        let (store, id) = setup();
        store
            .add_sources(id, &[source("bob", true, 0), source("mallory", true, 0)])
            .unwrap();
        store
            .save_user(&crate::StoredUser {
                username: "mallory".into(),
                buddy: false,
                blocked: true,
                preferred: false,
                note: String::new(),
            })
            .unwrap();
        assert_eq!(names(&store, id), ["bob"]);
        assert_eq!(store.download(id).unwrap().unwrap().sources, 1);
        assert_eq!(store.delete_sources_for_user("mallory").unwrap(), 1);
    }

    #[test]
    fn late_news_about_an_old_source() {
        let (store, id) = setup();
        store.add_sources(id, &[source("bob", true, 0)]).unwrap();
        store.switch_source(id, "bob", "bob\\one.flac").unwrap();
        let news = |state| DownloadUpdate {
            id,
            username: "alice".into(),
            path: "M\\01 one.flac".into(),
            state,
        };
        store.record(&news(DownloadState::Offline)).unwrap();
        let state = || store.download(id).unwrap().unwrap().state;
        assert_eq!(state(), DownloadState::Waiting);
        // Except that it made it after all.
        let done = DownloadState::Completed {
            path: "/dl/M/01 one.flac".into(),
            size: 100,
        };
        store.record(&news(done.clone())).unwrap();
        assert_eq!(state(), done);
        assert_eq!(store.switch_source(id, "x", "y").unwrap(), None);
    }

    #[test]
    fn sources_go_with_their_download() {
        let (store, id) = setup();
        store.add_sources(id, &[source("bob", true, 0)]).unwrap();
        store.remove(id).unwrap();
        assert_eq!(store.source_count(id).unwrap(), 0);
    }
}
