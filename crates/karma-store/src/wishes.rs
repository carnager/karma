//! The wishlist: searches repeated in the background, and what they found.

use rusqlite::{OptionalExtension, Row, params};

use crate::{Store, StoreError, now};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredWish {
    pub id: i64,
    pub query: String,
    pub lossless: bool,
    pub paused: bool,
    /// Unix time in seconds.
    pub created_at: i64,
    pub searched_at: Option<i64>,
    /// Users with results.
    pub users: u32,
    /// Users with results not looked at yet.
    pub fresh: u32,
}

/// What one user has for a wish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredWishResult {
    pub username: String,
    /// The result, in whatever form the caller saves it.
    pub result: String,
    /// When something new was last found, Unix time in seconds.
    pub found_at: i64,
    pub fresh: bool,
}

const WISH: &str = "SELECT w.*,
        (SELECT count(*) FROM wish_results r WHERE r.wish_id = w.id) AS users,
        (SELECT count(*) FROM wish_results r WHERE r.wish_id = w.id AND r.fresh) AS fresh
    FROM wishes w";

impl Store {
    /// Adds a wish; `None` if it's on the list already.
    pub fn add_wish(
        &self,
        query: &str,
        lossless: bool,
        paused: bool,
    ) -> Result<Option<StoredWish>, StoreError> {
        let added = self.conn.execute(
            "INSERT INTO wishes (query, lossless, paused, created_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT DO NOTHING",
            params![query, lossless, paused, now()],
        )?;
        if added == 0 {
            return Ok(None);
        }
        self.wish(self.conn.last_insert_rowid())
    }

    /// Every wish, oldest first.
    pub fn wishes(&self) -> Result<Vec<StoredWish>, StoreError> {
        let mut stmt = self.conn.prepare(&format!("{WISH} ORDER BY w.id"))?;
        let rows = stmt.query_map([], read_wish)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn wish(&self, id: i64) -> Result<Option<StoredWish>, StoreError> {
        Ok(self
            .conn
            .query_row(&format!("{WISH} WHERE w.id = ?1"), [id], read_wish)
            .optional()?)
    }

    /// The active wish that waits for its turn the longest.
    pub fn next_wish(&self) -> Result<Option<StoredWish>, StoreError> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "{WISH} WHERE NOT w.paused ORDER BY w.searched_at NULLS FIRST, w.id LIMIT 1"
                ),
                [],
                read_wish,
            )
            .optional()?)
    }

    /// Pauses or resumes background searching for a wish. Returns whether it existed.
    pub fn set_wish_paused(&self, id: i64, paused: bool) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "UPDATE wishes SET paused = ?2 WHERE id = ?1",
            params![id, paused],
        )?;
        Ok(changed > 0)
    }

    /// When any wish was last searched for.
    pub fn last_wish_search(&self) -> Result<Option<i64>, StoreError> {
        Ok(self
            .conn
            .query_row("SELECT max(searched_at) FROM wishes", [], |row| row.get(0))?)
    }

    /// Remembers that a wish is being searched for now.
    pub fn wish_searched(&self, id: i64) -> Result<(), StoreError> {
        self.conn.execute(
            "UPDATE wishes SET searched_at = ?2 WHERE id = ?1",
            params![id, now()],
        )?;
        Ok(())
    }

    /// Forgets a wish and its results. Returns whether it existed.
    pub fn remove_wish(&self, id: i64) -> Result<bool, StoreError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM wish_results WHERE wish_id = ?1", [id])?;
        let removed = tx.execute("DELETE FROM wishes WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(removed > 0)
    }

    /// The results of a wish, newest first.
    pub fn wish_results(&self, id: i64) -> Result<Vec<StoredWishResult>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT * FROM wish_results WHERE wish_id = ?1 ORDER BY found_at DESC, username",
        )?;
        let rows = stmt.query_map([id], read_result)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn wish_result(
        &self,
        id: i64,
        username: &str,
    ) -> Result<Option<StoredWishResult>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "SELECT * FROM wish_results WHERE wish_id = ?1 AND username = ?2",
                params![id, username],
                read_result,
            )
            .optional()?)
    }

    /// Saves what a user has for a wish. `fresh` results count as just
    /// found; others keep what they were. Nothing happens if the wish is
    /// gone.
    pub fn save_wish_result(
        &self,
        id: i64,
        username: &str,
        result: &str,
        fresh: bool,
    ) -> Result<(), StoreError> {
        self.conn.execute(
            "INSERT INTO wish_results (wish_id, username, result, found_at, fresh)
             SELECT id, ?2, ?3, ?4, ?5 FROM wishes WHERE id = ?1
             ON CONFLICT (wish_id, username) DO UPDATE SET
                 result = excluded.result,
                 found_at = CASE WHEN excluded.fresh THEN excluded.found_at ELSE found_at END,
                 fresh = fresh OR excluded.fresh",
            params![id, username, result, now(), fresh],
        )?;
        Ok(())
    }

    /// The results were looked at. Returns whether any were new.
    pub fn wish_seen(&self, id: i64) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "UPDATE wish_results SET fresh = 0 WHERE wish_id = ?1 AND fresh",
            [id],
        )?;
        Ok(changed > 0)
    }
}

fn read_wish(row: &Row<'_>) -> rusqlite::Result<StoredWish> {
    Ok(StoredWish {
        id: row.get("id")?,
        query: row.get("query")?,
        lossless: row.get("lossless")?,
        paused: row.get("paused")?,
        created_at: row.get("created_at")?,
        searched_at: row.get("searched_at")?,
        users: row.get("users")?,
        fresh: row.get("fresh")?,
    })
}

fn read_result(row: &Row<'_>) -> rusqlite::Result<StoredWishResult> {
    Ok(StoredWishResult {
        username: row.get("username")?,
        result: row.get("result")?,
        found_at: row.get("found_at")?,
        fresh: row.get("fresh")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wishes_take_turns() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.next_wish().unwrap(), None);
        assert_eq!(store.last_wish_search().unwrap(), None);
        let a = store.add_wish("some song", false, false).unwrap().unwrap();
        let b = store.add_wish("other song", true, false).unwrap().unwrap();
        let c = store.add_wish("bookmarked", false, true).unwrap().unwrap();
        assert_eq!(store.add_wish("Some Song", true, false).unwrap(), None);
        assert!(b.lossless && !b.paused && c.paused && a.searched_at.is_none());

        assert_eq!(store.next_wish().unwrap().unwrap().id, a.id);
        store.wish_searched(a.id).unwrap();
        assert_eq!(store.next_wish().unwrap().unwrap().id, b.id);
        store.wish_searched(b.id).unwrap();
        assert_eq!(
            store.next_wish().unwrap().unwrap().id,
            a.id,
            "paused wish is skipped"
        );
        assert!(store.last_wish_search().unwrap().is_some());

        assert!(store.set_wish_paused(c.id, false).unwrap());
        assert!(!store.set_wish_paused(9999, true).unwrap());
        assert_eq!(
            store.next_wish().unwrap().unwrap().id,
            c.id,
            "resumed unsearched wish comes next"
        );
        assert!(store.set_wish_paused(a.id, true).unwrap());
        assert!(store.set_wish_paused(b.id, true).unwrap());
        assert!(store.set_wish_paused(c.id, true).unwrap());
        assert_eq!(store.next_wish().unwrap(), None);

        assert!(store.remove_wish(a.id).unwrap());
        assert!(!store.remove_wish(a.id).unwrap());
        assert_eq!(store.wishes().unwrap().len(), 2);
        // Numbers aren't used again: old results can't end up elsewhere.
        store.remove_wish(b.id).unwrap();
        store.remove_wish(c.id).unwrap();
        assert!(store.add_wish("third", false, false).unwrap().unwrap().id > c.id);
    }

    #[test]
    fn results() {
        let store = Store::open_in_memory().unwrap();
        let id = store
            .add_wish("some song", false, false)
            .unwrap()
            .unwrap()
            .id;
        store.save_wish_result(id, "bob", "one", true).unwrap();
        store.save_wish_result(id, "eve", "two", true).unwrap();
        let wish = store.wish(id).unwrap().unwrap();
        assert_eq!((wish.users, wish.fresh), (2, 2));

        assert!(store.wish_seen(id).unwrap());
        assert!(!store.wish_seen(id).unwrap());
        store.save_wish_result(id, "bob", "same", false).unwrap();
        assert_eq!(store.wish(id).unwrap().unwrap().fresh, 0);
        store.save_wish_result(id, "bob", "more", true).unwrap();
        store.save_wish_result(id, "bob", "more!", false).unwrap();
        let bob = store.wish_result(id, "bob").unwrap().unwrap();
        assert!(bob.fresh, "still not looked at");
        assert_eq!(bob.result, "more!");

        store.remove_wish(id).unwrap();
        assert_eq!(store.wish_results(id).unwrap(), []);
        // A late answer.
        store.save_wish_result(id, "bob", "late", true).unwrap();
        assert_eq!(store.wish_results(id).unwrap(), []);
    }
}
