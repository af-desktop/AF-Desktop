//! 基于 `roxmltree` 的原生 TTML 解析（逐音节/逐行、背景人声、行内与 `<head>` 译文/音译）。

use std::collections::{BTreeMap, HashMap};

use roxmltree::{Document as XmlDoc, Node};

use super::{Draft, MAX_LINES, ParseError, WordDraft};

const TTML_NAMESPACE: &str = "http://www.w3.org/ns/ttml";
const MAX_XML_DEPTH: usize = 64;

pub(super) fn is_document(xml: &XmlDoc<'_>) -> bool {
    let tag = xml.root_element().tag_name();
    tag.name().eq_ignore_ascii_case("tt") && tag.namespace() == Some(TTML_NAMESPACE)
}

pub(super) fn parse(xml: &XmlDoc<'_>) -> Result<Vec<Draft>, ParseError> {
    let mut paragraphs = 0usize;
    for node in xml.descendants().filter(Node::is_element) {
        if node.ancestors().nth(MAX_XML_DEPTH).is_some() {
            return Err(ParseError::TimelineTooLarge);
        }
        if node.tag_name().name() == "p" {
            paragraphs += 1;
            if paragraphs > MAX_LINES
                || node
                    .ancestors()
                    .skip(1)
                    .any(|parent| parent.is_element() && parent.tag_name().name() == "p")
            {
                return Err(ParseError::TimelineTooLarge);
            }
        }
    }

    let translations = parse_head_translations(xml);
    let transliterations = parse_head_transliterations(xml);
    let mut drafts = Vec::new();

    for p in xml
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "p")
    {
        let key = attr(p, "key").map(str::trim).filter(|k| !k.is_empty());
        let mut parts = LineParts::default();
        collect_parts(p, &mut parts, false);

        let Some(mut main_line) = build_main_line(p, parts.main) else {
            continue;
        };
        let mut bg_line = build_bg_line(parts.bg);

        if let Some(key) = key {
            if let Some(entries) = translations.get(key) {
                if let Some(rep) = entries.replacement.as_ref() {
                    apply_replacement(&mut main_line, bg_line.as_mut(), rep);
                }
                if !entries.subtitles.is_empty() {
                    apply_subtitles(&mut main_line, bg_line.as_mut(), &entries.subtitles);
                }
            }
            if let Some(roman) = transliterations.get(key)
                && main_line.romanization.is_none()
            {
                main_line.romanization = Some(roman.clone());
            }
        }

        // `<head>` 中的标注优先，行内 `ttm:role` 仅补充尚未出现的字段。
        apply_inline_notes(&mut main_line, parts.main_notes);
        if let Some(bg) = bg_line.as_mut() {
            apply_inline_notes(bg, parts.bg_notes);
        }

        drafts.push(main_line.into_draft(false));
        if let Some(bg) = bg_line {
            drafts.push(bg.into_draft(true));
        }
        if drafts.len() > MAX_LINES {
            return Err(ParseError::TimelineTooLarge);
        }
    }

    Ok(drafts)
}

#[derive(Default)]
struct InlineNotes {
    translations: BTreeMap<String, String>,
    romanization: Option<String>,
}

#[derive(Default)]
struct LineParts {
    main: Vec<WordDraft>,
    bg: Vec<WordDraft>,
    main_notes: InlineNotes,
    bg_notes: InlineNotes,
}

impl LineParts {
    fn words(&mut self, is_bg: bool) -> &mut Vec<WordDraft> {
        if is_bg { &mut self.bg } else { &mut self.main }
    }

    fn notes(&mut self, is_bg: bool) -> &mut InlineNotes {
        if is_bg {
            &mut self.bg_notes
        } else {
            &mut self.main_notes
        }
    }
}

struct ParsedLine {
    start_ms: u64,
    end_ms: Option<u64>,
    text: String,
    words: Vec<WordDraft>,
    translations: BTreeMap<String, String>,
    romanization: Option<String>,
}

impl ParsedLine {
    fn into_draft(self, is_background: bool) -> Draft {
        let translation = self
            .translations
            .get("zh")
            .map(String::as_str)
            .filter(|text| !text.trim().is_empty())
            .or_else(|| {
                self.translations
                    .values()
                    .map(String::as_str)
                    .find(|text| !text.trim().is_empty())
            })
            .map(|text| text.trim().to_owned());
        let romanization = self
            .romanization
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        let text = if self.words.is_empty() {
            self.text
        } else {
            let joined: String = self.words.iter().map(|word| word.text.as_str()).collect();
            joined.trim().to_owned()
        };
        Draft {
            start_ms: self.start_ms,
            end_ms: self.end_ms,
            text,
            words: self.words,
            is_background,
            translation,
            romanization,
        }
    }
}

struct ReplacementValue {
    text: String,
    span_texts: Vec<String>,
}

#[derive(Default)]
struct HeadTranslationGroup {
    replacement: Option<ReplacementValue>,
    subtitles: Vec<(String, String)>,
}

fn attr<'a>(node: Node<'a, '_>, local_name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attribute| attribute.name() == local_name)
        .map(|attribute| attribute.value())
}

fn inline_role(role: Option<&str>) -> Option<InlineRole> {
    let role = role?;
    if role.eq_ignore_ascii_case("x-translation") {
        Some(InlineRole::Translation)
    } else if role.eq_ignore_ascii_case("x-roman") {
        Some(InlineRole::Roman)
    } else {
        None
    }
}

#[derive(Clone, Copy)]
enum InlineRole {
    Translation,
    Roman,
}

fn collect_parts(parent: Node<'_, '_>, parts: &mut LineParts, is_bg_context: bool) {
    for child in parent.children() {
        if child.is_text() {
            if let Some(raw) = child.text() {
                append_to_previous(raw, parts.words(is_bg_context));
            }
            continue;
        }
        if !child.is_element() {
            continue;
        }
        if child.tag_name().name() != "span" {
            collect_parts(child, parts, is_bg_context);
            continue;
        }

        let role = attr(child, "role");
        if let Some(kind) = inline_role(role) {
            let text = normalize_spaces(&collect_all_text(child));
            if !text.is_empty() {
                let notes = parts.notes(is_bg_context);
                match kind {
                    InlineRole::Translation => {
                        let lang = attr(child, "lang").unwrap_or_default();
                        notes
                            .translations
                            .entry(normalize_lang_key(lang))
                            .or_insert(text);
                    }
                    InlineRole::Roman => {
                        notes.romanization.get_or_insert(text);
                    }
                }
            }
            continue;
        }

        let is_bg_span = role.is_some_and(|value| value.eq_ignore_ascii_case("x-bg"));
        let is_bg = is_bg_context || is_bg_span;
        // Apple 与 AMLL 的 `x-bg` 都是装着逐词 span 的容器，即使自带时间属性也不压成单个音节。
        if !is_bg_span && let Some(begin_str) = attr(child, "begin") {
            if let Some(begin_ms) = parse_time_ms(begin_str) {
                let end_ms = parse_end_ms(child, begin_ms).unwrap_or(begin_ms);
                let target = parts.words(is_bg);
                let normalized = normalize_text(&collect_all_text(child));
                let text = move_leading_spaces_to_previous(&normalized, target);
                if !text.is_empty() {
                    target.push(WordDraft {
                        start_ms: begin_ms,
                        end_ms,
                        text,
                    });
                }
            }
            continue;
        }

        collect_parts(child, parts, is_bg);
    }
}

fn build_main_line(p: Node<'_, '_>, words: Vec<WordDraft>) -> Option<ParsedLine> {
    if !words.is_empty() {
        let start_ms = words.first()?.start_ms.max(0) as u64;
        let end_ms = Some(words.last()?.end_ms.max(0) as u64);
        return Some(ParsedLine {
            start_ms,
            end_ms,
            text: String::new(),
            words,
            translations: BTreeMap::new(),
            romanization: None,
        });
    }

    let begin_ms = parse_time_ms(attr(p, "begin")?)?;
    let end_ms = parse_end_ms(p, begin_ms).map(|end| end.max(0) as u64);
    let text = normalize_text(&collect_lyric_text(p)).trim().to_owned();
    if text.is_empty() {
        return None;
    }
    Some(ParsedLine {
        start_ms: begin_ms.max(0) as u64,
        end_ms,
        text,
        words: Vec::new(),
        translations: BTreeMap::new(),
        romanization: None,
    })
}

fn build_bg_line(mut words: Vec<WordDraft>) -> Option<ParsedLine> {
    if words.is_empty() {
        return None;
    }
    trim_bg_bracket_inner_spaces(&mut words);
    let start_ms = words.first()?.start_ms.max(0) as u64;
    let end_ms = Some(words.last()?.end_ms.max(0) as u64);
    Some(ParsedLine {
        start_ms,
        end_ms,
        text: String::new(),
        words,
        translations: BTreeMap::new(),
        romanization: None,
    })
}

fn parse_head_translations(xml: &XmlDoc<'_>) -> HashMap<String, HeadTranslationGroup> {
    let mut map: HashMap<String, HeadTranslationGroup> = HashMap::new();
    for node in xml
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "translation")
    {
        let kind = attr(node, "type").unwrap_or_default().trim();
        let lang = attr(node, "lang").unwrap_or_default().trim();
        let is_replacement = kind.eq_ignore_ascii_case("replacement");
        let is_subtitle = kind.eq_ignore_ascii_case("subtitle");
        if !is_replacement && !is_subtitle {
            continue;
        }
        for child in node
            .children()
            .filter(|child| child.is_element() && child.tag_name().name() == "text")
        {
            let Some(key) = attr(child, "for").map(str::trim).filter(|k| !k.is_empty()) else {
                continue;
            };
            let text = normalize_text(&collect_all_text(child)).trim().to_owned();
            if text.is_empty() {
                continue;
            }
            let group = map.entry(key.to_owned()).or_default();
            if is_replacement {
                if group.replacement.is_none() {
                    group.replacement = Some(ReplacementValue {
                        text,
                        span_texts: extract_timed_span_texts(child),
                    });
                }
            } else {
                group.subtitles.push((lang.to_owned(), text));
            }
        }
    }
    map
}

fn parse_head_transliterations(xml: &XmlDoc<'_>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for node in xml
        .descendants()
        .filter(|node| node.is_element() && node.tag_name().name() == "transliteration")
    {
        for child in node
            .children()
            .filter(|child| child.is_element() && child.tag_name().name() == "text")
        {
            let Some(key) = attr(child, "for").map(str::trim).filter(|k| !k.is_empty()) else {
                continue;
            };
            let text = normalize_spaces(&collect_all_text(child));
            if !text.is_empty() {
                map.entry(key.to_owned()).or_insert(text);
            }
        }
    }
    map
}

fn extract_timed_span_texts(parent: Node<'_, '_>) -> Vec<String> {
    parent
        .children()
        .filter_map(|child| {
            if child.is_element()
                && child.tag_name().name() == "span"
                && attr(child, "begin").is_some_and(|begin| !begin.trim().is_empty())
            {
                let text = normalize_text(&collect_all_text(child));
                (!text.is_empty()).then_some(text)
            } else {
                None
            }
        })
        .collect()
}

fn apply_replacement(
    main: &mut ParsedLine,
    bg: Option<&mut ParsedLine>,
    replacement: &ReplacementValue,
) {
    let (main_text, bg_text) = if bg.is_some() {
        let (head, bracket) = split_first_bracket_segment(&replacement.text);
        (
            head,
            bracket.map(|segment| trim_outer_bracket_spaces(&segment)),
        )
    } else {
        (normalize_spaces(&replacement.text), None)
    };

    if !main.words.is_empty() {
        let replaced_by_spans = bg.is_none()
            && !replacement.span_texts.is_empty()
            && replacement.span_texts.len() == main.words.len();
        if replaced_by_spans {
            for (word, part) in main.words.iter_mut().zip(&replacement.span_texts) {
                let leading_len = word.text.len() - word.text.trim_start().len();
                let trailing_start = word.text.trim_end().len();
                let leading = &word.text[..leading_len];
                let trailing = &word.text[trailing_start..];
                word.text = format!("{leading}{}{trailing}", normalize_text(part));
            }
        } else {
            replace_words_text(&mut main.words, &main_text);
        }
    } else {
        main.text = main_text;
    }

    if let (Some(bg_line), Some(text)) = (bg, bg_text) {
        if !bg_line.words.is_empty() {
            replace_words_text(&mut bg_line.words, &text);
        } else {
            bg_line.text = text;
        }
    }
}

fn apply_subtitles(
    main: &mut ParsedLine,
    bg: Option<&mut ParsedLine>,
    subtitles: &[(String, String)],
) {
    let mut main_map = BTreeMap::new();
    for (lang, value) in subtitles {
        main_map
            .entry(normalize_lang_key(lang))
            .or_insert_with(|| value.clone());
    }

    if let Some(bg_line) = bg {
        let keys: Vec<_> = main_map.keys().cloned().collect();
        for key in keys {
            if let Some(value) = main_map.get(&key).cloned() {
                let (head, inner) = split_subtitle_by_parentheses(&value);
                main_map.insert(key.clone(), head);
                if let Some(inner) = inner {
                    bg_line.translations.entry(key).or_insert(inner);
                }
            }
        }
    }

    for (lang, text) in main_map {
        main.translations.entry(lang).or_insert(text);
    }
}

fn apply_inline_notes(line: &mut ParsedLine, notes: InlineNotes) {
    for (lang, text) in notes.translations {
        line.translations.entry(lang).or_insert(text);
    }
    if line.romanization.is_none() {
        line.romanization = notes.romanization;
    }
}

fn replace_words_text(words: &mut Vec<WordDraft>, new_text: &str) {
    let cleaned = normalize_text(new_text);
    let lens: Vec<usize> = words.iter().map(|word| word.text.len()).collect();
    let total_len: usize = lens.iter().sum();

    if total_len == cleaned.len() && total_len > 0 {
        let mut cursor = 0usize;
        let mut valid_boundaries = true;
        for &len in &lens {
            if !cleaned.is_char_boundary(cursor + len) {
                valid_boundaries = false;
                break;
            }
            cursor += len;
        }
        if valid_boundaries {
            let mut offset = 0usize;
            for (word, len) in words.iter_mut().zip(lens) {
                word.text = cleaned[offset..offset + len].to_owned();
                offset += len;
            }
            return;
        }
    }

    if let (Some(first), Some(last)) = (words.first(), words.last()) {
        let start_ms = first.start_ms;
        let end_ms = last.end_ms;
        words.clear();
        words.push(WordDraft {
            start_ms,
            end_ms,
            text: cleaned,
        });
    }
}

fn collect_all_text(node: Node<'_, '_>) -> String {
    let mut out = String::new();
    for descendant in node.descendants() {
        if descendant.is_text()
            && let Some(text) = descendant.text()
        {
            out.push_str(text);
        }
    }
    out
}

fn collect_lyric_text(parent: Node<'_, '_>) -> String {
    let mut out = String::new();
    for child in parent.children() {
        if child.is_text() {
            if let Some(text) = child.text() {
                out.push_str(text);
            }
        } else if child.is_element() && inline_role(attr(child, "role")).is_none() {
            out.push_str(&collect_lyric_text(child));
        }
    }
    out
}

fn append_to_previous(text: &str, words: &mut [WordDraft]) {
    if let Some(last) = words.last_mut() {
        last.text.push_str(&normalize_text(text));
    }
}

fn move_leading_spaces_to_previous(text: &str, words: &mut [WordDraft]) -> String {
    let trimmed = text.trim_start();
    let leading = &text[..text.len() - trimmed.len()];
    if !leading.is_empty()
        && let Some(last) = words.last_mut()
    {
        last.text.push_str(leading);
        return trimmed.to_owned();
    }
    text.to_owned()
}

fn normalize_text(text: &str) -> String {
    if !text.contains(['\r', '\n']) {
        return text.to_owned();
    }
    text.replace(['\r', '\n'], "")
}

fn normalize_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for part in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

fn normalize_lang_key(lang: &str) -> String {
    let lang = lang.trim();
    if lang.is_empty() {
        "und".to_owned()
    } else if lang.len() >= 2 && lang.as_bytes()[..2].eq_ignore_ascii_case(b"zh") {
        "zh".to_owned()
    } else {
        lang.to_owned()
    }
}

fn trim_bg_bracket_inner_spaces(words: &mut [WordDraft]) {
    if let Some(first) = words.first_mut() {
        first.text = collapse_after_open_bracket(&first.text);
    }
    if let Some(last) = words.last_mut() {
        last.text = collapse_before_close_bracket(&last.text);
    }
}

fn trim_outer_bracket_spaces(text: &str) -> String {
    let after_open = collapse_after_open_bracket(&normalize_text(text));
    collapse_before_close_bracket(&after_open)
}

fn collapse_after_open_bracket(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_ws = String::new();
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending_ws.push(ch);
        } else {
            if !matches!(ch, '(' | '（') {
                out.push_str(&pending_ws);
            }
            pending_ws.clear();
            out.push(ch);
        }
    }
    out.push_str(&pending_ws);
    out
}

fn collapse_before_close_bracket(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        out.push(ch);
        if matches!(ch, ')' | '）') {
            while chars.peek().is_some_and(|next| next.is_whitespace()) {
                chars.next();
            }
        }
    }
    out
}

fn find_first_bracket_span(text: &str) -> Option<(usize, usize, usize, usize)> {
    for (open_idx, ch) in text.char_indices() {
        let close_ch = match ch {
            '(' => ')',
            '（' => '）',
            _ => continue,
        };
        let inner_start = open_idx + ch.len_utf8();
        if let Some(rel_close) = text[inner_start..].find(close_ch) {
            let inner_end = inner_start + rel_close;
            let close_end = inner_end + close_ch.len_utf8();
            return Some((open_idx, inner_start, inner_end, close_end));
        }
    }
    None
}

fn split_first_bracket_segment(text: &str) -> (String, Option<String>) {
    let normalized = normalize_text(text);
    let Some((open_idx, _, _, close_end)) = find_first_bracket_span(&normalized) else {
        return (normalize_spaces(&normalized), None);
    };
    let segment = normalized[open_idx..close_end].to_owned();
    let mut main = normalized;
    main.replace_range(open_idx..close_end, "");
    (normalize_spaces(&main), Some(segment))
}

fn split_subtitle_by_parentheses(value: &str) -> (String, Option<String>) {
    let normalized = normalize_text(value);
    let Some((open_idx, inner_start, inner_end, close_end)) = find_first_bracket_span(&normalized)
    else {
        return (normalize_spaces(&normalized), None);
    };
    let inner = normalize_spaces(&normalized[inner_start..inner_end]);
    let mut main = normalized;
    main.replace_range(open_idx..close_end, "");
    let main = normalize_spaces(&main);
    let bg = (!inner.is_empty()).then_some(inner);
    (main, bg)
}

fn parse_end_ms(node: Node<'_, '_>, begin_ms: i64) -> Option<i64> {
    attr(node, "end").and_then(parse_time_ms).or_else(|| {
        attr(node, "dur")
            .and_then(parse_time_ms)
            .map(|d| begin_ms.saturating_add(d))
    })
}

fn parse_time_ms(value: &str) -> Option<i64> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(ms_str) = value
        .strip_suffix("ms")
        .or_else(|| value.strip_suffix("MS"))
    {
        let ms: f64 = ms_str.trim().parse().ok()?;
        return finite_ms(ms);
    }
    let (body, scale) = if let Some(rest) = value.strip_suffix(['s', 'S']) {
        (rest, 1_000.0)
    } else if let Some(rest) = value.strip_suffix(['m', 'M']) {
        (rest, 60_000.0)
    } else if let Some(rest) = value.strip_suffix(['h', 'H']) {
        (rest, 3_600_000.0)
    } else {
        (value, 1_000.0)
    };

    if body.contains(':') {
        let parts: Vec<&str> = body.split(':').collect();
        let seconds = match parts.as_slice() {
            [minutes, secs] => minutes.parse::<f64>().ok()? * 60.0 + secs.parse::<f64>().ok()?,
            [hours, minutes, secs] => {
                hours.parse::<f64>().ok()? * 3_600.0
                    + minutes.parse::<f64>().ok()? * 60.0
                    + secs.parse::<f64>().ok()?
            }
            _ => body.replace(':', ".").parse::<f64>().ok()?,
        };
        return finite_ms(seconds * 1_000.0);
    }

    let number: f64 = body.parse().ok()?;
    finite_ms(number * scale)
}

fn finite_ms(ms: f64) -> Option<i64> {
    if !ms.is_finite() || ms < 0.0 || ms > i64::MAX as f64 {
        return None;
    }
    Some(ms.round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_deep_xml_before_recursive_parsing() {
        let xml = format!(
            "<tt xmlns=\"{TTML_NAMESPACE}\">{}{}</tt>",
            "<span>".repeat(70),
            "</span>".repeat(70)
        );
        assert_eq!(
            super::super::parse(xml.as_bytes(), None, None, None),
            Err(ParseError::TimelineTooLarge)
        );
    }

    #[test]
    fn parses_entities_head_translations_dur_and_timed_bg_spans() {
        let ttml = r#"<?xml version="1.0" encoding="UTF-8"?>
<tt xmlns="http://www.w3.org/ns/ttml"
    xmlns:ttm="http://www.w3.org/ns/ttml#metadata"
    xmlns:itunes="http://music.apple.com/lyric-ttml-internal">
  <head>
    <metadata>
      <iTunesMetadata>
        <translations>
          <translation type="subtitle" xml:lang="zh-Hans">
            <text for="L1">主译文 (和声译文)</text>
          </translation>
        </translations>
        <transliterations>
          <transliteration>
            <text for="L1">head roman</text>
          </transliteration>
        </transliterations>
      </iTunesMetadata>
    </metadata>
  </head>
  <body><div>
    <p begin="0.0" dur="4.0" itunes:key="L1">
      <span begin="0.0" dur="1000ms">don&apos;t</span> <span begin="1.0" end="2.0">R&amp;B&#x2019;s</span>
      <span ttm:role="x-roman">inline roman</span>
      <span ttm:role="x-bg" begin="2.0" end="4.0"><span begin="2.0" end="3.0">(bg</span> <span begin="3.0" end="4.0">vocals)</span></span>
    </p>
    <p begin="0:04.000" dur="1.5s">Tom &amp; Jerry<span ttm:role="x-translation" xml:lang="zh-CN">汤姆和杰瑞</span></p>
  </div></body>
</tt>"#;

        let doc = super::super::parse(ttml.as_bytes(), None, None, None).unwrap();
        assert_eq!(doc.lines.len(), 3);
        assert_eq!(doc.lines[0].text, "don't R&B\u{2019}s");
        assert_eq!(doc.lines[0].translation.as_deref(), Some("主译文"));
        assert_eq!(doc.lines[0].romanization.as_deref(), Some("head roman"));
        assert_eq!(doc.lines[0].words.len(), 2);
        assert_eq!(doc.lines[0].words[0].end_ms, 1_000);
        assert!(doc.lines[1].is_background);
        assert_eq!(doc.lines[1].text, "(bg vocals)");
        assert_eq!(doc.lines[1].translation.as_deref(), Some("和声译文"));
        assert_eq!(doc.lines[2].text, "Tom & Jerry");
        assert_eq!(doc.lines[2].start_ms, 4_000);
        assert_eq!(doc.lines[2].end_ms, 5_500);
        assert_eq!(doc.lines[2].translation.as_deref(), Some("汤姆和杰瑞"));
    }
}
