//! Keeping transfers below a total speed.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::Instant;

/// Total transfer speeds, in bytes per second; `None` for no limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpeedLimits {
    pub down: Option<u64>,
    pub up: Option<u64>,
}

/// One direction's limit, shared by all its transfers. They take turns: each
/// piece moved pushes back when the next one may be.
pub(crate) struct Limiter {
    rate: watch::Sender<Option<u64>>,
    /// When everything moved so far has been paid for.
    next: Mutex<Option<Instant>>,
}

impl Default for Limiter {
    fn default() -> Self {
        Self {
            rate: watch::Sender::new(None),
            next: Mutex::new(None),
        }
    }
}

impl Limiter {
    /// Changes the limit, for running transfers too.
    pub(crate) fn set(&self, rate: Option<u64>) {
        let rate = rate.filter(|r| *r > 0);
        self.rate.send_if_modified(|current| {
            let changed = *current != rate;
            *current = rate;
            changed
        });
        *self.next.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// How much to move at once, at most `max`: little pieces at low speeds,
    /// so transfers keep moving.
    pub(crate) fn piece(&self, max: usize) -> usize {
        match *self.rate.borrow() {
            Some(rate) => usize::try_from(rate / 8)
                .unwrap_or(max)
                .clamp(1024.min(max), max),
            None => max,
        }
    }

    /// Waits until `bytes` that were just moved are paid for.
    pub(crate) async fn moved(&self, bytes: usize) {
        let mut rate = self.rate.subscribe();
        let Some(limit) = *rate.borrow_and_update() else {
            return;
        };
        #[allow(clippy::cast_precision_loss, reason = "speeds needn't be exact")]
        let cost = Duration::from_secs_f64(bytes as f64 / limit as f64);
        let until = {
            let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            let until = next.map_or(now, |next| next.max(now)) + cost;
            *next = Some(until);
            until
        };
        tokio::select! {
            () = tokio::time::sleep_until(until) => {}
            // A new limit: what was owed under the old one doesn't count.
            _ = rate.changed() => {}
        }
    }
}

/// Both directions.
#[derive(Default)]
pub(crate) struct Limiters {
    pub(crate) down: Limiter,
    pub(crate) up: Limiter,
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn transfers_share_the_limit() {
        let limiter = Arc::new(Limiter::default());
        limiter.set(Some(100_000));
        let start = Instant::now();
        let transfers: Vec<_> = (0..4)
            .map(|_| {
                let limiter = Arc::clone(&limiter);
                tokio::spawn(async move {
                    for _ in 0..10 {
                        limiter.moved(10_000).await;
                    }
                })
            })
            .collect();
        for transfer in transfers {
            transfer.await.unwrap();
        }
        // 400 kB at 100 kB/s.
        let took = start.elapsed().as_secs_f64();
        assert!((3.9..4.1).contains(&took), "{took}");
    }

    #[tokio::test(start_paused = true)]
    async fn time_without_transfers_is_not_saved_up() {
        let limiter = Limiter::default();
        limiter.set(Some(1000));
        limiter.moved(1000).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        let start = Instant::now();
        limiter.moved(2000).await;
        assert_eq!(start.elapsed().as_secs(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn changes_apply_at_once() {
        let limiter = Arc::new(Limiter::default());
        limiter.set(Some(1));
        let start = Instant::now();
        let slow = {
            let limiter = Arc::clone(&limiter);
            tokio::spawn(async move { limiter.moved(1_000_000).await })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        limiter.set(None);
        slow.await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        limiter.moved(usize::MAX).await;
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn pieces() {
        let limiter = Limiter::default();
        assert_eq!(limiter.piece(65_536), 65_536);
        for (rate, piece) in [(8, 1024), (80_000, 10_000), (10_000_000, 65_536)] {
            limiter.set(Some(rate));
            assert_eq!(limiter.piece(65_536), piece);
        }
        limiter.set(Some(0));
        assert_eq!(limiter.piece(65_536), 65_536, "zero is no limit");
    }
}
