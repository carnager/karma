//! Audio properties for the file attributes peers see.

use std::path::Path;

use karma_proto::peer::FileAttributes;
use lofty::config::ParseOptions;
use lofty::file::AudioFile;
use lofty::probe::Probe;

/// Lossless formats report duration, sample rate and bit depth; lossy ones
/// report bitrate and duration. That's what Nicotine+ and `SoulseekQt` send,
/// and what other clients filter on.
const LOSSLESS: &[&str] = &["flac", "wav", "ape", "wv", "aiff", "aif", "alac"];

const AUDIO: &[&str] = &[
    "flac", "wav", "ape", "wv", "aiff", "aif", "alac", "mp3", "m4a", "aac", "ogg", "oga", "opus",
    "wma", "mpc",
];

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
}

#[must_use]
pub fn is_audio(path: &Path) -> bool {
    extension(path).is_some_and(|e| AUDIO.contains(&e.as_str()))
}

/// Reads the audio properties of `path` from its headers (tags and cover
/// art are skipped). Non-audio or unreadable files get no attributes.
#[must_use]
pub fn attributes(path: &Path) -> FileAttributes {
    let Some(ext) = extension(path).filter(|e| AUDIO.contains(&e.as_str())) else {
        return FileAttributes::default();
    };
    let options = ParseOptions::new().read_tags(false).read_cover_art(false);
    let Ok(file) = Probe::open(path).and_then(|p| p.options(options).read()) else {
        return FileAttributes::default();
    };
    let props = file.properties();
    let duration = u32::try_from(props.duration().as_secs())
        .ok()
        .filter(|&d| d > 0);
    if LOSSLESS.contains(&ext.as_str()) {
        FileAttributes {
            duration,
            sample_rate: props.sample_rate(),
            bit_depth: props.bit_depth().map(u32::from),
            ..FileAttributes::default()
        }
    } else {
        let mut bitrate = props.audio_bitrate().or(props.overall_bitrate());
        if ext == "mp3" {
            bitrate = bitrate.map(snap_mp3_bitrate);
        }
        FileAttributes {
            bitrate: bitrate.filter(|&b| b > 0),
            duration,
            ..FileAttributes::default()
        }
    }
}

/// MP3 bitrates come out of size ÷ duration, so headers and padding nudge a
/// 320 kbps file to 321–324. Within 2% of a standard bitrate, it's that one.
fn snap_mp3_bitrate(kbps: u32) -> u32 {
    const STANDARD: [u32; 14] = [
        32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    STANDARD
        .into_iter()
        .find(|&s| kbps.abs_diff(s) * 50 <= s)
        .unwrap_or(kbps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snaps_near_standard_bitrates_only() {
        assert_eq!(snap_mp3_bitrate(324), 320);
        assert_eq!(snap_mp3_bitrate(318), 320);
        assert_eq!(snap_mp3_bitrate(245), 245, "VBR averages stay");
        assert_eq!(snap_mp3_bitrate(129), 128);
        assert_eq!(snap_mp3_bitrate(400), 400);
    }
}
