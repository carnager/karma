//! The limit on open files. Every peer connection is one, and a search brings
//! thousands of peers, while the usual limit is 1024.

use karma_core::session::DEFAULT_MAX_PENDING_PEERS;
use tracing::warn;

/// What we raise the limit to, if allowed.
const WANTED: u64 = 65_536;

/// With fewer files than this, the connection limits have to shrink.
const ENOUGH: u64 = 8192;

/// Connection limits that fit the number of files we may open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_peer_connections: usize,
    pub max_pending_peers: usize,
}

/// Raises the limit on open files as far as needed and allowed, and returns
/// the new one; `None` if there is no limit.
#[cfg(unix)]
pub fn raise() -> Option<u64> {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let Rlimit { current, maximum } = getrlimit(Resource::Nofile);
    let current = current?;
    let target = maximum.map_or(WANTED, |max| max.min(WANTED));
    if target <= current {
        return Some(current);
    }
    let raised = Rlimit {
        current: Some(target),
        maximum,
    };
    match setrlimit(Resource::Nofile, raised) {
        Ok(()) => Some(target),
        Err(error) => {
            warn!(%error, current, "could not raise the limit on open files");
            Some(current)
        }
    }
}

#[cfg(not(unix))]
pub fn raise() -> Option<u64> {
    None
}

/// Fits the wanted number of peer connections to the limit on open files.
/// Half of it is left for connections being set up, transfers and files.
#[must_use]
pub fn limits(open_files: Option<u64>, max_peer_connections: usize) -> Limits {
    let wanted = Limits {
        max_peer_connections,
        max_pending_peers: DEFAULT_MAX_PENDING_PEERS,
    };
    let Some(files) = open_files else {
        return wanted;
    };
    // Replaced connections may double the open ones for a moment.
    let needed = 4 * max_peer_connections as u64;
    if files >= ENOUGH && files >= needed {
        return wanted;
    }
    let files = usize::try_from(files).unwrap_or(usize::MAX);
    let limits = Limits {
        max_peer_connections: max_peer_connections.min((files / 8).max(1)),
        max_pending_peers: DEFAULT_MAX_PENDING_PEERS.min((files / 8).max(1)),
    };
    warn!(
        open_files = files,
        max_peer_connections = limits.max_peer_connections,
        "few open files allowed; limiting peer connections"
    );
    limits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_fit_the_open_files() {
        let full = Limits {
            max_peer_connections: 500,
            max_pending_peers: DEFAULT_MAX_PENDING_PEERS,
        };
        assert_eq!(limits(None, 500), full);
        assert_eq!(limits(Some(WANTED), 500), full);
        for files in [1, 256, 1024, 4096] {
            let limits = limits(Some(files), 500);
            let most = (2 * limits.max_peer_connections + 2 * limits.max_pending_peers) as u64;
            assert!(most <= (files / 2).max(4), "{files}: {limits:?}");
            assert!(limits.max_peer_connections > 0);
            assert!(limits.max_pending_peers > 0);
        }
        // Far more connections than the files allow.
        assert!(limits(Some(WANTED), 100_000).max_peer_connections < 20_000);
    }

    #[cfg(unix)]
    #[test]
    fn raising_never_lowers() {
        use rustix::process::{Resource, getrlimit};
        let before = getrlimit(Resource::Nofile).current;
        let after = raise();
        assert!(after >= before);
        assert_eq!(getrlimit(Resource::Nofile).current, after);
    }
}
