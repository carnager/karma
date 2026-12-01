//! Chat rooms.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;

use karma_api as api;
use karma_core::Client;
use karma_proto::server::{JoinedRoom, RoomList, ServerRequest, ServerResponse};
use tracing::{debug, warn};

use super::{Daemon, DaemonError, lock, unix_now};

/// Messages kept per room.
const KEEP: usize = 500;

/// The list of rooms is asked for again after this many seconds.
const LIST_AGE: u64 = 60;

/// Longest room name the server takes.
const MAX_NAME: usize = 24;

#[derive(Default)]
pub(super) struct Rooms {
    ours: Mutex<BTreeMap<String, Room>>,
    /// Public rooms, biggest first, and when they were listed.
    list: Mutex<(Vec<api::RoomInfo>, u64)>,
    next_message: Mutex<u64>,
}

/// A room we're in, or will be once connected.
#[derive(Default)]
struct Room {
    joined: bool,
    users: BTreeSet<String>,
    messages: VecDeque<api::RoomMessage>,
    unread: u32,
    mentioned: bool,
}

impl Room {
    fn summary(&self, name: &str) -> api::Room {
        api::Room {
            name: name.to_owned(),
            joined: self.joined,
            users: u32::try_from(self.users.len()).unwrap_or(u32::MAX),
            unread: self.unread,
            mentioned: self.mentioned,
        }
    }
}

/// Whether `text` has `name` in it as a word of its own.
fn mentions(text: &str, name: &str) -> bool {
    let (text, name) = (text.to_lowercase(), name.to_lowercase());
    let part_of_word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    !name.is_empty()
        && text.match_indices(&name).any(|(at, found)| {
            !part_of_word(text[..at].chars().next_back())
                && !part_of_word(text[at + found.len()..].chars().next())
        })
}

impl Daemon {
    /// Loads which rooms we're in from the store.
    pub(super) fn load_rooms(&self) {
        match lock(&self.store).rooms() {
            Ok(names) => {
                let mut ours = lock(&self.rooms.ours);
                for name in names {
                    ours.entry(name).or_default();
                }
            }
            Err(error) => warn!(%error, "could not read the list of rooms"),
        }
    }

    /// Goes back into our rooms after connecting.
    pub(super) fn enter_rooms(&self, client: &Client) {
        for (room, state) in lock(&self.rooms.ours).iter_mut() {
            state.joined = false;
            state.users.clear();
            let _ = client.session().send(ServerRequest::JoinRoom {
                room: room.clone(),
                private: false,
            });
        }
    }

    /// Without a connection we're in no room.
    pub(super) fn rooms_closed(&self) {
        let summaries: Vec<api::Room> = lock(&self.rooms.ours)
            .iter_mut()
            .filter(|(_, room)| room.joined)
            .map(|(name, room)| {
                room.joined = false;
                room.users.clear();
                room.summary(name)
            })
            .collect();
        for room in summaries {
            self.publish(api::Event::Room(room));
        }
    }

    /// Rooms we're in.
    #[must_use]
    pub fn rooms(&self) -> Vec<api::Room> {
        lock(&self.rooms.ours)
            .iter()
            .map(|(name, room)| room.summary(name))
            .collect()
    }

    /// All public rooms, biggest first. Asks for a newer list if this one is
    /// old; a `rooms_listed` event tells when it's there.
    #[must_use]
    pub fn list_rooms(&self) -> Vec<api::RoomInfo> {
        let mut list = lock(&self.rooms.list);
        if unix_now().saturating_sub(list.1) > LIST_AGE
            && let Ok(client) = self.client()
        {
            list.1 = unix_now();
            let _ = client.session().send(ServerRequest::RoomList);
        }
        list.0.clone()
    }

    pub fn room(&self, name: &str) -> Result<api::RoomDetails, DaemonError> {
        let ours = lock(&self.rooms.ours);
        let room = ours.get(name).ok_or(DaemonError::NotFound("room"))?;
        Ok(api::RoomDetails {
            room: room.summary(name),
            users: room.users.iter().cloned().collect(),
            messages: room.messages.iter().cloned().collect(),
        })
    }

    pub fn join_room(&self, name: &str) -> Result<api::Room, DaemonError> {
        let name = name.trim();
        let fine = !name.is_empty()
            && name.len() <= MAX_NAME
            && name.chars().all(|c| c.is_ascii() && !c.is_ascii_control())
            && !name.contains("  ");
        if !fine {
            return Err(DaemonError::BadRequest(format!(
                "room names have 1 to {MAX_NAME} plain characters"
            )));
        }
        let client = self.client()?;
        lock(&self.store).add_room(name)?;
        let room = lock(&self.rooms.ours)
            .entry(name.to_owned())
            .or_default()
            .summary(name);
        if !room.joined {
            let _ = client.session().send(ServerRequest::JoinRoom {
                room: name.to_owned(),
                private: false,
            });
        }
        self.publish(api::Event::Room(room.clone()));
        Ok(room)
    }

    pub fn leave_room(&self, name: &str) -> Result<(), DaemonError> {
        lock(&self.store).remove_room(name)?;
        if lock(&self.rooms.ours).remove(name).is_none() {
            return Err(DaemonError::NotFound("room"));
        }
        if let Ok(client) = self.client() {
            let _ = client.session().send(ServerRequest::LeaveRoom {
                room: name.to_owned(),
            });
        }
        self.publish(api::Event::RoomLeft {
            room: name.to_owned(),
        });
        Ok(())
    }

    /// Says something. It shows up once the server passes it on.
    pub fn say(&self, name: &str, text: &str) -> Result<(), DaemonError> {
        let text = super::messages::sendable(text)?;
        let joined = lock(&self.rooms.ours).get(name).map(|r| r.joined);
        match joined {
            None => return Err(DaemonError::NotFound("room")),
            Some(false) => {
                return Err(DaemonError::Conflict("you aren't in that room yet".into()));
            }
            Some(true) => {}
        }
        self.client()?
            .session()
            .send(ServerRequest::SayChatroom {
                room: name.to_owned(),
                message: text,
            })
            .map_err(|_| DaemonError::NotConnected)
    }

    pub fn room_read(&self, name: &str) -> Result<(), DaemonError> {
        let summary = {
            let mut ours = lock(&self.rooms.ours);
            let room = ours.get_mut(name).ok_or(DaemonError::NotFound("room"))?;
            if room.unread == 0 && !room.mentioned {
                return Ok(());
            }
            room.unread = 0;
            room.mentioned = false;
            room.summary(name)
        };
        self.publish(api::Event::Room(summary));
        Ok(())
    }

    /// Takes server messages about rooms.
    pub(super) fn on_room(&self, message: ServerResponse) {
        match message {
            ServerResponse::JoinRoom(joined) => self.on_joined(joined),
            ServerResponse::LeaveRoom { room } => {
                // Not one we left ourselves, or it would be gone already.
                self.change_room(&room, |state| {
                    state.joined = false;
                    state.users.clear();
                });
            }
            ServerResponse::UserJoinedRoom { room, user } => {
                self.on_user(&room, &user.username, true);
            }
            ServerResponse::UserLeftRoom { room, username } => {
                self.on_user(&room, &username, false);
            }
            ServerResponse::SayChatroom {
                room,
                username,
                message,
            } => self.on_say(&room, username, &message),
            ServerResponse::RoomList(list) => self.on_room_list(list),
            _ => {}
        }
    }

    fn change_room(&self, name: &str, change: impl FnOnce(&mut Room)) -> bool {
        let summary = {
            let mut ours = lock(&self.rooms.ours);
            let Some(room) = ours.get_mut(name) else {
                return false;
            };
            change(room);
            room.summary(name)
        };
        self.publish(api::Event::Room(summary));
        true
    }

    fn on_joined(&self, joined: JoinedRoom) {
        let known = self.change_room(&joined.room, |room| {
            room.joined = true;
            room.users = joined.users.iter().map(|u| u.username.clone()).collect();
        });
        if !known {
            // Left again before the server got to it.
            debug!(room = joined.room, "leaving a room we don't want");
            if let Ok(client) = self.client() {
                let room = joined.room;
                let _ = client.session().send(ServerRequest::LeaveRoom { room });
            }
        }
    }

    fn on_user(&self, room: &str, username: &str, joined: bool) {
        {
            let mut ours = lock(&self.rooms.ours);
            let Some(state) = ours.get_mut(room) else {
                return;
            };
            let changed = if joined {
                state.users.insert(username.to_owned())
            } else {
                state.users.remove(username)
            };
            if !changed {
                return;
            }
        }
        self.publish(api::Event::RoomUser {
            room: room.to_owned(),
            username: username.to_owned(),
            joined,
        });
    }

    fn on_say(&self, name: &str, username: String, text: &str) {
        if self.is_blocked(&username) {
            return;
        }
        let own = &self.config.session.username;
        let message = api::RoomMessage {
            id: {
                let mut next = lock(&self.rooms.next_message);
                *next += 1;
                *next
            },
            username,
            text: text.chars().take(4096).collect(),
            at: unix_now(),
        };
        let theirs = message.username != *own;
        {
            let mut ours = lock(&self.rooms.ours);
            let Some(room) = ours.get_mut(name) else {
                return;
            };
            room.messages.push_back(message.clone());
            if room.messages.len() > KEEP {
                room.messages.pop_front();
            }
            if theirs {
                room.unread = room.unread.saturating_add(1);
                room.mentioned |= mentions(&message.text, own);
            }
        }
        self.publish(api::Event::RoomMessage {
            room: name.to_owned(),
            mentioned: theirs && mentions(&message.text, own),
            message,
        });
    }

    fn on_room_list(&self, list: RoomList) {
        let mut rooms: Vec<api::RoomInfo> = list
            .public
            .into_iter()
            .map(|r| api::RoomInfo {
                name: r.name,
                users: r.users,
            })
            .collect();
        rooms.sort_by(|a, b| b.users.cmp(&a.users).then_with(|| a.name.cmp(&b.name)));
        *lock(&self.rooms.list) = (rooms, unix_now());
        self.publish(api::Event::RoomsListed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentioning() {
        for text in ["hi Bob", "bob: you there?", "(BOB)", "bobby and bob"] {
            assert!(mentions(text, "bob"), "{text}");
        }
        for text in ["bobby", "kebob", "", "b o b"] {
            assert!(!mentions(text, "bob"), "{text}");
        }
        assert!(!mentions("anything", ""));
        // Lowercase letters of another length don't trip it up.
        assert!(mentions("İİİ bob", "bob"));
    }
}
