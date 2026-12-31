//! 字幕只贡献起始时间与正文。结束时间由歌词时间轴统一补齐。

use super::{Draft, Format, parse_clock};

pub(super) fn parse(text: &str) -> Option<(Format, Vec<Draft>)> {
    if text
        .lines()
        .any(|line| line.trim().eq_ignore_ascii_case("[Events]"))
    {
        let drafts = parse_ass(text);
        if !drafts.is_empty() {
            return Some((Format::Ass, drafts));
        }
    }
    let drafts = parse_srt(text);
    (!drafts.is_empty()).then_some((Format::Srt, drafts))
}

fn parse_srt(text: &str) -> Vec<Draft> {
    let mut drafts = Vec::new();
    let mut start = None;
    let mut cue = String::new();
    let mut flush = |start: &mut Option<u64>, cue: &mut String| {
        if let Some(start_ms) = start.take() {
            drafts.push(Draft::plain(start_ms, clean(cue)));
        }
        cue.clear();
    };
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            flush(&mut start, &mut cue);
        } else if let Some(begin) = line
            .split_once("-->")
            .and_then(|(begin, _)| parse_clock(begin, true))
        {
            flush(&mut start, &mut cue);
            // 保留完整毫秒精度，避免相差数毫秒的独立字幕被折叠到同一时刻。
            start = Some(begin);
        } else if start.is_some() {
            if !cue.is_empty() {
                cue.push(' ');
            }
            cue.push_str(line);
        }
    }
    flush(&mut start, &mut cue);
    drafts
}

fn parse_ass(text: &str) -> Vec<Draft> {
    let mut drafts = Vec::new();
    let mut in_events = false;
    let mut fields = Some((10, 1, 9));
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_events = line.eq_ignore_ascii_case("[Events]");
            continue;
        }
        if !in_events {
            continue;
        }
        let Some((kind, body)) = line.split_once(':') else {
            continue;
        };
        if kind.eq_ignore_ascii_case("format") {
            let names: Vec<_> = body.split(',').map(str::trim).collect();
            fields = names
                .iter()
                .position(|name| name.eq_ignore_ascii_case("start"))
                .zip(
                    names
                        .iter()
                        .position(|name| name.eq_ignore_ascii_case("text")),
                )
                .map(|(start, text)| (names.len(), start, text));
        } else if kind.eq_ignore_ascii_case("dialogue")
            && let Some((count, start, text)) = fields
        {
            let parts: Vec<_> = body.splitn(count, ',').collect();
            if let Some((start_ms, text)) = parts
                .get(start)
                .and_then(|stamp| parse_clock(stamp, true))
                .zip(parts.get(text))
            {
                drafts.push(Draft::plain(start_ms, clean(text)));
            }
        }
    }
    drafts
}

fn clean(text: &str) -> String {
    let cleaned = strip_markup(text);
    crate::html::decode_html_entities(&cleaned)
        .trim()
        .to_owned()
}

/// 移除 `{...}` ASS 特效标签、`<...>` HTML 标签，并将 `\N` / `\n` / `\h` 替换为空格。
fn strip_markup(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied_until = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                if let Some(close_rel) = text[i + 1..].find('}') {
                    out.push_str(&text[copied_until..i]);
                    i = i + 1 + close_rel + 1;
                    copied_until = i;
                    continue;
                }
            }
            b'<' => {
                if let Some(close_rel) = text[i + 1..].find('>')
                    && close_rel > 0
                {
                    out.push_str(&text[copied_until..i]);
                    i = i + 1 + close_rel + 1;
                    copied_until = i;
                    continue;
                }
            }
            b'\\' => {
                if let Some(&next) = bytes.get(i + 1)
                    && matches!(next, b'N' | b'n' | b'h')
                {
                    out.push_str(&text[copied_until..i]);
                    out.push(' ');
                    i += 2;
                    copied_until = i;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }

    out.push_str(&text[copied_until..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ass_html_and_line_break_escapes() {
        assert_eq!(clean("{\\fad(200,200)}Hello\\Nworld\\h!"), "Hello world !");
        assert_eq!(clean("<i>A&amp;B</i> <> {unclosed"), "A&B <> {unclosed");
        assert_eq!(clean("{}"), "");
    }
}
