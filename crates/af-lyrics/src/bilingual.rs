//! 本地双语歌词按时间戳保守拆分，LRC 与 ASS/SRT 通用。

use std::collections::HashMap;

use crate::{Draft, Format, MAX_LINES, MAX_TIMELINE_BYTES, ParseError, offset_tag, parse_clock};

pub(crate) struct SplitOutcome {
    pub format: Format,
    pub main: Vec<Draft>,
    pub translation: Vec<Draft>,
    pub romanization: Vec<Draft>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum LyricScript {
    Unknown,
    Latin,
    Han,
    Japanese,
    Korean,
}

struct ParsedLrcLine<'a> {
    times: Vec<u64>,
    content: &'a str,
}

/// 在 LRC 解析前按原始行序识别同时间戳的双语/三语成组行。
/// 成组行不到一半或脚本无法区分时返回 `Ok(None)`，由调用方按普通 LRC 解析。
pub(crate) fn split_lrc(text: &str) -> Result<Option<SplitOutcome>, ParseError> {
    let lines: Vec<&str> = text.lines().collect();
    let mut parsed: Vec<Option<ParsedLrcLine<'_>>> = Vec::with_capacity(lines.len());
    let mut occurrences: HashMap<u64, usize> = HashMap::new();
    let mut timed_lines = 0usize;
    let mut offset = 0i64;

    for &raw_line in &lines {
        let trimmed = raw_line.trim();
        if let Some(value) = offset_tag(trimmed) {
            offset = value;
            parsed.push(None);
            continue;
        }
        if let Some(mut line) = parse_lrc_stamps(trimmed) {
            for &time in &line.times {
                *occurrences.entry(time).or_insert(0) += 1;
            }
            line.times.sort_unstable();
            timed_lines += 1;
            parsed.push(Some(line));
        } else {
            parsed.push(None);
        }
    }

    if timed_lines == 0 {
        return Ok(None);
    }

    let mut main = Vec::new();
    let mut translation = Vec::new();
    let mut romanization = Vec::new();
    let mut remaining = MAX_TIMELINE_BYTES;
    let mut pairs = 0usize;
    let mut triplets = 0usize;

    let mut index = 0usize;
    while index < parsed.len() {
        let Some(first) = parsed[index].as_ref() else {
            index += 1;
            continue;
        };
        let mut group_end = index;
        while group_end + 1 < parsed.len()
            && parsed[group_end + 1]
                .as_ref()
                .is_some_and(|next| next.times == first.times)
        {
            group_end += 1;
        }

        let count = group_end - index + 1;
        let can_group =
            matches!(count, 2 | 3) && first.times.iter().all(|time| occurrences[time] == count);

        if can_group {
            let texts: Vec<&str> = (index..=group_end)
                .map(|i| parsed[i].as_ref().unwrap().content)
                .collect();
            if let Some((translated, romanized)) = try_read_bilingual_group(&texts) {
                push_timed_drafts(&mut main, &first.times, first.content, &mut remaining)?;
                push_timed_drafts(&mut translation, &first.times, translated, &mut remaining)?;
                if let Some(romanized) = romanized {
                    push_timed_drafts(&mut romanization, &first.times, romanized, &mut remaining)?;
                    triplets += 1;
                } else {
                    pairs += 1;
                }
                index = group_end + 1;
                continue;
            }
        }

        for item in parsed[index..=group_end].iter().flatten() {
            push_timed_drafts(&mut main, &item.times, item.content, &mut remaining)?;
        }
        index = group_end + 1;
    }

    let grouped_lines = pairs * 2 + triplets * 3;
    if grouped_lines == 0 || grouped_lines * 2 < timed_lines {
        return Ok(None);
    }

    apply_offset(&mut main, offset);
    apply_offset(&mut translation, offset);
    apply_offset(&mut romanization, offset);
    finalize_companion(&mut translation);
    finalize_companion(&mut romanization);

    Ok(Some(SplitOutcome {
        format: Format::Lrc,
        main,
        translation,
        romanization,
    }))
}

/// 对 ASS/SRT 按原始字幕顺序拆分同起始时间的双语/三语成组行。
/// 成组行不到一半或脚本无法区分时保留原始草稿。
pub(crate) fn split_subtitles(format: Format, drafts: Vec<Draft>) -> SplitOutcome {
    let timed_lines = drafts.len();
    if timed_lines == 0 {
        return SplitOutcome {
            format,
            main: drafts,
            translation: Vec::new(),
            romanization: Vec::new(),
        };
    }

    let mut occurrences: HashMap<u64, usize> = HashMap::new();
    for draft in &drafts {
        *occurrences.entry(draft.start_ms).or_insert(0) += 1;
    }

    let mut main = Vec::with_capacity(drafts.len());
    let mut translation = Vec::new();
    let mut romanization = Vec::new();
    let mut pairs = 0usize;
    let mut triplets = 0usize;

    let mut index = 0usize;
    while index < drafts.len() {
        let start_ms = drafts[index].start_ms;
        let mut group_end = index;
        while group_end + 1 < drafts.len() && drafts[group_end + 1].start_ms == start_ms {
            group_end += 1;
        }

        let count = group_end - index + 1;
        let can_group = matches!(count, 2 | 3) && occurrences[&start_ms] == count;

        if can_group {
            let texts: Vec<&str> = drafts[index..=group_end]
                .iter()
                .map(|draft| draft.text.as_str())
                .collect();
            if let Some((translated, romanized)) = try_read_bilingual_group(&texts) {
                main.push(Draft::plain(start_ms, drafts[index].text.clone()));
                translation.push(Draft::plain(start_ms, translated.to_owned()));
                if let Some(romanized) = romanized {
                    romanization.push(Draft::plain(start_ms, romanized.to_owned()));
                    triplets += 1;
                } else {
                    pairs += 1;
                }
                index = group_end + 1;
                continue;
            }
        }

        for draft in &drafts[index..=group_end] {
            main.push(Draft::plain(draft.start_ms, draft.text.clone()));
        }
        index = group_end + 1;
    }

    let grouped_lines = pairs * 2 + triplets * 3;
    if grouped_lines == 0 || grouped_lines * 2 < timed_lines {
        return SplitOutcome {
            format,
            main: drafts,
            translation: Vec::new(),
            romanization: Vec::new(),
        };
    }

    finalize_companion(&mut translation);
    finalize_companion(&mut romanization);

    SplitOutcome {
        format,
        main,
        translation,
        romanization,
    }
}

fn parse_lrc_stamps(mut line: &str) -> Option<ParsedLrcLine<'_>> {
    let mut times = Vec::new();
    while let Some((stamp, tail)) = line.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        let Some(time) = parse_clock(stamp, false) else {
            break;
        };
        times.push(time);
        line = tail;
    }
    if times.is_empty() {
        return None;
    }
    Some(ParsedLrcLine {
        times,
        content: line.trim(),
    })
}

fn push_timed_drafts(
    target: &mut Vec<Draft>,
    times: &[u64],
    text: &str,
    remaining: &mut usize,
) -> Result<(), ParseError> {
    if target.len() + times.len() > MAX_LINES {
        return Err(ParseError::TimelineTooLarge);
    }
    *remaining = remaining
        .checked_sub(text.len().saturating_mul(times.len()))
        .ok_or(ParseError::TimelineTooLarge)?;
    target.extend(times.iter().map(|&ms| Draft::plain(ms, text.to_owned())));
    Ok(())
}

fn apply_offset(drafts: &mut [Draft], offset: i64) {
    if offset == 0 {
        return;
    }
    for draft in drafts {
        draft.start_ms = draft
            .start_ms
            .saturating_add_signed(offset)
            .min(i64::MAX as u64);
    }
}

fn finalize_companion(drafts: &mut Vec<Draft>) {
    drafts.retain(|draft| !draft.text.is_empty());
    drafts.sort_by_key(|draft| draft.start_ms);
}

fn try_read_bilingual_group<'a>(texts: &[&'a str]) -> Option<(&'a str, Option<&'a str>)> {
    let original_script = detect_script(texts[0]);
    let mut translation = texts[1];
    let mut translation_script = detect_script(translation);
    let mut romanization = None;

    if texts.len() == 3 {
        let mut roma = texts[2];
        let mut romanization_script = detect_script(roma);
        if translation_script == LyricScript::Latin && romanization_script != LyricScript::Latin {
            std::mem::swap(&mut translation, &mut roma);
            std::mem::swap(&mut translation_script, &mut romanization_script);
        }
        if original_script == LyricScript::Latin || romanization_script != LyricScript::Latin {
            return None;
        }
        romanization = Some(roma);
    }

    if original_script != LyricScript::Unknown
        && translation_script != LyricScript::Unknown
        && original_script != translation_script
    {
        Some((translation, romanization))
    } else {
        None
    }
}

// 假名或谚文优先于混用的汉字，标点和数字不能作为拆分依据。
fn detect_script(text: &str) -> LyricScript {
    let mut script = LyricScript::Unknown;
    for ch in text.chars() {
        if matches!(ch, '\u{3041}'..='\u{30FA}' | '\u{FF66}'..='\u{FF9D}') {
            return LyricScript::Japanese;
        }
        if matches!(
            ch,
            '\u{1100}'..='\u{11FF}' | '\u{3131}'..='\u{318E}' | '\u{AC00}'..='\u{D7A3}'
        ) {
            return LyricScript::Korean;
        }
        if matches!(ch, '\u{3400}'..='\u{9FFF}') {
            script = LyricScript::Han;
        } else if script == LyricScript::Unknown
            && (ch.is_ascii_alphabetic()
                || (matches!(ch, '\u{00C0}'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}')
                    && ch.is_alphabetic()))
        {
            script = LyricScript::Latin;
        }
    }
    script
}

#[cfg(test)]
mod tests {
    use crate::{Format, ParseOptions, parse, parse_local_with_options};

    fn parse_local(text: &str) -> crate::Document {
        parse_local_with_options(text.as_bytes(), None, None, ParseOptions::default()).unwrap()
    }

    #[test]
    fn paired_lines_become_one_line_with_translation() {
        let payload = "\
[ti:三原色]
[00:07.09]どこかで途切れた物語
[00:07.09]故事不知在哪里中断
[00:11.05]僕らもう一度その先へ
[00:11.05]我们再一次走向故事的延续";
        let doc = parse_local(payload);
        assert_eq!(doc.format, Format::Lrc);
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].text, "どこかで途切れた物語");
        assert_eq!(
            doc.lines[0].translation.as_deref(),
            Some("故事不知在哪里中断")
        );
        assert_eq!(doc.lines[0].start_ms, 7_090);
        assert_eq!(doc.lines[0].end_ms, 11_050);
        assert_eq!(doc.lines[1].text, "僕らもう一度その先へ");
        assert_eq!(
            doc.lines[1].translation.as_deref(),
            Some("我们再一次走向故事的延续")
        );
    }

    #[test]
    fn triplets_carry_translation_and_romanization() {
        let payload = "\
[00:07.09]どこかで途切れた物語
[00:07.09]故事不知在哪里中断
[00:07.09]dokoka de togireta monogatari
[00:11.05]僕らもう一度その先へ
[00:11.05]我们再一次走向故事的延续
[00:11.05]bokura mou ichido sono saki e";
        let doc = parse_local(payload);
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].text, "どこかで途切れた物語");
        assert_eq!(
            doc.lines[0].translation.as_deref(),
            Some("故事不知在哪里中断")
        );
        assert_eq!(
            doc.lines[0].romanization.as_deref(),
            Some("dokoka de togireta monogatari")
        );
    }

    #[test]
    fn romanization_written_before_translation_is_reordered() {
        let payload = "\
[00:07.09]どこかで途切れた物語
[00:07.09]dokoka de togireta monogatari
[00:07.09]故事不知在哪里中断
[00:11.05]僕らもう一度その先へ
[00:11.05]bokura mou ichido sono saki e
[00:11.05]我们再一次走向故事的延续";
        let doc = parse_local(payload);
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(
            doc.lines[0].translation.as_deref(),
            Some("故事不知在哪里中断")
        );
        assert_eq!(
            doc.lines[0].romanization.as_deref(),
            Some("dokoka de togireta monogatari")
        );
    }

    #[test]
    fn occasional_repeated_timestamp_stays_separate() {
        let payload = "\
[00:01.00]A
[00:03.00]B
[00:05.00]C
[00:07.00]D
[00:07.00]丁
[00:09.00]E
[00:11.00]F
[00:13.00]G
[00:15.00]H
[00:17.00]I";
        let doc = parse_local(payload);
        assert_eq!(doc.lines.len(), 10);
        assert!(doc.lines.iter().all(|line| line.translation.is_none()));
    }

    #[test]
    fn overlapping_lines_in_same_script_stay_separate() {
        let payload = "\
[00:01.00]Lead first
[00:01.00]Harmony first
[00:03.00]Lead second
[00:03.00]Harmony second";
        let doc = parse_local(payload);
        assert_eq!(doc.lines.len(), 4);
        assert!(doc.lines.iter().all(|line| line.translation.is_none()));
    }

    #[test]
    fn shared_parser_keeps_overlapping_lines_even_across_scripts() {
        let payload = "[00:01.00]First\n[00:01.00]第一句\n[00:03.00]Second\n[00:03.00]第二句";
        let doc = parse(payload.as_bytes(), None, None, None).unwrap();
        assert_eq!(doc.lines.len(), 4);
        assert!(doc.lines.iter().all(|line| line.translation.is_none()));
    }

    #[test]
    fn missing_embedded_translation_does_not_pick_up_previous_line() {
        let payload = "\
[00:01.000]First line
[00:01.000]第一句
[00:01.300]Second line
[00:03.000]Third line
[00:03.000]第三句";
        let doc = parse_local(payload);
        assert_eq!(doc.lines[0].translation.as_deref(), Some("第一句"));
        assert_eq!(doc.lines[1].translation, None);
        assert_eq!(doc.lines[2].translation.as_deref(), Some("第三句"));
    }

    #[test]
    fn separate_translation_wins_over_embedded() {
        let payload = "[00:07.09]Hello\n[00:07.09]内嵌译文";
        let translation = "[00:07.09]外部译文";
        let doc = parse_local_with_options(
            payload.as_bytes(),
            Some(translation.as_bytes()),
            None,
            ParseOptions::default(),
        )
        .unwrap();
        assert_eq!(doc.lines[0].text, "Hello");
        assert_eq!(doc.lines[0].translation.as_deref(), Some("外部译文"));
    }

    #[test]
    fn equivalent_timestamps_with_windows_line_endings_still_split() {
        let payload = "[00:01.10]Hello\r\n[00:01.100]译文一\r\n[00:03.2]World\r\n[00:03.200]译文二";
        let doc = parse_local(payload);
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].text, "Hello");
        assert_eq!(doc.lines[0].translation.as_deref(), Some("译文一"));
        assert_eq!(doc.lines[1].text, "World");
        assert_eq!(doc.lines[1].translation.as_deref(), Some("译文二"));
    }

    #[test]
    fn four_lines_sharing_one_timestamp_stay_separate() {
        let payload = "\
[00:01.00]原文
[00:01.00]译文
[00:01.00]音译
[00:01.00]再来一行
[00:03.00]次句";
        let doc = parse_local(payload);
        assert_eq!(doc.lines.len(), 5);
        assert!(doc.lines.iter().all(|line| line.translation.is_none()));
    }

    #[test]
    fn ass_and_srt_dialogues_sharing_one_start_time_merge_as_bilingual() {
        let ass = "\
[Script Info]
Title: 三原色

[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:07.09,0:00:07.06,Default,,0,0,0,,どこかで途切れた物語
Dialogue: 0,0:00:07.09,0:00:11.03,Default,,0,0,0,,故事不知在哪里中断
Dialogue: 0,0:00:11.05,0:00:11.03,Default,,0,0,0,,僕らもう一度その先へ
Dialogue: 0,0:00:11.05,0:00:15.00,Default,,0,0,0,,我们再一次走向故事的延续";
        let doc = parse_local(ass);
        assert_eq!(doc.format, Format::Ass);
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].text, "どこかで途切れた物語");
        assert_eq!(
            doc.lines[0].translation.as_deref(),
            Some("故事不知在哪里中断")
        );
        assert_eq!(doc.lines[1].text, "僕らもう一度その先へ");
        assert_eq!(
            doc.lines[1].translation.as_deref(),
            Some("我们再一次走向故事的延续")
        );

        let srt = "\
1
00:00:07,090 --> 00:00:11,050
どこかで途切れた物語

2
00:00:07,090 --> 00:00:11,050
故事不知在哪里中断

3
00:00:11,050 --> 00:00:15,020
僕らもう一度その先へ

4
00:00:11,050 --> 00:00:15,020
我们再一次走向故事的延续";
        let doc = parse_local(srt);
        assert_eq!(doc.format, Format::Srt);
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].text, "どこかで途切れた物語");
        assert_eq!(
            doc.lines[0].translation.as_deref(),
            Some("故事不知在哪里中断")
        );
    }

    #[test]
    fn srt_cues_seven_milliseconds_apart_stay_separate() {
        let srt = "\
1
00:00:07,091 --> 00:00:11,050
First line

2
00:00:07,098 --> 00:00:11,050
第二句";
        let doc = parse_local(srt);
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].start_ms, 7_091);
        assert_eq!(doc.lines[1].start_ms, 7_098);
        assert!(doc.lines.iter().all(|line| line.translation.is_none()));
    }
}
