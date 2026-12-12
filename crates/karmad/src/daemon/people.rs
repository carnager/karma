//! Buddies, blocked and preferred users.

use std::collections::HashMap;
use std::sync::Mutex;

use karma_api as api;
use karma_core::{Client, People};
use karma_proto::server::ServerResponse;
use karma_proto::types::UserStatus;
use karma_store::StoredUser;
use tracing::warn;

use super::{Daemon, DaemonError, lock};

/// Longest note, in characters.
const MAX_NOTE: usize = 2000;

#[derive(Default)]
pub(super) struct Known {
    users: Mutex<HashMap<String, StoredUser>>,
    /// What the server tells about users we watch.
    presence: Mutex<HashMap<String, Presence>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Presence {
    status: Option<api::Presence>,
    files: Option<u32>,
    upload_speed: Option<u32>,
}

impl Presence {
    fn update(&mut self, message: &ServerResponse) {
        let stats = match message {
            ServerResponse::WatchUser { user: None, .. } => {
                *self = Self::default();
                return;
            }
            ServerResponse::WatchUser {
                user: Some(user), ..
            } => {
                self.status = presence(user.status);
                user.stats
            }
            ServerResponse::UserStatus { status, .. } => {
                self.status = presence(*status);
                return;
            }
            ServerResponse::UserStats { stats, .. } => *stats,
            _ => return,
        };
        self.files = Some(stats.files);
        self.upload_speed = Some(stats.upload_speed);
    }
}

fn presence(status: UserStatus) -> Option<api::Presence> {
    match status {
        UserStatus::Offline => Some(api::Presence::Offline),
        UserStatus::Away => Some(api::Presence::Away),
        UserStatus::Online => Some(api::Presence::Online),
        UserStatus::Unknown(_) => None,
    }
}

impl Daemon {
    /// Loads who we know from the store.
    pub(super) fn load_people(&self) {
        match lock(&self.store).users() {
            Ok(users) => {
                *lock(&self.known.users) =
                    users.into_iter().map(|u| (u.username.clone(), u)).collect();
            }
            Err(error) => warn!(%error, "could not read the list of users"),
        }
    }

    pub(super) fn apply_people(&self, client: &Client) {
        let users = lock(&self.known.users);
        let names = |which: fn(&StoredUser) -> bool| {
            users
                .values()
                .filter(|u| which(u))
                .map(|u| u.username.clone())
                .collect()
        };
        let _ = client.set_people(People {
            blocked: names(|u| u.blocked),
            preferred: names(|u| u.preferred && !u.blocked),
            watched: names(|u| u.buddy),
        });
    }

    pub(super) fn is_blocked(&self, username: &str) -> bool {
        lock(&self.known.users)
            .get(username)
            .is_some_and(|u| u.blocked)
    }

    fn known_user(&self, user: &StoredUser) -> api::User {
        let presence = lock(&self.known.presence)
            .get(&user.username)
            .copied()
            .unwrap_or_default();
        api::User {
            username: user.username.clone(),
            buddy: user.buddy,
            blocked: user.blocked,
            preferred: user.preferred,
            note: user.note.clone(),
            presence: presence.status,
            files: presence.files,
            upload_speed: presence.upload_speed,
        }
    }

    /// Users we keep something about, by name.
    #[must_use]
    pub fn known_users(&self) -> Vec<api::User> {
        let mut users: Vec<StoredUser> = lock(&self.known.users).values().cloned().collect();
        users.sort_by_cached_key(|u| u.username.to_lowercase());
        users.iter().map(|u| self.known_user(u)).collect()
    }

    /// Changes what we keep about a user.
    pub fn update_user(
        &self,
        username: &str,
        update: &api::UserUpdate,
    ) -> Result<api::User, DaemonError> {
        let bad = |reason: &str| Err(DaemonError::BadRequest(reason.to_owned()));
        if username.trim().is_empty() {
            return bad("the username is empty");
        }
        if username == self.config.session.username {
            return bad("that's you");
        }
        let user = {
            let store = lock(&self.store);
            let mut user = store.user(username)?;
            if let Some(note) = &update.note {
                let note = note.trim();
                if note.chars().count() > MAX_NOTE {
                    return bad("the note is too long");
                }
                note.clone_into(&mut user.note);
            }
            user.buddy = update.buddy.unwrap_or(user.buddy);
            user.blocked = update.blocked.unwrap_or(user.blocked);
            user.preferred = update.preferred.unwrap_or(user.preferred);
            store.save_user(&user)?;
            if user.blocked {
                store.delete_sources_for_user(username)?;
            }
            user
        };
        if user.blocked {
            let mut searches = lock(&self.searches);
            for entry in searches.values_mut() {
                entry.results.retain(|r| r.username != username);
                entry.files = entry.results.iter().map(|r| r.files.len()).sum();
            }
        }
        {
            let mut users = lock(&self.known.users);
            if user.is_plain() {
                users.remove(username);
            } else {
                users.insert(username.to_owned(), user.clone());
            }
        }
        if !user.buddy {
            lock(&self.known.presence).remove(username);
        }
        if let Ok(client) = self.client() {
            self.apply_people(&client);
        }
        let user = self.known_user(&user);
        self.publish(api::Event::User(user.clone()));
        Ok(user)
    }

    /// The server tells about someone. Only buddies matter here.
    pub(super) fn on_presence(&self, message: &ServerResponse) {
        let (ServerResponse::WatchUser { username, .. }
        | ServerResponse::UserStatus { username, .. }
        | ServerResponse::UserStats { username, .. }) = message
        else {
            return;
        };
        let Some(user) = lock(&self.known.users)
            .get(username)
            .filter(|u| u.buddy)
            .cloned()
        else {
            return;
        };
        let changed = {
            let mut all = lock(&self.known.presence);
            let entry = all.entry(username.to_owned()).or_default();
            let before = *entry;
            entry.update(message);
            *entry != before
        };
        if changed {
            self.publish(api::Event::User(self.known_user(&user)));
        }
    }

    /// Without a connection we don't know who's there.
    pub(super) fn forget_presence(&self) {
        lock(&self.known.presence).clear();
        for user in self.known_users() {
            if user.buddy {
                self.publish(api::Event::User(user));
            }
        }
    }
}
