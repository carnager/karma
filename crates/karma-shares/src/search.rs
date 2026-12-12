//! Finding shared files the way Soulseek searches work: every word of the
//! query has to appear as a word in the file's virtual path.

use std::collections::{HashMap, HashSet};

use karma_proto::peer::FileEntry;
use unicode_normalization::UnicodeNormalization;

use crate::ShareIndex;

/// Queries shorter than this (in bytes) match too much to be meant.
const MIN_QUERY: usize = 3;

/// Maximum query length accepted from the search network.
const MAX_QUERY_BYTES: usize = 256;

/// Maximum whitespace-separated terms parsed per query.
const MAX_QUERY_TERMS: usize = 16;

/// Maximum `*ending` wildcards allowed in a single query.
const MAX_ENDINGS: usize = 3;

/// Minimum length (in characters) of a `*ending` wildcard.
const MIN_ENDING_CHARS: usize = 2;

/// Which files each word appears in. Files are numbered in share order.
#[derive(Debug, Clone, Default)]
pub(crate) struct WordIndex {
    /// Ascending file numbers per word.
    words: HashMap<Box<str>, Vec<u32>>,
    /// File number → (folder, file) position.
    files: Vec<(u32, u32)>,
}

impl WordIndex {
    pub(crate) fn build(index: &ShareIndex) -> Self {
        let mut built = Self::default();
        for (folder_number, folder) in index.folders().iter().enumerate() {
            let folder_words: HashSet<String> = words(&folder.path).collect();
            for (file_number, file) in folder.files.iter().enumerate() {
                let (Ok(folder_number), Ok(file_number), Ok(number)) = (
                    u32::try_from(folder_number),
                    u32::try_from(file_number),
                    u32::try_from(built.files.len()),
                ) else {
                    return built; // four billion files
                };
                built.files.push((folder_number, file_number));
                let mut file_words: HashSet<String> = words(&file.name).collect();
                file_words.extend(folder_words.iter().cloned());
                for word in file_words {
                    built
                        .words
                        .entry(word.into_boxed_str())
                        .or_default()
                        .push(number);
                }
            }
        }
        built
    }

    /// Files with a word that ends in `ending`.
    fn ending_in(&self, ending: &str) -> Vec<u32> {
        let mut found: Vec<u32> = self
            .words
            .iter()
            .filter(|(word, _)| word.ends_with(ending))
            .flat_map(|(_, files)| files.iter().copied())
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }
}

/// A parsed search query.
#[derive(Debug, Default, PartialEq, Eq)]
struct Query {
    included: HashSet<String>,
    /// From `-word`.
    excluded: HashSet<String>,
    /// From `*ending`: a word may start with anything.
    endings: HashSet<String>,
}

impl Query {
    fn parse(query: &str) -> Option<Self> {
        let mut parsed = Self::default();
        for term in query.split_whitespace().take(MAX_QUERY_TERMS) {
            if let Some(term) = term.strip_prefix('-') {
                parsed.excluded.extend(words(term));
            } else if let Some(term) = term.strip_prefix('*') {
                let mut parts = words(term);
                // Only the first word of "*foo-bar" is cut off.
                if let Some(ending) = parts.next() {
                    if ending.chars().count() < MIN_ENDING_CHARS {
                        return None;
                    }
                    parsed.endings.insert(ending);
                    if parsed.endings.len() > MAX_ENDINGS {
                        return None;
                    }
                }
                parsed.included.extend(parts);
            } else {
                parsed.included.extend(words(term));
            }
        }
        Some(parsed)
    }
}

fn is_combining_mark(c: char) -> bool {
    ('\u{300}'..='\u{36f}').contains(&c)
}

/// Text in the form it's compared in: lowercase, without the accents of
/// Latin and Greek letters, so "Björk", "bjork" and a "Björk" whose dots are
/// a character of their own (as macOS writes it) are the same.
#[must_use]
pub fn fold(text: &str) -> String {
    let text = text.to_lowercase();
    if text.is_ascii() {
        return text;
    }
    let mut folded = String::with_capacity(text.len());
    let mut base = ' ';
    for c in text.nfkd() {
        if is_combining_mark(c) {
            // Elsewhere marks make letters of their own, like the Cyrillic
            // й; only ё is commonly written without.
            if base < '\u{400}' || (base == 'е' && c == '\u{308}') {
                continue;
            }
            folded.push(c);
            continue;
        }
        base = c;
        // Letters that don't decompose, and what people type instead.
        match c {
            'ß' => folded.push_str("ss"),
            'æ' => folded.push_str("ae"),
            'œ' => folded.push_str("oe"),
            'þ' => folded.push_str("th"),
            'ø' => folded.push('o'),
            'ł' => folded.push('l'),
            'đ' | 'ð' => folded.push('d'),
            'ħ' => folded.push('h'),
            'ı' => folded.push('i'),
            // The sigma at the end of words.
            'ς' => folded.push('σ'),
            c => folded.push(c),
        }
    }
    // Put together again what keeps its marks.
    folded.nfc().collect()
}

/// The folded words of a path or query. Everything but letters and digits
/// separates words; combining marks belong to the letter before them.
fn words(text: &str) -> impl Iterator<Item = String> {
    let folded = fold(text);
    let words: Vec<String> = folded
        .split(|c: char| !c.is_alphanumeric() && !is_combining_mark(c))
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect();
    words.into_iter()
}

impl ShareIndex {
    /// Files matching a search, with full virtual paths, at most `limit`.
    /// Paths containing one of the `forbidden` phrases ([`fold`]ed) are left
    /// out: the server doesn't want them on the search network.
    #[must_use]
    pub fn search(&self, query: &str, forbidden: &[String], limit: usize) -> Vec<FileEntry> {
        let trimmed = query.trim();
        if trimmed.len() < MIN_QUERY || trimmed.len() > MAX_QUERY_BYTES {
            return Vec::new();
        }
        let Some(query) = Query::parse(trimmed) else {
            return Vec::new();
        };
        let mut required: Vec<&[u32]> = Vec::new();
        for word in &query.included {
            match self.words.words.get(word.as_str()) {
                Some(files) => required.push(files),
                None => return Vec::new(),
            }
        }
        let mut endings: Vec<Vec<u32>> = Vec::with_capacity(query.endings.len());
        for ending in &query.endings {
            let found = self.words.ending_in(ending);
            if found.is_empty() {
                return Vec::new();
            }
            endings.push(found);
        }
        required.extend(endings.iter().map(Vec::as_slice));
        // The rarest word leaves the least to check.
        required.sort_by_key(|files| files.len());
        let Some((rarest, others)) = required.split_first() else {
            return Vec::new();
        };
        let excluded: Vec<&[u32]> = query
            .excluded
            .iter()
            .filter_map(|word| self.words.words.get(word.as_str()).map(Vec::as_slice))
            .collect();

        rarest
            .iter()
            .filter(|file| others.iter().all(|o| o.binary_search(file).is_ok()))
            .filter(|file| excluded.iter().all(|e| e.binary_search(file).is_err()))
            .map(|&file| {
                let (folder, file) = self.words.files[file as usize];
                let folder = &self.folders[folder as usize];
                let file = &folder.files[file as usize];
                FileEntry {
                    name: format!("{}\\{}", folder.path, file.name),
                    size: file.size,
                    attributes: file.attributes,
                }
            })
            .filter(|entry| {
                forbidden.is_empty() || {
                    let path = fold(&entry.name);
                    !forbidden.iter().any(|phrase| path.contains(phrase))
                }
            })
            .take(limit)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{IndexedFile, IndexedFolder};
    use karma_proto::peer::FileAttributes;
    use std::path::PathBuf;

    const NONE: [&str; 0] = [];

    fn index(folders: &[(&str, &[&str])]) -> ShareIndex {
        ShareIndex::from_folders(folders.iter().map(|(path, files)| {
            IndexedFolder {
                path: (*path).to_owned(),
                files: files
                    .iter()
                    .map(|name| IndexedFile {
                        name: (*name).to_owned(),
                        size: 1,
                        attributes: FileAttributes::default(),
                        local: PathBuf::new(),
                    })
                    .collect(),
            }
        }))
    }

    fn sample() -> ShareIndex {
        index(&[
            (
                "Music\\Marlow Quay\\2019 - Harbour Lights",
                &["01 - Harbour Lights.flac", "02 - Salt.flac", "cover.jpg"],
            ),
            ("Music\\Marlow Quay\\Live", &["Salt (live).mp3"]),
            ("Music\\Björk_Héros", &["Don't Stop.mp3"]),
        ])
    }

    fn search(query: &str) -> Vec<String> {
        sample()
            .search(query, &[], 100)
            .into_iter()
            .map(|f| f.name)
            .collect()
    }

    #[test]
    fn every_word_must_match_somewhere_in_the_path() {
        assert_eq!(
            search("marlow SALT"),
            [
                "Music\\Marlow Quay\\2019 - Harbour Lights\\02 - Salt.flac",
                "Music\\Marlow Quay\\Live\\Salt (live).mp3",
            ]
        );
        assert_eq!(search("salt flac").len(), 1);
        assert_eq!(search("marlow nothing"), NONE);
        // Whole words only.
        assert_eq!(search("marl quay"), NONE);
    }

    #[test]
    fn punctuation_separates_words() {
        assert_eq!(search("bjÖrk").len(), 1);
        assert_eq!(search("don't").len(), 1);
        assert_eq!(search("\"harbour-lights\" 2019").len(), 3);
    }

    #[test]
    fn accents_do_not_matter() {
        assert_eq!(search("bjork heros").len(), 1);
        assert_eq!(search("BJÖRK héros").len(), 1);
        // Accents as characters of their own, as macOS writes them.
        assert_eq!(search("Bjo\u{308}rk").len(), 1);
        assert_eq!(search("sält").len(), 2);
        assert_eq!(search("*örk").len(), 1);
        assert_eq!(search("bjork -heros"), NONE);
    }

    #[test]
    fn folding() {
        for (text, folded) in [
            ("Sigur Rós", "sigur ros"),
            ("Motörhead", "motorhead"),
            ("Straße", "strasse"),
            ("Mø Łódź Ægir", "mo lodz aegir"),
            ("İstanbul", "istanbul"),
            ("Ὀδυσσεύς", "οδυσσευσ"),
            ("Ёлка", "елка"),
            // Letters of their own, not accented ones.
            ("мой", "мой"),
            ("가나다", "가나다"),
            ("がぎぐ", "がぎぐ"),
        ] {
            assert_eq!(fold(text), folded);
        }
        // Japanese and Cyrillic compare the same however they are encoded.
        assert_eq!(fold("か\u{3099}"), "が");
        assert_eq!(fold("и\u{306}"), "й");
    }

    #[test]
    fn excluded_words() {
        assert_eq!(
            search("salt -live"),
            ["Music\\Marlow Quay\\2019 - Harbour Lights\\02 - Salt.flac"]
        );
        // Only exclusions would match nearly everything.
        assert_eq!(search("-live"), NONE);
        // A dash on its own excludes nothing.
        assert_eq!(search("marlow - salt").len(), 2);
    }

    #[test]
    fn endings() {
        assert_eq!(search("*arlow salt").len(), 2);
        assert_eq!(search("*marlo salt"), NONE);
        assert_eq!(search("* "), NONE);
    }

    #[test]
    fn short_queries_and_limits() {
        assert_eq!(search("0"), NONE);
        assert_eq!(search(""), NONE);
        assert_eq!(sample().search("music", &[], 2).len(), 2);
    }

    #[test]
    fn forbidden_phrases_are_left_out() {
        let forbidden = ["quay\\live".to_owned()];
        let found = sample().search("salt", &forbidden, 100);
        assert_eq!(found.len(), 1);
        assert!(found[0].name.contains("Harbour"));
    }

    #[test]
    fn results_resolve() {
        let index = sample();
        for file in index.search("marlow", &[], 100) {
            assert!(index.resolve(&file.name).is_some(), "{}", file.name);
        }
    }

    #[test]
    fn empty_index() {
        assert_eq!(ShareIndex::empty().search("marlow", &[], 10), []);
    }

    #[test]
    fn hostile_wildcard_and_oversized_queries_are_ignored() {
        let huge = "marlow ".repeat(64);
        assert_eq!(search(&huge), NONE);
        // Single-character suffix wildcard is rejected.
        assert_eq!(search("*a salt"), NONE);
        // More than MAX_ENDINGS wildcards is rejected.
        assert_eq!(search("*ar *ow *lt *ac"), NONE);
    }

    #[test]
    #[ignore = "a benchmark: cargo test --release -p karma-shares -- --ignored --nocapture"]
    fn big_library() {
        let folders: Vec<IndexedFolder> = (0..20_000)
            .map(|f| IndexedFolder {
                path: format!("Music\\Artist {}\\{} - Album {f}", f % 3000, 1960 + f % 60),
                files: (0..12)
                    .map(|i| IndexedFile {
                        name: format!("{i:02} - Track number{} title{}.flac", f * i % 7919, i),
                        size: 1,
                        attributes: FileAttributes::default(),
                        local: PathBuf::new(),
                    })
                    .collect(),
            })
            .collect();
        let start = std::time::Instant::now();
        let index = ShareIndex::from_folders(folders.into_iter());
        println!(
            "{} files indexed in {:?}",
            index.file_count(),
            start.elapsed()
        );
        for query in [
            "artist 12 flac",
            "music track flac",
            "artist nosuchword",
            "*umber77 track",
            "flac -flac",
        ] {
            let start = std::time::Instant::now();
            let found = index.search(query, &["forbidden".to_owned()], 300).len();
            println!("{query:?}: {found} in {:?}", start.elapsed());
        }
    }
}
