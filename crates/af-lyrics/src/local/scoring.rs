use std::collections::HashSet;

use super::Confidence;
use crate::ParseOptions;
use crate::online_metadata::is_separator;
use crate::similarity::jaro_winkler as similarity;

const HARD_VERSION_MARKERS: &[&str] = &[
    "instrumental",
    "inst",
    "off vocal",
    "offvocal",
    "karaoke",
    "カラオケ",
    "伴奏",
];
const SOFT_VERSION_MARKERS: &[&str] = &[
    "live", "remix", "acoustic", "demo", "cover", "version", "ver", "tv size", "tvsize", "short",
    "edit", "remaster",
];

const ARTIST_MISMATCH: f64 = 0.45;
const ARTIST_CONFIDENCE: f64 = 0.6;
const TITLE_CONFIDENCE: f64 = 0.85;
const DURATION_CONFIDENCE: f64 = 0.8;

pub(super) struct Track {
    title: String,
    core_title: String,
    artist: String,
    duration_ms: Option<u64>,
    versions: Vec<String>,
}

#[derive(Default)]
pub(super) struct Evidence<'a> {
    title: &'a str,
    artist: &'a str,
    duration_ms: Option<u64>,
}

pub(super) struct MatchScore {
    pub score: u8,
    pub confidence: Confidence,
    pub duration_ms: Option<u64>,
}

struct Assessment {
    score: u8,
    title: f64,
    artist: Option<f64>,
}

impl Track {
    pub fn new(options: &ParseOptions<'_>) -> Self {
        let title = options.title.unwrap_or_default();
        Self {
            title: normalize(title),
            core_title: normalize(&strip_brackets(title)),
            artist: normalize(options.artist.unwrap_or_default()),
            duration_ms: options.duration_ms.filter(|&value| value > 0),
            versions: versions(title).map(|(name, _)| name).collect(),
        }
    }

    pub fn file_name_evidence<'a>(&self, name: &'a str) -> Option<Evidence<'a>> {
        let normalized = normalize(name);
        if self.title.is_empty() || normalized.is_empty() {
            return None;
        }
        let short_name = self.title.chars().count() == 1 || normalized.chars().count() == 1;
        if !short_name && !contains_either(&normalized, &self.title) {
            let core = normalize(&strip_brackets(name));
            if core.chars().count() < 2
                || self.core_title.chars().count() < 2
                || !contains_either(&core, &self.core_title)
            {
                return None;
            }
        }
        let fields: Vec<_> = name.split(" - ").map(str::trim).collect();
        let mut evidence = Evidence {
            title: name,
            ..Evidence::default()
        };
        if let [first, second, rest @ ..] = fields.as_slice() {
            let seconds = rest
                .last()
                .and_then(|_| fields[fields.len() - 2].parse::<f64>().ok())
                .filter(|seconds| *seconds > 0.0 && *seconds < 36_000.0);
            let (title, artist) = if seconds.is_some()
                || similarity(&self.title, &normalize(second))
                    > similarity(&self.title, &normalize(first))
            {
                (second, first)
            } else {
                (first, second)
            };
            evidence = Evidence {
                title,
                artist: artist
                    .rsplit(" _ ")
                    .map(str::trim)
                    .find(|part| !part.is_empty())
                    .unwrap_or(artist),
                duration_ms: seconds.and_then(to_ms),
            };
        }
        (!short_name
            || normalized.ends_with(&self.title)
            || self.title.ends_with(&normalized)
            || normalize(evidence.title) == self.title)
            .then_some(evidence)
    }

    pub fn score(&self, file: Evidence<'_>, text: &str) -> Option<MatchScore> {
        let tags = read_metadata(text);
        let mut version_conflict = false;
        for (name, hard) in versions(tags.title).chain(versions(file.title)) {
            if self
                .versions
                .iter()
                .any(|wanted| contains_either(&name, wanted))
            {
                continue;
            }
            if hard {
                return None;
            }
            version_conflict = true;
        }
        let tag_title = normalize(tags.title);
        let file_title = normalize(file.title);
        if self.title.chars().count() == 1 && tag_title != self.title && file_title != self.title {
            return None;
        }

        let duration_ms = tags.duration_ms.or(file.duration_ms);
        let duration = self.duration_ms.zip(duration_ms).map(|(wanted, actual)| {
            let difference_ms = wanted.abs_diff(actual);
            1.0 - (difference_ms.saturating_sub(1000) as f64 / 9000.0).min(1.0)
        });
        let tagged = self.assess(&tag_title, tags.artist, duration);
        let named = self.assess(&file_title, file.artist, duration);
        let title = tagged.title.max(named.title);
        let artist = match (tagged.artist, named.artist) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let score = tagged.score.max(named.score);
        if score < 60 || artist.is_some_and(|value| value < ARTIST_MISMATCH) {
            return None;
        }

        let artist_conflict = tagged
            .artist
            .zip(named.artist)
            .is_some_and(|(a, b)| a.max(b) >= ARTIST_CONFIDENCE && a.min(b) < ARTIST_MISMATCH);
        let confidence = if version_conflict || artist_conflict || title < TITLE_CONFIDENCE {
            Confidence::Contradicted
        } else if artist.map_or_else(
            || duration.is_some_and(|value| value >= DURATION_CONFIDENCE),
            |value| value >= ARTIST_CONFIDENCE,
        ) {
            Confidence::Corroborated
        } else {
            Confidence::TitleOnly
        };
        Some(MatchScore {
            score,
            confidence,
            duration_ms,
        })
    }

    fn assess(&self, title: &str, artist: &str, duration: Option<f64>) -> Assessment {
        let title = similarity(&self.title, title);
        let artist = (!self.artist.is_empty() && !artist.trim().is_empty())
            .then(|| artist_similarity(&self.artist, &normalize(artist)));
        // 缺失字段不参与分母，保留仅凭标题匹配的候选。
        let weight = 0.6 + artist.map_or(0.0, |_| 0.3) + duration.map_or(0.0, |_| 0.1);
        let sum = 0.6 * title + 0.3 * artist.unwrap_or(0.0) + 0.1 * duration.unwrap_or(0.0);
        Assessment {
            score: (100.0 * sum / weight).round_ties_even() as u8,
            title,
            artist,
        }
    }
}

fn read_metadata(text: &str) -> Evidence<'_> {
    let mut metadata = Evidence::default();
    let head = &text[..text.floor_char_boundary(text.len().min(4096))];
    for line in head.lines() {
        let Some((key, value)) = parse_metadata_line(line) else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match key {
            "ti" if metadata.title.is_empty() => metadata.title = value,
            "ar" if metadata.artist.is_empty() => metadata.artist = value,
            "length" if metadata.duration_ms.is_none() => {
                metadata.duration_ms = value.split_once(':').and_then(|(minutes, seconds)| {
                    to_ms(
                        minutes.trim().parse::<f64>().ok()? * 60.0
                            + seconds.trim().parse::<f64>().ok()?,
                    )
                });
            }
            _ => {}
        }
    }
    metadata
}

fn parse_metadata_line(line: &str) -> Option<(&'static str, &str)> {
    let rest = line.strip_prefix('[')?;
    let (key, tail) = if rest.len() >= 3 && rest.as_bytes()[..3].eq_ignore_ascii_case(b"ti:") {
        ("ti", &rest[3..])
    } else if rest.len() >= 3 && rest.as_bytes()[..3].eq_ignore_ascii_case(b"ar:") {
        ("ar", &rest[3..])
    } else if rest.len() >= 7 && rest.as_bytes()[..7].eq_ignore_ascii_case(b"length:") {
        ("length", &rest[7..])
    } else {
        return None;
    };
    let close = tail.find(']')?;
    Some((key, &tail[..close]))
}

fn to_ms(seconds: f64) -> Option<u64> {
    let ms = seconds * 1000.0;
    (ms >= 1.0 && ms < u64::MAX as f64).then(|| ms.round() as u64)
}

fn versions(title: &str) -> impl Iterator<Item = (String, bool)> + '_ {
    BracketGroups {
        text: title,
        cursor: 0,
    }
    .filter_map(|inner| {
        let lower = inner.to_lowercase();
        let hard = has_version_marker(&lower, HARD_VERSION_MARKERS);
        (hard || has_version_marker(&lower, SOFT_VERSION_MARKERS)).then(|| (normalize(inner), hard))
    })
}

fn has_version_marker(lower: &str, markers: &[&str]) -> bool {
    markers.iter().any(|marker| {
        lower.match_indices(marker).any(|(start, matched)| {
            let before_ok = lower[..start]
                .chars()
                .next_back()
                .is_none_or(|ch| !ch.is_alphanumeric());
            let after_ok = lower[start + matched.len()..]
                .chars()
                .next()
                .is_none_or(|ch| !ch.is_alphanumeric());
            before_ok && after_ok
        })
    })
}

struct BracketGroups<'a> {
    text: &'a str,
    cursor: usize,
}

impl<'a> Iterator for BracketGroups<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<Self::Item> {
        let (start, end) = next_bracket_group(self.text, self.cursor)?;
        self.cursor = end;
        Some(&self.text[start..end])
    }
}

fn strip_brackets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut copied_until = 0usize;
    let mut cursor = 0usize;
    while let Some((start, end)) = next_bracket_group(input, cursor) {
        out.push_str(&input[copied_until..start]);
        copied_until = end;
        cursor = end;
    }
    out.push_str(&input[copied_until..]);
    out
}

fn next_bracket_group(text: &str, mut from: usize) -> Option<(usize, usize)> {
    while from < text.len() {
        let (open_rel, _) = text[from..]
            .char_indices()
            .find(|(_, ch)| matches!(ch, '(' | '（' | '[' | '【'))?;
        let open_idx = from + open_rel;
        let open_len = text[open_idx..].chars().next()?.len_utf8();
        let scan_start = open_idx + open_len;
        let mut closed = None;
        let mut newline_idx = None;
        for (rel, ch) in text[scan_start..].char_indices() {
            if ch == '\n' {
                newline_idx = Some(scan_start + rel + 1);
                break;
            }
            if matches!(ch, ')' | '）' | ']' | '】') {
                closed = Some(scan_start + rel + ch.len_utf8());
                break;
            }
        }
        if let Some(end) = closed {
            return Some((open_idx, end));
        }
        from = newline_idx?;
    }
    None
}

fn normalize(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|&ch| !is_separator(ch))
        .collect()
}

fn contains_either(left: &str, right: &str) -> bool {
    left.contains(right) || right.contains(left)
}

fn artist_similarity(left: &str, right: &str) -> f64 {
    if right.is_empty() {
        return 0.0;
    }
    let left_units: HashSet<_> = left.encode_utf16().collect();
    let right_units: HashSet<_> = right.encode_utf16().collect();
    let left_len = left.encode_utf16().count();
    let right_len = right.encode_utf16().count();
    let longer = left_len.max(right_len) as f64;
    let overlap = left_units.intersection(&right_units).count() as f64 / longer;
    let length_factor = 0.55 + 0.45 * left_len.min(right_len) as f64 / longer;
    similarity(left, right).max(overlap) * length_factor
}
