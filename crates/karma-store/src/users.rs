//! Users we keep something about, and chat rooms we're in.

use rusqlite::{OptionalExtension, Row, params};

use crate::{Store, StoreError};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredUser {
    pub username: String,
    pub buddy: bool,
    pub blocked: bool,
    /// Their uploads come first.
    pub preferred: bool,
    pub note: String,
}

impl StoredUser {
    /// Whether there's nothing to remember.
    #[must_use]
    pub fn is_plain(&self) -> bool {
        !self.buddy && !self.blocked && !self.preferred && self.note.is_empty()
    }
}

impl Store {
    pub fn users(&self) -> Result<Vec<StoredUser>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT * FROM users ORDER BY username COLLATE NOCASE, username")?;
        let rows = stmt.query_map([], read_user)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn user(&self, username: &str) -> Result<StoredUser, StoreError> {
        let found = self
            .conn
            .query_row(
                "SELECT * FROM users WHERE username = ?1",
                [username],
                read_user,
            )
            .optional()?;
        Ok(found.unwrap_or_else(|| StoredUser {
            username: username.to_owned(),
            ..StoredUser::default()
        }))
    }

    /// Saves what we keep about a user, or forgets them if that's nothing.
    pub fn save_user(&self, user: &StoredUser) -> Result<(), StoreError> {
        if user.is_plain() {
            self.conn
                .execute("DELETE FROM users WHERE username = ?1", [&user.username])?;
        } else {
            self.conn.execute(
                "INSERT OR REPLACE INTO users (username, buddy, blocked, preferred, note)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    user.username,
                    user.buddy,
                    user.blocked,
                    user.preferred,
                    user.note
                ],
            )?;
        }
        Ok(())
    }

    /// Names of the chat rooms we're in.
    pub fn rooms(&self) -> Result<Vec<String>, StoreError> {
        let mut stmt = self.conn.prepare("SELECT name FROM rooms ORDER BY name")?;
        let rows = stmt.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn add_room(&self, name: &str) -> Result<(), StoreError> {
        self.conn
            .execute("INSERT OR IGNORE INTO rooms (name) VALUES (?1)", [name])?;
        Ok(())
    }

    pub fn remove_room(&self, name: &str) -> Result<bool, StoreError> {
        Ok(self
            .conn
            .execute("DELETE FROM rooms WHERE name = ?1", [name])?
            > 0)
    }
}

fn read_user(row: &Row<'_>) -> rusqlite::Result<StoredUser> {
    Ok(StoredUser {
        username: row.get("username")?,
        buddy: row.get("buddy")?,
        blocked: row.get("blocked")?,
        preferred: row.get("preferred")?,
        note: row.get("note")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_are_kept_while_there_is_something_to_keep() {
        let store = Store::open_in_memory().unwrap();
        let mut bob = store.user("bob").unwrap();
        assert!(bob.is_plain());
        bob.buddy = true;
        bob.note = "nice".into();
        store.save_user(&bob).unwrap();
        assert_eq!(store.user("bob").unwrap(), bob);
        assert_eq!(store.users().unwrap().len(), 1);
        bob.buddy = false;
        store.save_user(&bob).unwrap();
        assert_eq!(store.user("bob").unwrap().note, "nice");
        bob.note.clear();
        store.save_user(&bob).unwrap();
        assert_eq!(store.users().unwrap(), []);
    }

    #[test]
    fn rooms() {
        let store = Store::open_in_memory().unwrap();
        store.add_room("b").unwrap();
        store.add_room("a").unwrap();
        store.add_room("a").unwrap();
        assert_eq!(store.rooms().unwrap(), ["a", "b"]);
        assert!(store.remove_room("a").unwrap());
        assert!(!store.remove_room("a").unwrap());
    }
}
