//! Private messages.

use karma_api as api;
use karma_proto::server::ServerRequest;
use karma_store::StoredMessage;
use tracing::{debug, warn};

use super::{Daemon, DaemonError, lock};

/// Longest message we send, in bytes.
const MAX_SENT: usize = 4096;

/// Longest message we keep, in UTF-8 bytes.
const MAX_KEPT_BYTES: usize = 4096;

/// Maximum stored private messages kept per conversation.
const MAX_MESSAGES_PER_CONVERSATION: usize = 5_000;

/// Messages per page.
const PAGE: u32 = 200;

/// How some clients ask which client we are. Nothing for people to read.
const VERSION_QUERY: &str = "\u{1}VERSION\u{1}";

/// A message the way it's sent: a single line, not too long.
pub(super) fn sendable(text: &str) -> Result<String, DaemonError> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = text.replace(char::is_control, "");
    if text.is_empty() {
        return Err(DaemonError::BadRequest("the message is empty".into()));
    }
    if text.len() > MAX_SENT {
        return Err(DaemonError::BadRequest("the message is too long".into()));
    }
    Ok(text)
}

fn message(m: StoredMessage) -> api::Message {
    api::Message {
        id: m.id,
        username: m.username,
        outgoing: m.outgoing,
        text: m.text,
        at: u64::try_from(m.at).unwrap_or(0),
        read: m.read,
    }
}

impl Daemon {
    pub fn conversations(&self) -> Result<Vec<api::Conversation>, DaemonError> {
        let stored = lock(&self.store).conversations()?;
        Ok(stored
            .into_iter()
            .map(|c| api::Conversation {
                username: c.last.username.clone(),
                last: message(c.last),
                unread: c.unread,
            })
            .collect())
    }

    pub fn messages(
        &self,
        username: &str,
        before: Option<i64>,
    ) -> Result<Vec<api::Message>, DaemonError> {
        let stored = lock(&self.store).messages(username, before, PAGE)?;
        Ok(stored.into_iter().map(message).collect())
    }

    /// Sends a message. The server keeps it for users who are offline.
    pub fn send_message(&self, username: &str, text: &str) -> Result<api::Message, DaemonError> {
        let bad = |reason: &str| Err(DaemonError::BadRequest(reason.to_owned()));
        if username.trim().is_empty() {
            return bad("the username is empty");
        }
        if username == self.config.session.username {
            return bad("that's you");
        }
        let text = sendable(text)?;
        let request = ServerRequest::MessageUser {
            username: username.to_owned(),
            message: text.clone(),
        };
        self.client()?
            .session()
            .send(request)
            .map_err(|_| DaemonError::NotConnected)?;
        let sent = message(lock(&self.store).sent_message(username, &text)?);
        self.publish(api::Event::Message(sent.clone()));
        Ok(sent)
    }

    pub fn mark_read(&self, username: &str) -> Result<(), DaemonError> {
        if lock(&self.store).mark_read(username)? {
            self.publish(api::Event::ConversationRead {
                username: username.to_owned(),
            });
        }
        Ok(())
    }

    pub fn remove_conversation(&self, username: &str) -> Result<(), DaemonError> {
        if !lock(&self.store).remove_conversation(username)? {
            return Err(DaemonError::NotFound("conversation"));
        }
        self.publish(api::Event::ConversationRemoved {
            username: username.to_owned(),
        });
        Ok(())
    }

    /// The server delivers a message, and repeats it until we acknowledge it.
    pub(super) fn on_message(&self, id: u32, at: u32, username: &str, text: &str) {
        if text == VERSION_QUERY {
            debug!(username, "ignoring a version query");
        } else if self.is_blocked(username) {
            debug!(username, "ignoring a message from a blocked user");
        } else {
            let text = truncate_utf8(text, MAX_KEPT_BYTES);
            let saved = {
                let store = lock(&self.store);
                let saved = store.receive_message(username, id, at, text);
                if matches!(saved, Ok(Some(_))) {
                    let _ = store.prune_conversation(username, MAX_MESSAGES_PER_CONVERSATION);
                }
                saved
            };
            match saved {
                Ok(Some(saved)) => self.publish(api::Event::Message(message(saved))),
                Ok(None) => debug!(username, "the server repeated a message"),
                Err(error) => {
                    // Not acknowledged, so the server delivers it again.
                    warn!(%error, "could not save a message");
                    return;
                }
            }
        }
        if let Ok(client) = self.client() {
            let _ = client.session().send(ServerRequest::MessageAcked { id });
        }
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    let mut end = s.len().min(max_bytes);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
