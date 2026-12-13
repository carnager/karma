//! Inspection of the daemon's scheduled background timers.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use karma_api as api;

use super::wishes::DEFAULT_INTERVAL;
use super::{Daemon, DaemonError, lock, unix_now};

const UPCOMING_WISH_LIMIT: usize = 10;

#[derive(Default)]
pub(super) struct Timers {
    share_rescan_at: Mutex<Option<u64>>,
    share_settling: AtomicBool,
    port_mapping: Mutex<Option<(u64, &'static str)>>,
    source_check_at: Mutex<Option<u64>>,
    reconnect_at: Mutex<Option<u64>>,
}

impl Timers {
    pub(super) fn set_share_rescan(&self, at: Option<u64>, settling: bool) {
        self.share_settling.store(settling, Ordering::Relaxed);
        *lock(&self.share_rescan_at) = at;
    }

    pub(super) fn set_port_mapping(&self, next: Option<(u64, &'static str)>) {
        *lock(&self.port_mapping) = next;
    }

    pub(super) fn set_source_check(&self, at: Option<u64>) {
        *lock(&self.source_check_at) = at;
    }

    pub(super) fn set_reconnect(&self, at: Option<u64>) {
        *lock(&self.reconnect_at) = at;
    }
}

impl Daemon {
    /// Snapshot of scheduled background timers and the upcoming wishlist rotation.
    pub fn timers(&self) -> Result<api::Timers, DaemonError> {
        let now = unix_now();
        let connected = self.client().is_ok();

        let (all_wishes, last_wish_search) = {
            let store = lock(&self.store);
            (store.wishes()?, store.last_wish_search()?)
        };
        let mut active = Vec::new();
        let mut paused_wishes: u32 = 0;
        for w in all_wishes {
            if w.paused {
                paused_wishes = paused_wishes.saturating_add(1);
            } else {
                active.push(w);
            }
        }
        // Matches Store::next_wish(): ORDER BY searched_at NULLS FIRST, id.
        active.sort_by_key(|w| (w.searched_at.is_some(), w.searched_at, w.id));
        let active_wishes = u32::try_from(active.len()).unwrap_or(u32::MAX);

        let server_interval = *lock(&self.wishes.interval);
        let interval = server_interval.unwrap_or(DEFAULT_INTERVAL);
        let interval_secs = interval.as_secs();

        let first_wish_at = if connected && !active.is_empty() {
            let since = last_wish_search
                .and_then(|last| u64::try_from(last).ok())
                .and_then(|last| now.checked_sub(last))
                .map_or(interval, Duration::from_secs);
            let wait = interval.checked_sub(since).unwrap_or(Duration::ZERO);
            Some(now.saturating_add(wait.as_secs()))
        } else {
            None
        };

        let wishlist_detail = if !connected {
            "waiting for connection".to_owned()
        } else if let Some(next) = active.first() {
            format!("next: {}", next.query)
        } else if paused_wishes > 0 {
            "all wishes paused".to_owned()
        } else {
            "no wishes".to_owned()
        };

        let upcoming_wishes = active
            .iter()
            .take(UPCOMING_WISH_LIMIT)
            .enumerate()
            .map(|(idx, w)| {
                let offset = u64::try_from(idx)
                    .unwrap_or(u64::MAX)
                    .saturating_mul(interval_secs);
                api::ScheduledWish {
                    id: w.id,
                    query: w.query.clone(),
                    next_at: first_wish_at.map(|base| base.saturating_add(offset)),
                    searched_at: w.searched_at.and_then(|t| u64::try_from(t).ok()),
                }
            })
            .collect();

        let mut timers = vec![
            api::Timer {
                id: "wishlist".to_owned(),
                name: "Wishlist search".to_owned(),
                next_at: first_wish_at,
                interval_secs: Some(interval_secs),
                detail: wishlist_detail,
            },
            self.share_rescan_timer(),
            self.port_mapping_timer(connected),
            self.source_switching_timer(),
        ];

        if let Some(reconnect_at) = *lock(&self.timers.reconnect_at) {
            timers.push(api::Timer {
                id: "reconnect".to_owned(),
                name: "Server reconnect".to_owned(),
                next_at: Some(reconnect_at),
                interval_secs: None,
                detail: "automatic backoff".to_owned(),
            });
        }

        Ok(api::Timers {
            now,
            timers,
            wishlist_interval_secs: interval_secs,
            wishlist_interval_from_server: server_interval.is_some(),
            active_wishes,
            paused_wishes,
            upcoming_wishes,
        })
    }

    fn share_rescan_timer(&self) -> api::Timer {
        let has_shares = !lock(&self.paths).shares.is_empty();
        let share_settling = self.timers.share_settling.load(Ordering::Relaxed);
        let share_every = self.config.share_watch.every.map(|d| d.as_secs());
        let detail = if !has_shares {
            "no shared folders"
        } else if share_settling {
            "settling file changes"
        } else if self.config.share_watch.live {
            "periodic fallback (live watcher active)"
        } else if share_every.is_some() {
            "periodic scan"
        } else {
            "manual only"
        };
        api::Timer {
            id: "share_rescan".to_owned(),
            name: "Share rescan".to_owned(),
            next_at: has_shares
                .then(|| *lock(&self.timers.share_rescan_at))
                .flatten(),
            interval_secs: share_every,
            detail: detail.to_owned(),
        }
    }

    fn port_mapping_timer(&self, connected: bool) -> api::Timer {
        let pm = *lock(&self.timers.port_mapping);
        let detail = match pm {
            Some((_, "renew")) => "lease renewal",
            Some((_, "retry")) => "retry after failure",
            Some((_, other)) => other,
            None if !self.ports.is_enabled() => "disabled",
            None if !connected => "waiting for connection",
            None => "in progress",
        };
        api::Timer {
            id: "port_mapping".to_owned(),
            name: "Port forwarding".to_owned(),
            next_at: pm.map(|(at, _)| at),
            interval_secs: None,
            detail: detail.to_owned(),
        }
    }

    fn source_switching_timer(&self) -> api::Timer {
        let enabled = self.sources.is_enabled();
        let waiting = self.sources.waiting_count();
        let detail = if !enabled {
            "disabled".to_owned()
        } else if waiting == 0 {
            "no waiting downloads".to_owned()
        } else if waiting == 1 {
            "watching 1 waiting download".to_owned()
        } else {
            format!("watching {waiting} waiting downloads")
        };
        api::Timer {
            id: "source_switching".to_owned(),
            name: "Source switching".to_owned(),
            next_at: enabled
                .then(|| *lock(&self.timers.source_check_at))
                .flatten(),
            interval_secs: Some(self.config.patience.tick.as_secs()),
            detail,
        }
    }
}
