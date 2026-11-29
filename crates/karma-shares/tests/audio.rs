//! Attributes read from real (tiny) audio files.

use std::path::{Path, PathBuf};

use karma_proto::peer::FileAttributes;
use karma_shares::audio;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn flac_reports_duration_rate_and_depth() {
    assert_eq!(
        audio::attributes(&fixture("tone-24-48.flac")),
        FileAttributes {
            duration: Some(2),
            sample_rate: Some(48_000),
            bit_depth: Some(24),
            ..FileAttributes::default()
        }
    );
}

#[test]
fn mp3_reports_bitrate_and_duration() {
    let attrs = audio::attributes(&fixture("tone-320.mp3"));
    assert_eq!(attrs.bitrate, Some(320));
    assert_eq!(attrs.duration, Some(2));
    assert_eq!(attrs.sample_rate, None, "lossy files don't report it");
}

#[test]
fn opus_reports_bitrate_and_duration() {
    let attrs = audio::attributes(&fixture("tone.opus"));
    assert!(attrs.bitrate.is_some_and(|b| b > 0), "{attrs:?}");
    assert_eq!(attrs.duration, Some(2));
}

#[test]
fn broken_or_other_files_have_no_attributes() {
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("fake.flac");
    std::fs::write(&fake, b"not audio").unwrap();
    assert_eq!(audio::attributes(&fake), FileAttributes::default());
    let text = dir.path().join("notes.txt");
    std::fs::write(&text, b"hi").unwrap();
    assert_eq!(audio::attributes(&text), FileAttributes::default());
}
