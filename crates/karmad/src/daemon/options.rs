//! Settings that can be changed while running: transfer limits, the port,
//! and what others see about us.

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use karma_api as api;
use karma_core::{Client, Profile, Slots, SpeedLimits};
use tracing::warn;

use super::{Daemon, DaemonError, lock};

/// Largest profile picture, in bytes. Every user looking at our profile
/// gets it.
const MAX_PICTURE: usize = 512 * 1024;

/// Longest profile text, in characters.
const MAX_DESCRIPTION: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub max_active_downloads: usize,
    pub upload_slots: usize,
    /// KB/s; 0 for no limit.
    pub download_limit: u32,
    pub upload_limit: u32,
    pub listen_port: u16,
    /// Network interface for Soulseek, like a VPN's.
    pub interface: Option<String>,
    /// Gateway of a VPN that's asked for a port.
    pub nat_pmp_gateway: Option<Ipv4Addr>,
    pub description: String,
}

pub(super) struct Runtime {
    pub(super) options: Mutex<Options>,
    picture: Mutex<Option<Arc<Vec<u8>>>>,
    /// Where the profile picture is kept.
    picture_path: Option<PathBuf>,
}

impl Runtime {
    pub(super) fn new(options: Options, picture_path: Option<PathBuf>) -> Self {
        let picture = picture_path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .filter(|p| image_type(p).is_some() && p.len() <= MAX_PICTURE);
        Self {
            options: Mutex::new(options),
            picture: Mutex::new(picture.map(Arc::new)),
            picture_path,
        }
    }

    pub(super) fn options(&self) -> Options {
        lock(&self.options).clone()
    }

    pub(super) fn has_picture(&self) -> bool {
        lock(&self.picture).is_some()
    }
}

/// The type of an image, by its first bytes.
#[must_use]
pub fn image_type(image: &[u8]) -> Option<&'static str> {
    match image {
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

impl Options {
    fn slots(&self) -> Slots {
        Slots {
            downloads: self.max_active_downloads,
            uploads: self.upload_slots,
        }
    }

    fn speed_limits(&self) -> SpeedLimits {
        let bytes = |kb: u32| (kb > 0).then(|| u64::from(kb) * 1024);
        SpeedLimits {
            down: bytes(self.download_limit),
            up: bytes(self.upload_limit),
        }
    }

    fn vpn(&self) -> (&Option<String>, Option<Ipv4Addr>) {
        (&self.interface, self.nat_pmp_gateway)
    }

    /// The options after `update`, if they make sense.
    pub(super) fn updated(&self, update: &api::SettingsUpdate) -> Result<Self, DaemonError> {
        let bad = |reason: &str| Err(DaemonError::BadRequest(reason.to_owned()));
        let mut new = self.clone();
        if let Some(n) = update.max_active_downloads {
            if !(1..=1000).contains(&n) {
                return bad("there can be 1 to 1000 downloads at once");
            }
            new.max_active_downloads = n as usize;
        }
        if let Some(n) = update.upload_slots {
            if n > 100 {
                return bad("there can be up to 100 uploads at once");
            }
            new.upload_slots = n as usize;
        }
        if let Some(limit) = update.download_limit {
            new.download_limit = limit;
        }
        if let Some(limit) = update.upload_limit {
            new.upload_limit = limit;
        }
        if let Some(port) = update.listen_port {
            if port < 1024 {
                return bad("the port must be between 1024 and 65535");
            }
            new.listen_port = port;
        }
        if let Some(interface) = &update.interface {
            let interface = interface.trim();
            if !interface.is_empty() && !karma_config::is_interface_name(interface) {
                return bad("that's no name of a network interface");
            }
            new.interface = (!interface.is_empty()).then(|| interface.to_owned());
        }
        if let Some(gateway) = &update.nat_pmp_gateway {
            new.nat_pmp_gateway = match gateway.trim() {
                "" => None,
                ip => match ip.parse() {
                    Ok(ip) => Some(ip),
                    Err(_) => return bad("the gateway must be an IPv4 address, like 10.2.0.1"),
                },
            };
        }
        if let Some(description) = &update.description {
            let description = description.trim().replace("\r\n", "\n");
            if description.chars().count() > MAX_DESCRIPTION {
                return bad("the profile text is too long");
            }
            new.description = description;
        }
        Ok(new)
    }
}

impl Daemon {
    /// Hands everything to a new client.
    pub(super) fn apply_options(&self, client: &Client) {
        let options = self.runtime.options();
        client.set_speed_limits(options.speed_limits());
        let _ = client.set_slots(options.slots());
        let _ = client.set_profile(Profile {
            description: options.description,
            picture: lock(&self.runtime.picture).clone(),
        });
    }

    /// Takes new options over. Another port or VPN needs a new connection.
    pub(super) fn set_options(&self, new: &Options) {
        let old = std::mem::replace(&mut *lock(&self.runtime.options), new.clone());
        if old == *new {
            return;
        }
        let rerouted = old.vpn() != new.vpn();
        if rerouted {
            // A port opened elsewhere is of no use anymore.
            self.release_port();
        }
        if let Ok(client) = self.client() {
            self.apply_options(&client);
        }
        if rerouted || old.listen_port != new.listen_port {
            self.reconnect();
        }
        if rerouted {
            self.publish(api::Event::Status(self.status()));
        }
    }

    #[must_use]
    pub fn profile_picture(&self) -> Option<Arc<Vec<u8>>> {
        lock(&self.runtime.picture).clone()
    }

    /// Sets our picture, or removes it.
    pub fn set_profile_picture(&self, picture: Option<Vec<u8>>) -> Result<(), DaemonError> {
        let bad = |reason: String| Err(DaemonError::BadRequest(reason));
        if let Some(picture) = &picture {
            if image_type(picture).is_none() {
                return bad("the picture must be a JPEG, PNG, GIF or WebP image".into());
            }
            if picture.len() > MAX_PICTURE {
                return bad(format!(
                    "the picture is too big; up to {} KB are fine",
                    MAX_PICTURE / 1024
                ));
            }
        }
        if let Some(path) = &self.runtime.picture_path {
            let saved = match &picture {
                Some(picture) => write_atomic_private(path, picture),
                None => match std::fs::remove_file(path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    result => result,
                },
            };
            if let Err(error) = saved {
                warn!(%error, "could not save the profile picture");
                return bad(format!("could not save the picture: {error}"));
            }
        }
        *lock(&self.runtime.picture) = picture.map(Arc::new);
        if let Ok(client) = self.client() {
            self.apply_options(&client);
        }
        self.publish(api::Event::Settings(self.settings()));
        Ok(())
    }
}

fn write_atomic_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(dir)?;
    for _ in 0..16 {
        let mut raw = [0u8; 8];
        getrandom::fill(&mut raw).map_err(std::io::Error::other)?;
        let mut suffix = String::with_capacity(16);
        for b in raw {
            use std::fmt::Write as _;
            let _ = write!(suffix, "{b:02x}");
        }
        let tmp = dir.join(format!(".profile-picture.{suffix}.tmp"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&tmp) {
            Ok(mut file) => {
                let res = (|| {
                    file.write_all(data)?;
                    file.sync_all()?;
                    drop(file);
                    std::fs::rename(&tmp, path)
                })();
                if res.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
                return res;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate a unique temporary file",
    ))
}
