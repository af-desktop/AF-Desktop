//! 本地歌词和在线来源共用的时间轴解析。调用方提供文本、译文和可选曲目时长。
#![deny(unsafe_code)]

use std::borrow::Cow;
use std::fmt;

use serde::{Deserialize, Serialize};

pub mod arbitration;
pub mod base64;
mod bilingual;
mod container;
mod content;
mod encoding;
mod html;
pub mod kugou;
pub mod local;
pub mod lrclib;
pub mod netease;
pub mod online_metadata;
pub mod qqmusic;
pub mod retrieval;
mod similarity;
pub mod simplified;
pub mod soda;
mod subtitles;
mod timed;
mod ttml;

const DEFAULT_TAIL_MS: u64 = 5_000;
const COMPANION_TOLERANCE_MS: u64 = 500;
pub const MAX_INPUT_BYTES: usize = 1_048_576;
const MAX_TIMELINE_BYTES: usize = 4 * MAX_INPUT_BYTES;
const MAX_LINES: usize = 32_768;
const MAX_WORDS: usize = 131_072;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Lrc,
    Srt,
    Ass,
    Yrc,
    Qrc,
    Krc,
    LyricifyLines,
    LyricifySyllable,
    Ttml,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Document {
    pub format: Format,
    #[serde(default)]
    pub content: Content,
    pub lines: Vec<Line>,
}

impl Document {
    pub fn has_word_timing(&self) -> bool {
        self.lines.iter().any(|line| !line.words.is_empty())
    }
}

/// 取词与缓存可以区分正文、署名兜底、纯音乐提示和确认无歌词。
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Content {
    #[default]
    Lyrics,
    CreditsOnly,
    Instrumental,
    ConfirmedNoLyrics,
    Missing,
}

#[derive(Clone, Copy)]
pub struct ParseOptions<'a> {
    pub duration_ms: Option<u64>,
    pub title: Option<&'a str>,
    pub artist: Option<&'a str>,
    pub filter_info_lines: bool,
    pub hide_instrumental: bool,
}

impl Default for ParseOptions<'_> {
    fn default() -> Self {
        Self {
            duration_ms: None,
            title: None,
            artist: None,
            filter_info_lines: true,
            hide_instrumental: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Line {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub translation: Option<String>,
    pub romanization: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<Word>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_background: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Word {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParseError {
    InputTooLarge,
    InvalidEncoding,
    InvalidContainer,
    UnsupportedFormat,
    TimelineTooLarge,
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InputTooLarge => "Lyrics input exceeds 1 MiB",
            Self::InvalidEncoding => "Lyrics input has invalid text encoding",
            Self::InvalidContainer => "Lyrics container is corrupt or incomplete",
            Self::UnsupportedFormat => "Lyrics input has no supported timestamped format",
            Self::TimelineTooLarge => "Lyrics timeline exceeds its line or text limit",
        })
    }
}

impl std::error::Error for ParseError {}

struct Draft {
    start_ms: u64,
    end_ms: Option<u64>,
    text: String,
    words: Vec<WordDraft>,
    is_background: bool,
    translation: Option<String>,
    romanization: Option<String>,
}

impl Draft {
    fn plain(start_ms: u64, text: String) -> Self {
        Self {
            start_ms,
            end_ms: None,
            text,
            words: Vec::new(),
            is_background: false,
            translation: None,
            romanization: None,
        }
    }
}

struct WordDraft {
    start_ms: i64,
    end_ms: i64,
    text: String,
}

/// 解析歌词正文及可选的独立译文和音译。时间轴统一为毫秒。
/// 正文格式未知时返回错误。无有效时间轴的伴随文本不覆盖正文。
pub fn parse(
    lyrics: &[u8],
    translation: Option<&[u8]>,
    romanization: Option<&[u8]>,
    duration_ms: Option<u64>,
) -> Result<Document, ParseError> {
    parse_with_options(
        lyrics,
        translation,
        romanization,
        ParseOptions {
            duration_ms,
            ..ParseOptions::default()
        },
    )
}

/// 按请求元数据和呈现选项解析，并保留可供取词策略区分的内容类型。
pub fn parse_with_options(
    lyrics: &[u8],
    translation: Option<&[u8]>,
    romanization: Option<&[u8]>,
    options: ParseOptions<'_>,
) -> Result<Document, ParseError> {
    let lyrics = decode(lyrics)?;
    let (format, drafts) = parse_text(&lyrics)?.ok_or(ParseError::UnsupportedFormat)?;
    let translation = companion(translation)?;
    let romanization = companion(romanization)?;
    build_document(format, drafts, &translation, &romanization, options)
}

/// 解析本地歌词，识别同一文件内同时间戳的双语/三语 LRC、ASS、SRT。
/// 独立传入的外部译文/音译优先于文件内嵌文本，并保持邻近时间容差；内嵌文本仅精确匹配同一时间戳。
pub fn parse_local_with_options(
    lyrics: &[u8],
    translation: Option<&[u8]>,
    romanization: Option<&[u8]>,
    options: ParseOptions<'_>,
) -> Result<Document, ParseError> {
    let lyrics = decode(lyrics)?;
    let outcome = parse_text_local(&lyrics)?.ok_or(ParseError::UnsupportedFormat)?;
    let external_translation = companion(translation)?;
    let external_romanization = companion(romanization)?;
    let (resolved_translation, translation_tolerance) = if !external_translation.is_empty() {
        (external_translation.as_slice(), COMPANION_TOLERANCE_MS)
    } else {
        (outcome.translation.as_slice(), 0)
    };
    let (resolved_romanization, romanization_tolerance) = if !external_romanization.is_empty() {
        (external_romanization.as_slice(), COMPANION_TOLERANCE_MS)
    } else {
        (outcome.romanization.as_slice(), 0)
    };
    build_document_with_tolerances(
        outcome.format,
        outcome.main,
        resolved_translation,
        translation_tolerance,
        resolved_romanization,
        romanization_tolerance,
        options,
    )
}

fn build_document(
    format: Format,
    drafts: Vec<Draft>,
    translation: &[Draft],
    romanization: &[Draft],
    options: ParseOptions<'_>,
) -> Result<Document, ParseError> {
    build_document_with_tolerances(
        format,
        drafts,
        translation,
        COMPANION_TOLERANCE_MS,
        romanization,
        COMPANION_TOLERANCE_MS,
        options,
    )
}

fn build_document_with_tolerances(
    format: Format,
    mut drafts: Vec<Draft>,
    translation: &[Draft],
    translation_tolerance_ms: u64,
    romanization: &[Draft],
    romanization_tolerance_ms: u64,
    options: ParseOptions<'_>,
) -> Result<Document, ParseError> {
    let content = content::apply(&mut drafts, &options);
    drafts.sort_by_key(|draft| draft.start_ms);
    let mut drafts = drafts.into_iter().peekable();
    let mut lines = Vec::with_capacity(drafts.len());
    let mut remaining = MAX_TIMELINE_BYTES;
    let mut total_words = 0usize;
    while let Some(mut draft) = drafts.next() {
        let start_ms = draft.start_ms;
        let next_start_ms = drafts
            .peek()
            .map(|next| next.start_ms)
            .filter(|next| *next > start_ms);
        let mut end_ms = draft
            .end_ms
            .filter(|end| *end > start_ms)
            .or(next_start_ms)
            .or(options.duration_ms.filter(|duration| *duration > start_ms))
            .unwrap_or_else(|| start_ms.saturating_add(DEFAULT_TAIL_MS));
        draft.words.retain(|word| !word.text.is_empty());
        total_words = total_words
            .checked_add(draft.words.len())
            .filter(|&count| count <= MAX_WORDS)
            .ok_or(ParseError::TimelineTooLarge)?;
        draft.words.sort_by_key(|word| word.start_ms);
        let relative_words = is_relative_words(&draft.words, format, start_ms, end_ms);
        if !relative_words
            && let Some(max_word_end) = draft
                .words
                .iter()
                .map(|word| word.end_ms.max(0) as u64)
                .max()
        {
            let extended_end = match next_start_ms {
                Some(next) => max_word_end.min(next),
                None => max_word_end,
            };
            if extended_end > end_ms {
                end_ms = extended_end;
            }
        }
        let translation = draft
            .translation
            .as_deref()
            .or_else(|| nearby_text_within(translation, start_ms, translation_tolerance_ms));
        let romanization = draft
            .romanization
            .as_deref()
            .or_else(|| nearby_text_within(romanization, start_ms, romanization_tolerance_ms));
        let bytes = size_of::<Line>()
            .saturating_add(draft.text.len())
            .saturating_add(translation.map_or(0, str::len))
            .saturating_add(romanization.map_or(0, str::len))
            .saturating_add(draft.words.len().saturating_mul(size_of::<Word>()))
            .saturating_add(
                draft
                    .words
                    .iter()
                    .map(|word| word.text.len())
                    .sum::<usize>(),
            );
        remaining = remaining
            .checked_sub(bytes)
            .ok_or(ParseError::TimelineTooLarge)?;
        lines.push(Line {
            start_ms,
            end_ms,
            text: draft.text,
            translation: translation.map(str::to_owned),
            romanization: romanization.map(str::to_owned),
            words: normalize_words(draft.words, relative_words, start_ms, end_ms),
            is_background: draft.is_background,
        });
    }
    Ok(Document {
        format,
        content,
        lines,
    })
}

fn is_relative_words(words: &[WordDraft], format: Format, start_ms: u64, end_ms: u64) -> bool {
    if format == Format::Krc {
        return true;
    }
    if start_ms == 0 || words.is_empty() {
        return false;
    }
    let (Some(min_start), Some(max_end)) = (
        words.iter().map(|word| word.start_ms).min(),
        words.iter().map(|word| word.end_ms).max(),
    ) else {
        return false;
    };
    let start = start_ms as i64;
    let line_duration = end_ms.saturating_sub(start_ms) as i64;
    // 非 KRC 仅当逐字时间戳整体位于 [0, line_duration] 且首字明显靠近 0（而非靠近行首）时，
    // 才按相对行首偏移处理，避免绝对时间长行或早于行首的字被误判。
    min_start >= 0
        && max_end > min_start
        && max_end <= line_duration
        && min_start < start / 2
        && (max_end <= start || min_start == 0)
}

fn normalize_words(words: Vec<WordDraft>, relative: bool, start_ms: u64, end_ms: u64) -> Vec<Word> {
    let offset = if relative { start_ms } else { 0 };
    words
        .into_iter()
        .filter(|word| !word.text.is_empty())
        .map(|word| {
            let begin = offset
                .saturating_add_signed(word.start_ms)
                .clamp(start_ms, end_ms);
            let end = offset
                .saturating_add_signed(word.end_ms)
                .clamp(start_ms, end_ms)
                .max(begin);
            Word {
                start_ms: begin,
                end_ms: end,
                text: word.text,
            }
        })
        .collect()
}

fn decode(bytes: &[u8]) -> Result<Cow<'_, str>, ParseError> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(ParseError::InputTooLarge);
    }
    if let Some(payload) = bytes.strip_prefix(b"krc1") {
        return container::decode_krc(payload).map(Cow::Owned);
    }
    if bytes.starts_with(container::QRC_CACHE_HEADER) {
        return container::decode_qrc_cache(bytes).map(Cow::Owned);
    }
    let text = encoding::decode_text(bytes)?;
    let hex = text.trim();
    if hex.len() >= 32 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return container::decode_qrc_hex(hex).map(Cow::Owned);
    }
    Ok(text)
}

fn companion(input: Option<&[u8]>) -> Result<Vec<Draft>, ParseError> {
    let Some(input) = input else {
        return Ok(Vec::new());
    };
    let decoded = decode(input)?;
    let Some((_, mut drafts)) = parse_text(&decoded)? else {
        return Ok(Vec::new());
    };
    drafts.retain(|draft| {
        let trimmed = draft.text.trim();
        !trimmed.is_empty() && trimmed != "//" && trimmed != "/"
    });
    drafts.sort_by_key(|draft| draft.start_ms);
    Ok(drafts)
}

fn nearby_text_within(drafts: &[Draft], start_ms: u64, tolerance_ms: u64) -> Option<&str> {
    let next = drafts.partition_point(|draft| draft.start_ms <= start_ms);
    let later = drafts
        .get(next)
        .map(|candidate| drafts.partition_point(|draft| draft.start_ms <= candidate.start_ms) - 1);
    // 基线按时间扫描时同距覆盖前项。只比较相邻时间，保留同一时间的最后一行。
    later
        .into_iter()
        .chain(next.checked_sub(1))
        .filter_map(|index| drafts.get(index))
        .min_by_key(|draft| draft.start_ms.abs_diff(start_ms))
        .filter(|draft| draft.start_ms.abs_diff(start_ms) <= tolerance_ms)
        .map(|draft| draft.text.as_str())
}

fn parse_text_local(text: &str) -> Result<Option<bilingual::SplitOutcome>, ParseError> {
    let body = match text.trim_start().as_bytes().first() {
        Some(b'<') => {
            if let Ok(xml) = roxmltree::Document::parse(text) {
                if ttml::is_document(&xml) {
                    return ttml::parse(&xml).map(|main| {
                        Some(bilingual::SplitOutcome {
                            format: Format::Ttml,
                            main,
                            translation: Vec::new(),
                            romanization: Vec::new(),
                        })
                    });
                }
                timed::qrc_body(text, &xml)
            } else {
                None
            }
        }
        Some(b'{') => timed::yrc_body(text).map(Cow::Owned),
        _ => None,
    };
    if let Some(body) = body
        && let Some((format, main)) = parse_raw(&body)?
    {
        return Ok(Some(bilingual::SplitOutcome {
            format,
            main,
            translation: Vec::new(),
            romanization: Vec::new(),
        }));
    }
    parse_raw_local(text)
}

fn parse_raw_local(text: &str) -> Result<Option<bilingual::SplitOutcome>, ParseError> {
    if let Some((format, main)) = timed::parse(text)? {
        return Ok(Some(bilingual::SplitOutcome {
            format,
            main,
            translation: Vec::new(),
            romanization: Vec::new(),
        }));
    }
    if let Some((format, drafts)) = subtitles::parse(text) {
        if drafts.len() > MAX_LINES {
            return Err(ParseError::TimelineTooLarge);
        }
        return Ok(Some(bilingual::split_subtitles(format, drafts)));
    }
    if let Some(outcome) = bilingual::split_lrc(text)? {
        return Ok(Some(outcome));
    }
    Ok(
        parse_raw(text)?.map(|(format, main)| bilingual::SplitOutcome {
            format,
            main,
            translation: Vec::new(),
            romanization: Vec::new(),
        }),
    )
}

fn parse_text(text: &str) -> Result<Option<(Format, Vec<Draft>)>, ParseError> {
    let body = match text.trim_start().as_bytes().first() {
        Some(b'<') => {
            if let Ok(xml) = roxmltree::Document::parse(text) {
                if ttml::is_document(&xml) {
                    return ttml::parse(&xml).map(|drafts| Some((Format::Ttml, drafts)));
                }
                timed::qrc_body(text, &xml)
            } else {
                None
            }
        }
        Some(b'{') => timed::yrc_body(text).map(Cow::Owned),
        _ => None,
    };
    if let Some(body) = body
        && let Some(parsed) = parse_raw(&body)?
    {
        return Ok(Some(parsed));
    }
    // 损坏或无正文的包装不能屏蔽外部有效行，也不递归解释嵌套包装。
    parse_raw(text)
}

fn parse_raw(text: &str) -> Result<Option<(Format, Vec<Draft>)>, ParseError> {
    if let Some(timed) = timed::parse(text)? {
        return Ok(Some(timed));
    }
    if let Some(subtitles) = subtitles::parse(text) {
        if subtitles.1.len() > MAX_LINES {
            return Err(ParseError::TimelineTooLarge);
        }
        return Ok(Some(subtitles));
    }
    let mut drafts = Vec::new();
    let mut offset = 0i64;
    let mut remaining = MAX_TIMELINE_BYTES;
    for line in text.lines().map(str::trim) {
        if let Some(value) = offset_tag(line) {
            offset = value;
        } else {
            parse_lrc_line(line, &mut drafts, &mut remaining)?;
        }
    }
    if drafts.is_empty() {
        return Ok(None);
    }
    for draft in &mut drafts {
        draft.start_ms = draft
            .start_ms
            .saturating_add_signed(offset)
            .min(i64::MAX as u64);
    }
    Ok(Some((Format::Lrc, drafts)))
}

fn offset_tag(line: &str) -> Option<i64> {
    let trimmed = line.trim();
    if trimmed.len() < 9
        || !trimmed.ends_with(']')
        || !trimmed.as_bytes()[..8].eq_ignore_ascii_case(b"[offset:")
    {
        return None;
    }
    trimmed[8..trimmed.len() - 1].trim().parse().ok()
}

fn parse_lrc_line(
    mut line: &str,
    drafts: &mut Vec<Draft>,
    remaining: &mut usize,
) -> Result<(), ParseError> {
    let mut times = Vec::new();
    while let Some((stamp, tail)) = line.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        let Some(time) = parse_clock(stamp, false) else {
            break;
        };
        times.push(time);
        line = tail;
    }
    let text = line.trim();
    if drafts.len() + times.len() > MAX_LINES {
        return Err(ParseError::TimelineTooLarge);
    }
    // 重复时间戳会复制正文。先限制展开体积，再分配字符串。
    *remaining = remaining
        .checked_sub(text.len().saturating_mul(times.len()))
        .ok_or(ParseError::TimelineTooLarge)?;
    drafts.extend(
        times
            .into_iter()
            .map(|start_ms| Draft::plain(start_ms, text.to_owned())),
    );
    Ok(())
}

fn parse_clock(input: &str, hours: bool) -> Option<u64> {
    let (minutes, tail) = input.trim().split_once(':')?;
    let (hour, minutes, seconds) = if hours {
        let (minute, second) = tail.split_once(':')?;
        (unsigned(minutes)?, unsigned(minute)?, second)
    } else {
        (0, unsigned(minutes)?, tail)
    };
    let (seconds, fraction) = seconds.split_once(['.', ',', ':']).unwrap_or((seconds, ""));
    if seconds.len() > 2 {
        return None;
    }
    let seconds = unsigned(seconds)?;
    let milliseconds = match fraction.len() {
        0 => 0,
        1 => unsigned(fraction)? * 100,
        2 => unsigned(fraction)? * 10,
        3 => unsigned(fraction)?,
        _ => return None,
    };
    let total = hour
        .checked_mul(3_600)?
        .checked_add(minutes.checked_mul(60)?)?
        .checked_add(seconds)?;
    // 给偏移与末行补时保留余量，并避免畸形标签制造极大时间戳。
    total
        .checked_mul(1_000)?
        .checked_add(milliseconds)
        .filter(|ms| *ms <= i64::MAX as u64)
}

fn unsigned(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_words_preserves_zero_duration_yrc_space() {
        let yrc = b"[1000,1000](1000,400,0)Hello(1400,0,0) (1400,600,0)World";
        let doc = parse(yrc, None, None, None).unwrap();
        assert_eq!(doc.format, Format::Yrc);
        let words = &doc.lines[0].words;
        assert_eq!(
            words,
            &[
                Word {
                    start_ms: 1_000,
                    end_ms: 1_400,
                    text: "Hello".into(),
                },
                Word {
                    start_ms: 1_400,
                    end_ms: 1_400,
                    text: " ".into(),
                },
                Word {
                    start_ms: 1_400,
                    end_ms: 2_000,
                    text: "World".into(),
                },
            ]
        );
        let joined: String = words.iter().map(|word| word.text.as_str()).collect();
        assert_eq!(joined, "Hello World");
    }

    #[test]
    fn non_relative_words_extend_line_end_within_next_line_start() {
        let yrc = concat!(
            "[1000,1000](1000,600,0)A(1600,1000,0)B\n",
            "[2400,1000](2400,600,0)C(3000,700,0)D\n",
        );
        let doc = parse(yrc.as_bytes(), None, None, None).unwrap();
        assert_eq!(doc.lines.len(), 2);
        // 首行末字延音到 2600ms，受下一行起点 2400ms 约束，扩展到 2400ms 且末字不丢。
        assert_eq!(doc.lines[0].end_ms, 2_400);
        assert_eq!(doc.lines[0].words.len(), 2);
        assert_eq!(doc.lines[0].words[1].start_ms, 1_600);
        assert_eq!(doc.lines[0].words[1].end_ms, 2_400);
        assert_eq!(doc.lines[0].words[1].text, "B");
        // 末行无下一行，行尾可扩展到末字延音 3700ms，末字 D 不被截成 0 时长丢弃。
        assert_eq!(doc.lines[1].end_ms, 3_700);
        assert_eq!(doc.lines[1].words.len(), 2);
        assert_eq!(doc.lines[1].words[1].start_ms, 3_000);
        assert_eq!(doc.lines[1].words[1].end_ms, 3_700);
        assert_eq!(doc.lines[1].words[1].text, "D");
    }

    #[test]
    fn negative_and_early_word_timestamps_are_clamped_instead_of_dropped() {
        let yrc = b"[1000,3000](-200,500,0)Pre(800,400,0)Early(1200,1000,0)Main";
        let doc = parse(yrc, None, None, None).unwrap();
        let words = &doc.lines[0].words;
        assert_eq!(
            words,
            &[
                Word {
                    start_ms: 1_000,
                    end_ms: 1_000,
                    text: "Pre".into(),
                },
                Word {
                    start_ms: 1_000,
                    end_ms: 1_200,
                    text: "Early".into(),
                },
                Word {
                    start_ms: 1_200,
                    end_ms: 2_200,
                    text: "Main".into(),
                },
            ]
        );
    }

    #[test]
    fn long_absolute_line_is_not_misclassified_as_relative_offset() {
        // 绝对时间长行：全部或首字略早于行首，不得被误判为相对偏移而整体右移丢失。
        let early_all = b"[20000,5000](19000,500,0)A(19500,500,0)B";
        let doc = parse(early_all, None, None, None).unwrap();
        assert_eq!(doc.lines[0].words.len(), 2);
        assert_eq!(doc.lines[0].words[0].start_ms, 20_000);
        assert_eq!(doc.lines[0].words[0].end_ms, 20_000);
        assert_eq!(doc.lines[0].words[1].start_ms, 20_000);
        assert_eq!(doc.lines[0].words[1].end_ms, 20_000);

        let long_early_head = b"[5000,20000](4500,500,0)Lead(5000,5000,0)Body";
        let doc = parse(long_early_head, None, None, None).unwrap();
        assert_eq!(
            doc.lines[0].words,
            vec![
                Word {
                    start_ms: 5_000,
                    end_ms: 5_000,
                    text: "Lead".into(),
                },
                Word {
                    start_ms: 5_000,
                    end_ms: 10_000,
                    text: "Body".into(),
                },
            ]
        );

        // 真正以 0 起始的非 KRC 长行相对偏移仍能被正确识别。
        let long_relative = b"[5000,10000](0,3000,0)First(3000,7000,0)Second";
        let doc = parse(long_relative, None, None, None).unwrap();
        assert_eq!(
            doc.lines[0].words,
            vec![
                Word {
                    start_ms: 5_000,
                    end_ms: 8_000,
                    text: "First".into(),
                },
                Word {
                    start_ms: 8_000,
                    end_ms: 15_000,
                    text: "Second".into(),
                },
            ]
        );
    }

    #[test]
    fn companion_filters_placeholder_slashes() {
        let main = concat!(
            "[00:01.00]Line 1\n",
            "[00:02.00]Line 2\n",
            "[00:03.00]Line 3\n",
            "[00:04.00]Line 4\n",
            "[00:05.00]Line 5\n",
            "[00:06.00]Line 6\n",
        );
        let translation = concat!(
            "[00:01.00]//\n",
            "[00:02.00] / \n",
            "[00:03.00] // \n",
            "[00:04.00]/\n",
            "[00:05.00]Real Translation\n",
            "[00:06.00]A / B\n",
        );
        let romanization = concat!(
            "[00:01.00]//\n",
            "[00:02.00]/\n",
            "[00:03.00] // \n",
            "[00:04.00] / \n",
            "[00:05.00]Real Romaji\n",
            "[00:06.00]x//y\n",
        );

        let doc = parse(
            main.as_bytes(),
            Some(translation.as_bytes()),
            Some(romanization.as_bytes()),
            None,
        )
        .unwrap();
        assert_eq!(doc.lines.len(), 6);
        for line in &doc.lines[..4] {
            assert_eq!(line.translation, None);
            assert_eq!(line.romanization, None);
        }
        assert_eq!(
            doc.lines[4].translation.as_deref(),
            Some("Real Translation")
        );
        assert_eq!(doc.lines[4].romanization.as_deref(), Some("Real Romaji"));
        assert_eq!(doc.lines[5].translation.as_deref(), Some("A / B"));
        assert_eq!(doc.lines[5].romanization.as_deref(), Some("x//y"));

        let embedded = concat!("[00:01.00]Original\n", "[00:01.00]内嵌译文\n",);
        let placeholder_only_ext = "[00:01.00]//\n[00:02.00] / \n";
        let local_doc = parse_local_with_options(
            embedded.as_bytes(),
            Some(placeholder_only_ext.as_bytes()),
            None,
            ParseOptions::default(),
        )
        .unwrap();
        assert_eq!(local_doc.lines.len(), 1);
        assert_eq!(local_doc.lines[0].translation.as_deref(), Some("内嵌译文"));

        let plain_local = "[00:01.00]Solo Line\n";
        let local_none = parse_local_with_options(
            plain_local.as_bytes(),
            Some(placeholder_only_ext.as_bytes()),
            None,
            ParseOptions::default(),
        )
        .unwrap();
        assert_eq!(local_none.lines[0].translation, None);
    }
}
