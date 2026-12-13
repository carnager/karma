//! The wishlist: searches repeated in the background.
//!
//! The server sets the pace: one wish is searched for per interval, usually
//! twelve minutes, in turn.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use karma_api as api;
use karma_store::StoredWish;
use tokio::sync::Notify;
use tracing::{debug, warn};

use super::{Daemon, DaemonError, lock, unix_now};

/// Pace if the server doesn't set one.
pub(super) const DEFAULT_INTERVAL: Duration = Duration::from_mins(12);

/// Minimum wishlist interval we accept from the server so a hostile or buggy
/// server cannot drive a tight wishlist search loop.
const MIN_WISH_INTERVAL: Duration = Duration::from_secs(60);

/// Users kept per wish.
const MAX_USERS: u32 = 300;

/// Files kept per user and wish.
const MAX_FILES: usize = 300;

/// Maximum UTF-8 byte length of a file path stored in a wish result.
const MAX_PATH_BYTES: usize = 1024;

/// Maximum serialized JSON byte size for one `(wish_id, username)` row.
const MAX_RESULT_JSON_BYTES: usize = 256 * 1024;

const LOSSLESS: [&str; 9] = [
    "flac", "wav", "ape", "wv", "aiff", "aif", "alac", "dsf", "dff",
];

#[derive(Default)]
pub(super) struct Wishes {
    /// Which wish a running search is for, by its token.
    searches: Mutex<HashMap<u32, i64>>,
    pub(super) interval: Mutex<Option<Duration>>,
    /// Something changed that may make a search due.
    poke: Notify,
}

fn wish(w: StoredWish) -> api::Wish {
    let time = |t: i64| u64::try_from(t).unwrap_or(0);
    api::Wish {
        id: w.id,
        query: w.query,
        lossless: w.lossless,
        paused: w.paused,
        created_at: time(w.created_at),
        searched_at: w.searched_at.map(time),
        users: w.users,
        fresh: w.fresh,
    }
}

fn is_lossless(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| LOSSLESS.iter().any(|l| ext.eq_ignore_ascii_case(l)))
}

/// Adds what's new in `new` to the `known` files. Returns whether anything
/// was.
fn merge(known: Vec<api::File>, new: &mut Vec<api::File>) -> bool {
    let mut paths: HashSet<String> = known.iter().map(|f| f.path.clone()).collect();
    let before = paths.len();
    new.retain(|f| paths.insert(f.path.clone()));
    let grown = paths.len() > before && before < MAX_FILES;
    let mut all = known;
    all.append(new);
    all.truncate(MAX_FILES);
    *new = all;
    grown
}

impl Daemon {
    pub fn wishes(&self) -> Result<Vec<api::Wish>, DaemonError> {
        let stored = lock(&self.store).wishes()?;
        Ok(stored.into_iter().map(wish).collect())
    }

    /// Adds a wish, and searches for it right away if we're connected and it
    /// isn't paused.
    pub fn add_wish(&self, new: &api::NewWish) -> Result<api::Wish, DaemonError> {
        let query = new.query.split_whitespace().collect::<Vec<_>>().join(" ");
        if query.is_empty() {
            return Err(DaemonError::BadRequest("the search query is empty".into()));
        }
        let added = lock(&self.store).add_wish(&query, new.lossless, new.paused)?;
        let Some(added) = added else {
            return Err(DaemonError::Conflict(
                "that's on the wishlist already".into(),
            ));
        };
        if !new.paused {
            if let Ok(client) = self.client() {
                self.start_wish(added.id, || client.search(&query).ok())?;
            }
            self.wishes.poke.notify_one();
        }
        self.publish_wish(added.id)
            .and_then(|wish| wish.ok_or(DaemonError::NotFound("wish")))
    }

    /// Updates a wish (e.g. pauses or resumes background searching).
    pub fn update_wish(&self, id: i64, update: &api::WishUpdate) -> Result<api::Wish, DaemonError> {
        if let Some(paused) = update.paused {
            if paused {
                lock(&self.wishes.searches).retain(|_, wish| *wish != id);
            }
            if !lock(&self.store).set_wish_paused(id, paused)? {
                return Err(DaemonError::NotFound("wish"));
            }
            if !paused {
                self.wishes.poke.notify_one();
            }
        }
        self.publish_wish(id)
            .and_then(|wish| wish.ok_or(DaemonError::NotFound("wish")))
    }

    pub fn remove_wish(&self, id: i64) -> Result<(), DaemonError> {
        lock(&self.wishes.searches).retain(|_, wish| *wish != id);
        if !lock(&self.store).remove_wish(id)? {
            return Err(DaemonError::NotFound("wish"));
        }
        self.publish(api::Event::WishRemoved { id });
        Ok(())
    }

    pub fn wish_results(&self, id: i64) -> Result<api::WishResults, DaemonError> {
        let store = lock(&self.store);
        let found = store.wish(id)?.ok_or(DaemonError::NotFound("wish"))?;
        let results = store
            .wish_results(id)?
            .into_iter()
            .filter_map(|r| {
                Some(api::WishResult {
                    result: serde_json::from_str(&r.result).ok()?,
                    found_at: u64::try_from(r.found_at).unwrap_or(0),
                    fresh: r.fresh,
                })
            })
            .collect();
        Ok(api::WishResults {
            wish: wish(found),
            results,
        })
    }

    /// The results were looked at.
    pub fn wish_seen(&self, id: i64) -> Result<(), DaemonError> {
        let changed = lock(&self.store).wish_seen(id)?;
        if changed {
            self.publish_wish(id)?;
        }
        Ok(())
    }

    /// Tells clients about a wish as it is now.
    fn publish_wish(&self, id: i64) -> Result<Option<api::Wish>, DaemonError> {
        let Some(found) = lock(&self.store).wish(id)? else {
            return Ok(None);
        };
        let found = wish(found);
        self.publish(api::Event::Wish(found.clone()));
        Ok(Some(found))
    }

    /// Starts a search whose answers are for this wish.
    fn start_wish(&self, id: i64, search: impl FnOnce() -> Option<u32>) -> Result<(), DaemonError> {
        {
            // Held until it's listed, so no answer can come in before that.
            let mut searches = lock(&self.wishes.searches);
            let Some(token) = search() else {
                return Ok(());
            };
            searches.retain(|_, wish| *wish != id);
            searches.insert(token, id);
        }
        lock(&self.store).wish_searched(id)?;
        Ok(())
    }

    /// A new connection: tokens start over, and the server tells its pace.
    pub(super) fn wishes_connected(&self) {
        lock(&self.wishes.searches).clear();
        *lock(&self.wishes.interval) = None;
        self.wishes.poke.notify_one();
    }

    pub(super) fn set_wish_interval(&self, seconds: u32) {
        if seconds > 0 {
            let floor = if self.config.session.allow_private_peers {
                Duration::from_secs(1)
            } else {
                MIN_WISH_INTERVAL
            };
            let interval = Duration::from_secs(seconds.into()).max(floor);
            *lock(&self.wishes.interval) = Some(interval);
            self.wishes.poke.notify_one();
        }
    }

    /// Takes an answer if it's to a wish. Returns whether it was.
    pub(super) fn on_wish_result(&self, token: u32, result: &api::SearchResult) -> bool {
        let Some(id) = lock(&self.wishes.searches).get(&token).copied() else {
            return false;
        };
        match self.keep_wish_result(id, result.clone()) {
            Ok(true) => {
                let _ = self.publish_wish(id);
            }
            Ok(false) => {}
            Err(error) => warn!(%error, "could not save a wishlist result"),
        }
        true
    }

    /// Saves a result. Returns whether it has anything new.
    fn keep_wish_result(
        &self,
        id: i64,
        mut result: api::SearchResult,
    ) -> Result<bool, DaemonError> {
        if result.username == self.config.session.username || self.is_blocked(&result.username) {
            return Ok(false);
        }
        result.files.retain(|f| f.path.len() <= MAX_PATH_BYTES);
        result.files.truncate(MAX_FILES);
        if result.files.is_empty() {
            return Ok(false);
        }
        let store = lock(&self.store);
        let Some(wish) = store.wish(id)? else {
            return Ok(false);
        };
        if wish.paused {
            return Ok(false);
        }
        if wish.lossless {
            result.files.retain(|f| is_lossless(&f.path));
        }
        if result.files.is_empty() {
            return Ok(false);
        }
        let known = store.wish_result(id, &result.username)?;
        if known.is_none() && wish.users >= MAX_USERS {
            return Ok(false);
        }
        let had_row = known.is_some();
        let files = known
            .and_then(|k| serde_json::from_str::<api::SearchResult>(&k.result).ok())
            .map(|k| k.files)
            .unwrap_or_default();
        if had_row && files.len() >= MAX_FILES {
            return Ok(false);
        }
        let fresh = merge(files, &mut result.files);
        if had_row && !fresh {
            return Ok(false);
        }
        let json =
            serde_json::to_string(&result).map_err(|e| DaemonError::BadRequest(e.to_string()))?;
        if json.len() > MAX_RESULT_JSON_BYTES {
            return Ok(false);
        }
        store.save_wish_result(id, &result.username, &json, fresh)?;
        Ok(fresh)
    }

    /// Searches for one wish per interval.
    pub(super) async fn search_wishes(self: Arc<Self>) {
        loop {
            let wait = match self.search_next_wish() {
                Ok(wait) => wait,
                Err(error) => {
                    debug!(%error, "no wishlist search");
                    None
                }
            };
            tokio::select! {
                () = tokio::time::sleep(wait.unwrap_or(DEFAULT_INTERVAL)) => {}
                () = self.wishes.poke.notified() => {}
            }
        }
    }

    /// Searches if it's time. Returns how long to wait for the next time;
    /// `None` if there's nothing to wait for.
    fn search_next_wish(&self) -> Result<Option<Duration>, DaemonError> {
        let Ok(client) = self.client() else {
            return Ok(None);
        };
        let (next, last) = {
            let store = lock(&self.store);
            (store.next_wish()?, store.last_wish_search()?)
        };
        let Some(next) = next else {
            return Ok(None);
        };
        let interval = lock(&self.wishes.interval).unwrap_or(DEFAULT_INTERVAL);
        // A last search in the future means the clock was changed.
        let since = last
            .and_then(|last| u64::try_from(last).ok())
            .and_then(|last| unix_now().checked_sub(last))
            .map_or(interval, Duration::from_secs);
        if let Some(wait) = interval.checked_sub(since)
            && !wait.is_zero()
        {
            return Ok(Some(wait));
        }
        debug!(query = next.query, "searching for a wish");
        self.start_wish(next.id, || client.wishlist_search(&next.query).ok())?;
        self.publish_wish(next.id)?;
        Ok(Some(interval))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> api::File {
        api::File {
            path: path.into(),
            size: 1,
            bitrate: None,
            duration: None,
            vbr: None,
            sample_rate: None,
            bit_depth: None,
        }
    }

    #[test]
    fn merging() {
        let mut new = vec![file("a"), file("b"), file("b")];
        assert!(merge(vec![file("a")], &mut new));
        assert_eq!(new, [file("a"), file("b")]);
        // Nothing new, and files that went missing stay.
        let mut new = vec![file("b")];
        assert!(!merge(vec![file("a"), file("b")], &mut new));
        assert_eq!(new.len(), 2);
        // Full: what doesn't fit isn't news.
        let full: Vec<_> = (0..MAX_FILES).map(|i| file(&i.to_string())).collect();
        let mut new = vec![file("x")];
        assert!(!merge(full, &mut new));
        assert_eq!(new.len(), MAX_FILES);
    }

    #[test]
    fn lossless_files() {
        assert!(is_lossless("Music\\x.FLAC"));
        assert!(!is_lossless("Music\\flac\\x.mp3"));
        assert!(!is_lossless("flac"));
    }
}
