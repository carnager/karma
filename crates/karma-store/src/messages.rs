//! Private messages.

use rusqlite::{OptionalExtension, Row, params};

use crate::{Store, StoreError, now};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMessage {
    pub id: i64,
    /// Who the conversation is with.
    pub username: String,
    /// Whether we sent it.
    pub outgoing: bool,
    pub text: String,
    /// Unix time in seconds.
    pub at: i64,
    pub read: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredConversation {
    pub last: StoredMessage,
    pub unread: u32,
}

impl Store {
    /// Saves a message from `username`. The server repeats messages until
    /// they're acknowledged; `None` if this one is saved already.
    pub fn receive_message(
        &self,
        username: &str,
        server_id: u32,
        at: u32,
        text: &str,
    ) -> Result<Option<StoredMessage>, StoreError> {
        Ok(self
            .conn
            .query_row(
                "INSERT INTO messages (username, outgoing, text, at, read, server_id)
                 VALUES (?1, 0, ?2, ?3, 0, ?4)
                 ON CONFLICT DO NOTHING
                 RETURNING *",
                params![username, text, at, server_id],
                read_message,
            )
            .optional()?)
    }

    /// Saves a message we sent.
    pub fn sent_message(&self, username: &str, text: &str) -> Result<StoredMessage, StoreError> {
        Ok(self.conn.query_row(
            "INSERT INTO messages (username, outgoing, text, at, read)
             VALUES (?1, 1, ?2, ?3, 1)
             RETURNING *",
            params![username, text, now()],
            read_message,
        )?)
    }

    /// The users we have messages with, latest first.
    pub fn conversations(&self) -> Result<Vec<StoredConversation>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT m.*, c.unread FROM messages m
             JOIN (SELECT max(id) AS last, sum(read = 0) AS unread
                   FROM messages GROUP BY username) c ON c.last = m.id
             ORDER BY m.id DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(StoredConversation {
                last: read_message(row)?,
                unread: row.get("unread")?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The latest `limit` messages with a user, older than the message
    /// `before`; oldest first.
    pub fn messages(
        &self,
        username: &str,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<StoredMessage>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT * FROM messages WHERE username = ?1 AND id < ?2
             ORDER BY id DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![username, before.unwrap_or(i64::MAX), limit],
            read_message,
        )?;
        let mut messages: Vec<_> = rows.collect::<Result<_, _>>()?;
        messages.reverse();
        Ok(messages)
    }

    /// Returns whether anything was unread.
    pub fn mark_read(&self, username: &str) -> Result<bool, StoreError> {
        let changed = self.conn.execute(
            "UPDATE messages SET read = 1 WHERE username = ?1 AND read = 0",
            [username],
        )?;
        Ok(changed > 0)
    }

    /// Forgets all messages with a user. Returns whether there were any.
    pub fn remove_conversation(&self, username: &str) -> Result<bool, StoreError> {
        let removed = self
            .conn
            .execute("DELETE FROM messages WHERE username = ?1", [username])?;
        if removed > 0 {
            let _ = self.conn.pragma_update(None, "incremental_vacuum", 256);
        }
        Ok(removed > 0)
    }

    /// Keeps at most `keep` newest messages in `username`'s conversation,
    /// deleting older ones.
    pub fn prune_conversation(&self, username: &str, keep: usize) -> Result<usize, StoreError> {
        let keep = i64::try_from(keep).unwrap_or(i64::MAX);
        let removed = self.conn.execute(
            "DELETE FROM messages
             WHERE username = ?1
               AND id NOT IN (
                   SELECT id FROM messages WHERE username = ?1 ORDER BY id DESC LIMIT ?2
               )",
            params![username, keep],
        )?;
        Ok(removed)
    }
}

fn read_message(row: &Row<'_>) -> rusqlite::Result<StoredMessage> {
    Ok(StoredMessage {
        id: row.get("id")?,
        username: row.get("username")?,
        outgoing: row.get("outgoing")?,
        text: row.get("text")?,
        at: row.get("at")?,
        read: row.get("read")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::open_in_memory().unwrap()
    }

    #[test]
    fn repeated_messages_are_saved_once() {
        let store = store();
        let first = store.receive_message("bob", 7, 1000, "hi").unwrap();
        assert_eq!(first.unwrap().text, "hi");
        assert_eq!(store.receive_message("bob", 7, 1000, "hi").unwrap(), None);
        // Other messages may share one of their numbers.
        assert!(
            store
                .receive_message("eve", 7, 1000, "x")
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .receive_message("bob", 8, 1000, "y")
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .receive_message("bob", 7, 2000, "z")
                .unwrap()
                .is_some()
        );
        // Ours have no number, and may be the same.
        store.sent_message("bob", "yo").unwrap();
        store.sent_message("bob", "yo").unwrap();
        assert_eq!(store.messages("bob", None, 100).unwrap().len(), 5);
    }

    #[test]
    fn conversations_latest_first() {
        let store = store();
        assert_eq!(store.conversations().unwrap(), []);
        store.receive_message("bob", 1, 1, "a").unwrap();
        store.receive_message("bob", 2, 2, "b").unwrap();
        store.receive_message("eve", 3, 3, "c").unwrap();
        store.sent_message("bob", "d").unwrap();
        let list = store.conversations().unwrap();
        let summary: Vec<_> = list
            .iter()
            .map(|c| (c.last.username.as_str(), c.last.text.as_str(), c.unread))
            .collect();
        assert_eq!(summary, [("bob", "d", 2), ("eve", "c", 1)]);

        assert!(store.mark_read("bob").unwrap());
        assert!(!store.mark_read("bob").unwrap());
        assert_eq!(store.conversations().unwrap()[0].unread, 0);
        assert!(store.remove_conversation("bob").unwrap());
        assert!(!store.remove_conversation("bob").unwrap());
        assert_eq!(store.conversations().unwrap().len(), 1);
    }

    #[test]
    fn pages() {
        let store = store();
        for i in 0..5 {
            store.receive_message("bob", i, i, &i.to_string()).unwrap();
        }
        let texts = |messages: &[StoredMessage]| -> String {
            messages.iter().map(|m| m.text.as_str()).collect()
        };
        let latest = store.messages("bob", None, 2).unwrap();
        assert_eq!(texts(&latest), "34");
        let older = store.messages("bob", Some(latest[0].id), 10).unwrap();
        assert_eq!(texts(&older), "012");
    }
}
