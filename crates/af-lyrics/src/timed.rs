//! 逐字格式的时间标记和包装解析。

use std::borrow::Cow;

use serde::Deserialize;

use super::{Draft, Format, MAX_LINES, ParseError, WordDraft, offset_tag, unsigned};

#[derive(Deserialize)]
pub(crate) struct KrcLanguage {
    pub(crate) content: Option<Vec<KrcLanguageEntry>>,
}

#[derive(Deserialize)]
pub(crate) struct KrcLanguageEntry {
    #[serde(rename = "type")]
    pub(crate) content_type: i32,
    #[serde(rename = "lyricContent")]
    pub(crate) lyric_content: Option<Vec<Option<Vec<String>>>>,
}

#[derive(Clone, Copy)]
enum WordMarker {
    Qrc,
    Yrc,
    Krc,
}

pub(super) fn yrc_body(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    Some(value.get("yrc")?.get("lyric")?.as_str()?.to_owned())
}

pub(super) fn qrc_body<'a>(text: &'a str, xml: &roxmltree::Document<'_>) -> Option<Cow<'a, str>> {
    let attribute = xml
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name().eq_ignore_ascii_case("Lyric_1"))
        .find_map(|node| {
            node.attributes()
                .find(|attribute| attribute.name().eq_ignore_ascii_case("LyricContent"))
        })?;
    // XML 的属性值规范化会折叠字面换行。取已验证属性的原文保留逐行边界。
    Some(crate::html::decode_html_entities(
        text.get(attribute.range_value())?,
    ))
}

/// 在 KRC 文本中查找首个合法 `[language:<base64>]` 标签的 Base64 正文。
pub(crate) fn find_krc_language_encoded(krc: &str) -> Option<&str> {
    const PREFIX: &str = "[language:";
    let mut search = 0usize;
    while let Some(rel) = krc[search..].find(PREFIX) {
        let start = search + rel + PREFIX.len();
        let end_rel = krc[start..].find(']')?;
        let encoded = &krc[start..start + end_rel];
        if !encoded.is_empty()
            && encoded
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        {
            return Some(encoded);
        }
        search = start;
    }
    None
}

/// 解析 KRC `[language:<base64>]` JSON 负载。
pub(crate) fn decode_krc_language(krc: &str) -> Option<KrcLanguage> {
    let encoded = find_krc_language_encoded(krc)?;
    let decoded = crate::base64::decode(encoded).ok()?;
    serde_json::from_slice(&decoded).ok()
}

pub(super) fn parse(text: &str) -> Result<Option<(Format, Vec<Draft>)>, ParseError> {
    let mut sets = [const { Vec::new() }; 5];
    let mut count = 0;
    for line in text.lines() {
        if let Some((format, draft)) = parse_line(line.trim()) {
            count += 1;
            if count > MAX_LINES {
                return Err(ParseError::TimelineTooLarge);
            }
            sets[format as usize].push(draft);
        }
    }
    // 混合载荷优先保留逐字行，顺序与 WPF 格式识别一致。
    let formats = [
        Format::Krc,
        Format::Yrc,
        Format::LyricifySyllable,
        Format::Qrc,
        Format::LyricifyLines,
    ];
    let parsed = formats
        .into_iter()
        .zip(sets)
        .find(|(_, drafts)| !drafts.is_empty());
    if let Some((Format::Krc, mut drafts)) = parsed {
        krc_annotations(text, &mut drafts);
        return Ok(Some((Format::Krc, drafts)));
    }
    Ok(parsed)
}

fn krc_annotations(text: &str, drafts: &mut [Draft]) {
    let offset = text
        .lines()
        .filter_map(offset_tag)
        .next_back()
        .unwrap_or_default();
    if offset != 0 {
        for draft in &mut *drafts {
            let start = (draft.start_ms as i64).saturating_add(offset);
            draft.start_ms = start.max(0) as u64;
            draft.end_ms = draft
                .end_ms
                .map(|end| (end as i64).saturating_add(offset).max(0) as u64);
            if start < 0 {
                for word in &mut draft.words {
                    word.start_ms = word.start_ms.saturating_add(start);
                    word.end_ms = word.end_ms.saturating_add(start);
                }
            }
        }
    }
    let Some(entries) = decode_krc_language(text).and_then(|data| data.content) else {
        return;
    };
    if let Some(lines) = entries
        .iter()
        .find(|entry| entry.content_type == 1)
        .and_then(|entry| entry.lyric_content.as_ref())
    {
        // 翻译的空槽位必须保留原行号，匹配发生在排序前。
        for (draft, row) in drafts.iter_mut().zip(lines) {
            draft.translation = row
                .as_ref()
                .and_then(|words| words.first())
                .and_then(|text| usable_note(text));
        }
    }
    if let Some(lines) = entries
        .iter()
        .find(|entry| entry.content_type == 0)
        .and_then(|entry| entry.lyric_content.as_ref())
    {
        // 行数与 KRC 行严格对齐时才贴合罗马音；对不上则安全放弃，避免整首错位。
        if lines.len() == drafts.len() {
            for (draft, row) in drafts.iter_mut().zip(lines) {
                draft.romanization = row.as_ref().and_then(|words| usable_note(&words.concat()));
            }
        } else {
            let non_empty = drafts.iter().filter(|draft| !draft.text.is_empty()).count();
            if non_empty == lines.len() {
                for (draft, row) in drafts
                    .iter_mut()
                    .filter(|draft| !draft.text.is_empty())
                    .zip(lines)
                {
                    draft.romanization =
                        row.as_ref().and_then(|words| usable_note(&words.concat()));
                }
            }
        }
    }
}

fn usable_note(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() && text != "//").then(|| text.to_owned())
}

enum Kind {
    Krc,
    Yrc,
    LyricifySyllable,
    Qrc,
    LyricifyLines,
}

fn parse_line(line: &str) -> Option<(Kind, Draft)> {
    let (header, body) = line.strip_prefix('[')?.split_once(']')?;
    let Some((start, tail)) = header.split_once(',') else {
        let property = unsigned(header)?;
        let words = suffix_words(body);
        let start = words.iter().map(|word| word.start_ms).min()?.max(0) as u64;
        let end = words.iter().map(|word| word.end_ms).max()?.max(0) as u64;
        let mut draft = word_line(start, end, body, WordMarker::Qrc, words);
        draft.is_background = (6..=8).contains(&property);
        return Some((Kind::LyricifySyllable, draft));
    };
    let start = unsigned(start)?.min(i64::MAX as u64);
    let tail = unsigned(tail)?.min(i64::MAX as u64);
    let end = start.saturating_add(tail).min(i64::MAX as u64);
    let body_trimmed = body.trim_start();
    if match_marker_at(body_trimmed, WordMarker::Krc, 0).is_some() {
        let words = prefix_words(body_trimmed, WordMarker::Krc);
        return Some((
            Kind::Krc,
            word_line(start, end, body_trimmed, WordMarker::Krc, words),
        ));
    }
    if match_marker_at(body_trimmed, WordMarker::Yrc, 0).is_some() {
        let words = prefix_words(body_trimmed, WordMarker::Yrc);
        return Some((
            Kind::Yrc,
            word_line(start, end, body_trimmed, WordMarker::Yrc, words),
        ));
    }
    if next_marker(body, WordMarker::Qrc, 0).is_some() {
        return Some((
            Kind::Qrc,
            word_line(start, end, body, WordMarker::Qrc, suffix_words(body)),
        ));
    }
    let mut draft = Draft::plain(start, body.trim().to_owned());
    draft.end_ms = Some(tail);
    Some((Kind::LyricifyLines, draft))
}

fn word_line(start: u64, end: u64, body: &str, marker: WordMarker, words: Vec<WordDraft>) -> Draft {
    let mut draft = Draft::plain(start, strip_markers(body, marker).trim().to_owned());
    draft.end_ms = Some(end);
    draft.words = words;
    draft
}

fn strip_markers(body: &str, marker: WordMarker) -> String {
    let mut out = String::with_capacity(body.len());
    let mut copied_until = 0usize;
    let mut pos = 0usize;
    while let Some((start, end, _, _)) = next_marker(body, marker, pos) {
        out.push_str(&body[copied_until..start]);
        copied_until = end;
        pos = end;
    }
    out.push_str(&body[copied_until..]);
    out
}

fn suffix_words(body: &str) -> Vec<WordDraft> {
    let mut previous = 0usize;
    let mut words = Vec::new();
    while let Some((start, end, start_str, dur_str)) = next_marker(body, WordMarker::Qrc, previous)
    {
        if let Some(word) = build_word(start_str, dur_str, &body[previous..start]) {
            words.push(word);
        }
        previous = end;
    }
    words
}

fn prefix_words(body: &str, marker: WordMarker) -> Vec<WordDraft> {
    let mut markers = Vec::new();
    let mut pos = 0usize;
    while let Some(found) = next_marker(body, marker, pos) {
        pos = found.1;
        markers.push(found);
    }
    let mut words = Vec::with_capacity(markers.len());
    for (idx, &(_, begin, start_str, dur_str)) in markers.iter().enumerate() {
        let end = markers.get(idx + 1).map_or(body.len(), |next| next.0);
        if let Some(word) = build_word(start_str, dur_str, &body[begin..end]) {
            words.push(word);
        }
    }
    words
}

fn build_word(start_str: &str, dur_str: &str, text: &str) -> Option<WordDraft> {
    let start_ms: i64 = start_str.parse().ok()?;
    let duration: i64 = dur_str.parse().ok()?;
    Some(WordDraft {
        start_ms,
        end_ms: start_ms.saturating_add(duration),
        text: text.to_owned(),
    })
}

fn next_marker(body: &str, marker: WordMarker, from: usize) -> Option<(usize, usize, &str, &str)> {
    let bytes = body.as_bytes();
    let open = match marker {
        WordMarker::Qrc | WordMarker::Yrc => b'(',
        WordMarker::Krc => b'<',
    };
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == open
            && let Some((end, start_str, dur_str)) = match_marker_at(body, marker, i)
        {
            return Some((i, end, start_str, dur_str));
        }
        i += 1;
    }
    None
}

fn match_marker_at(body: &str, marker: WordMarker, pos: usize) -> Option<(usize, &str, &str)> {
    let bytes = body.as_bytes();
    let (open, close, has_third, third_signed) = match marker {
        WordMarker::Qrc => (b'(', b')', false, false),
        WordMarker::Yrc => (b'(', b')', true, true),
        WordMarker::Krc => (b'<', b'>', true, false),
    };
    if bytes.get(pos) != Some(&open) {
        return None;
    }
    let mut cursor = pos + 1;
    let start_begin = cursor;
    cursor = consume_int(bytes, cursor, true)?;
    let start_str = &body[start_begin..cursor];

    if bytes.get(cursor) != Some(&b',') {
        return None;
    }
    cursor += 1;
    let dur_begin = cursor;
    cursor = consume_int(bytes, cursor, false)?;
    let dur_str = &body[dur_begin..cursor];

    if has_third {
        if bytes.get(cursor) != Some(&b',') {
            return None;
        }
        cursor += 1;
        cursor = consume_int(bytes, cursor, third_signed)?;
    }

    if bytes.get(cursor) != Some(&close) {
        return None;
    }
    Some((cursor + 1, start_str, dur_str))
}

fn consume_int(bytes: &[u8], mut cursor: usize, allow_minus: bool) -> Option<usize> {
    if allow_minus && bytes.get(cursor) == Some(&b'-') {
        cursor += 1;
    }
    let digits_start = cursor;
    while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
        cursor += 1;
    }
    (cursor > digits_start).then_some(cursor)
}
