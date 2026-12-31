//! 在线候选共用的曲名、歌手、专辑和时长评分。

use std::collections::HashSet;

pub(crate) const MINIMUM_SCORE: u8 = 60;

const VERSION_MARKERS: &[&str] = &[
    "现场",
    "現場",
    "伴奏",
    "翻唱",
    "混音",
    "重制",
    "重製",
    "倍速",
    "live",
    "remix",
    "cover",
    "acoustic",
    "instrumental",
];

/// 搜索时省略括号译名，保留版本描述。评分仍使用曲目的原始元数据。
pub fn search_term(value: &str) -> &str {
    let value = value.trim();
    match find_translation_suffix(value) {
        Some(open_idx) if !has_version_marker(&value[open_idx..]) => value[..open_idx].trim_end(),
        _ => value,
    }
}

/// 匹配常见 Unicode 标点、符号与空白（保留组合音标与零宽控制字符）。
pub(crate) fn is_separator(ch: char) -> bool {
    if ch.is_ascii() {
        return ch.is_ascii_whitespace() || ch.is_ascii_punctuation();
    }
    if ch.is_whitespace() {
        return true;
    }
    if ch.is_alphanumeric() {
        return false;
    }
    !matches!(
        ch,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{200B}'..='\u{200F}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{3099}'..='\u{309A}'
            | '\u{FE20}'..='\u{FE2F}'
            | '\u{FEFF}'
    )
}

fn find_translation_suffix(value: &str) -> Option<usize> {
    let close_ch = value.chars().next_back()?;
    if !matches!(close_ch, ')' | '）') {
        return None;
    }
    let close_idx = value.len() - close_ch.len_utf8();
    for (idx, ch) in value[..close_idx].char_indices().rev() {
        match ch {
            ')' | '）' => return None,
            '(' | '（' => {
                let inner = &value[idx + ch.len_utf8()..close_idx];
                return inner
                    .chars()
                    .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
                    .then_some(idx);
            }
            _ => {}
        }
    }
    None
}

fn has_version_marker(suffix: &str) -> bool {
    let lower = suffix.to_lowercase();
    VERSION_MARKERS.iter().any(|marker| lower.contains(marker))
}

/// 请求侧元数据归一化：折叠全半角 ASCII、半角片假名、常见中点写法与多余空白。
/// 保留大小写，供搜索词与相似度评分共用；不改显示值与缓存键。
pub fn normalize_metadata(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    let mut pending_space = false;

    while let Some(ch) = chars.next() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        match ch {
            '\u{FF01}'..='\u{FF5E}' => {
                if let Some(ascii) = char::from_u32(ch as u32 - 0xFEE0) {
                    out.push(ascii);
                }
            }
            '\u{FF61}' => out.push('。'),
            '\u{FF62}' => out.push('「'),
            '\u{FF63}' => out.push('」'),
            '\u{FF64}' => out.push('、'),
            '\u{FF65}' | '\u{00B7}' | '\u{2022}' | '\u{2219}' | '\u{22C5}' | '\u{2027}' => {
                out.push('・');
            }
            '\u{FF66}'..='\u{FF9D}' => {
                let mut mapped = HALFWIDTH_KATAKANA[(ch as usize) - 0xFF66];
                if let Some(&next) = chars.peek() {
                    if next == '\u{FF9E}' {
                        if let Some(voiced) = combine_dakuten(mapped) {
                            mapped = voiced;
                            chars.next();
                        }
                    } else if next == '\u{FF9F}'
                        && let Some(semi_voiced) = combine_handakuten(mapped)
                    {
                        mapped = semi_voiced;
                        chars.next();
                    }
                }
                out.push(mapped);
            }
            '\u{FF9E}' => out.push('゛'),
            '\u{FF9F}' => out.push('゜'),
            _ => out.push(ch),
        }
    }
    out
}

const HALFWIDTH_KATAKANA: [char; 56] = [
    'ヲ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ', 'ャ', 'ュ', 'ョ', 'ッ', 'ー', 'ア', 'イ', 'ウ', 'エ', 'オ',
    'カ', 'キ', 'ク', 'ケ', 'コ', 'サ', 'シ', 'ス', 'セ', 'ソ', 'タ', 'チ', 'ツ', 'テ', 'ト', 'ナ',
    'ニ', 'ヌ', 'ネ', 'ノ', 'ハ', 'ヒ', 'フ', 'ヘ', 'ホ', 'マ', 'ミ', 'ム', 'メ', 'モ', 'ヤ', 'ユ',
    'ヨ', 'ラ', 'リ', 'ル', 'レ', 'ロ', 'ワ', 'ン',
];

fn combine_dakuten(ch: char) -> Option<char> {
    match ch {
        'ウ' => Some('ヴ'),
        'ワ' => Some('ヷ'),
        'ヲ' => Some('ヺ'),
        'カ' | 'キ' | 'ク' | 'ケ' | 'コ' | 'サ' | 'シ' | 'ス' | 'セ' | 'ソ' | 'タ' | 'チ'
        | 'ツ' | 'テ' | 'ト' | 'ハ' | 'ヒ' | 'フ' | 'ヘ' | 'ホ' => {
            char::from_u32(ch as u32 + 1)
        }
        _ => None,
    }
}

fn combine_handakuten(ch: char) -> Option<char> {
    match ch {
        'ハ' | 'ヒ' | 'フ' | 'ヘ' | 'ホ' => char::from_u32(ch as u32 + 2),
        _ => None,
    }
}

/// 标题搜索词变体：原写法在前，归一化写法在后，两者相同时只留一个。
/// 供 LRCLIB 等标题与歌手分开传参的来源逐轮重试。
pub fn title_variants(title: &str) -> Vec<String> {
    let base = search_term(title);
    if base.is_empty() {
        return Vec::new();
    }
    let normalized = normalize_metadata(base);
    if normalized.is_empty() || normalized == base {
        vec![base.to_owned()]
    } else {
        vec![base.to_owned(), normalized]
    }
}

/// 从最具体的查询开始，保留原始曲名和歌手用于本地匹配，并追加归一化后的查询词。
pub fn search_queries(title: &str, artist: &str) -> Vec<String> {
    let title = title.trim();
    let artist = artist.trim();
    if title.is_empty() || artist.is_empty() {
        return Vec::new();
    }
    let normalized_title = search_term(title);
    let artists: Vec<_> = split_artists(artist).map(search_term).collect();
    let normalized_artist = artists.join(" ");
    let base: Vec<String> = [
        format!("{normalized_title} {normalized_artist}"),
        format!("{title} {artist}"),
    ]
    .into_iter()
    .chain(
        artists
            .iter()
            .map(|artist| format!("{normalized_title} {artist}")),
    )
    .chain(std::iter::once(normalized_title.to_owned()))
    .filter_map(|query| {
        let query = query.trim();
        (!query.is_empty()).then(|| query.to_owned())
    })
    .collect();

    let mut unique = HashSet::new();
    let mut queries = Vec::with_capacity(base.len() * 2);
    for query in &base {
        if unique.insert(query.clone()) {
            queries.push(query.clone());
        }
    }
    for query in &base {
        let folded = normalize_metadata(query);
        if !folded.is_empty() && unique.insert(folded.clone()) {
            queries.push(folded);
        }
    }
    queries
}

pub(crate) fn split_artists(artist: &str) -> impl Iterator<Item = &str> {
    artist
        .split(['/', ',', '、', ';', '；', '，'])
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

#[derive(Clone, Copy)]
pub(crate) struct Metadata<'a> {
    pub title: &'a str,
    pub artists: &'a [&'a str],
    pub album: &'a str,
    pub duration_seconds: Option<f64>,
}

pub(crate) fn score(request: Metadata<'_>, candidate: Metadata<'_>) -> u8 {
    let similarity = if request.title.trim().is_empty() || candidate.title.trim().is_empty() {
        best_pair(request.artists, candidate.artists, |left, right| {
            let left = fingerprint(request.title, left);
            let right = fingerprint(candidate.title, right);
            crate::similarity::jaro_winkler(&left, &right)
        })
    } else {
        0.4 * compare(request.title, candidate.title)
            + 0.4 * best_pair(request.artists, candidate.artists, compare)
            + 0.1 * compare(request.album, candidate.album)
            + 0.1 * compare_duration(request.duration_seconds, candidate.duration_seconds)
    };
    (100.0 * similarity).round_ties_even() as u8
}

fn best_pair(left: &[&str], right: &[&str], score: impl Fn(&str, &str) -> f64) -> f64 {
    left.iter()
        .flat_map(|left| right.iter().map(move |right| (left, right)))
        .map(|(left, right)| score(left, right))
        .fold(0.0, f64::max)
}

fn compare(left: &str, right: &str) -> f64 {
    let left = normalize_metadata(left).to_lowercase();
    let right = normalize_metadata(right).to_lowercase();
    if left.is_empty() && right.is_empty() {
        return 1.0;
    }
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    if left == right {
        1.0
    } else {
        crate::similarity::jaro_winkler(&left, &right)
    }
}

fn compare_duration(left: Option<f64>, right: Option<f64>) -> f64 {
    left.zip(right)
        .filter(|(left, right)| {
            *left > 0.0 && left.is_finite() && *right > 0.0 && right.is_finite()
        })
        .map_or(0.0, |(left, right)| {
            let difference = (left - right).abs();
            1.0 - ((difference - 1.0) / 9.0).clamp(0.0, 1.0)
        })
}

fn fingerprint(title: &str, artist: &str) -> String {
    let text = format!("{title} {artist}").to_lowercase();
    let mut words: Vec<_> = text
        .split(is_separator)
        .filter(|word| !word.is_empty())
        .collect();
    words.sort_unstable();
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const HALFWIDTH_TITLE: &str = "ふ･れ･ん･ど･し･た･い"; // ･ = U+FF65
    const FULLWIDTH_TITLE: &str = "ふ・れ・ん・ど・し・た・い"; // ・ = U+30FB
    const ARTIST: &str = "学園生活部";

    #[test]
    fn halfwidth_and_variant_middle_dots_match_fullwidth_in_score() {
        for variant in [
            HALFWIDTH_TITLE,
            "ふ·れ·ん·ど·し·た·い",
            "ふ•れ•ん•ど•し•た•い",
        ] {
            assert_eq!(normalize_metadata(variant), FULLWIDTH_TITLE);
            assert_eq!(compare(variant, FULLWIDTH_TITLE), 1.0);
            let total = score(
                Metadata {
                    title: variant,
                    artists: &[ARTIST],
                    album: FULLWIDTH_TITLE,
                    duration_seconds: Some(218.7),
                },
                Metadata {
                    title: FULLWIDTH_TITLE,
                    artists: &[ARTIST],
                    album: FULLWIDTH_TITLE,
                    duration_seconds: Some(218.7),
                },
            );
            assert_eq!(total, 100);
        }
    }

    #[test]
    fn normalization_preserves_middle_dot_distinction() {
        assert!(compare(HALFWIDTH_TITLE, "ふれんどしたい") < 1.0);
    }

    #[test]
    fn search_queries_keep_original_and_append_normalized() {
        let queries = search_queries(HALFWIDTH_TITLE, ARTIST);
        assert!(queries.contains(&format!("{HALFWIDTH_TITLE} {ARTIST}")));
        assert!(queries.contains(&format!("{FULLWIDTH_TITLE} {ARTIST}")));
        assert!(queries.contains(&HALFWIDTH_TITLE.to_owned()));
        assert!(queries.contains(&FULLWIDTH_TITLE.to_owned()));
        let orig_pos = queries
            .iter()
            .position(|q| q == &format!("{HALFWIDTH_TITLE} {ARTIST}"))
            .unwrap();
        let norm_pos = queries
            .iter()
            .position(|q| q == &format!("{FULLWIDTH_TITLE} {ARTIST}"))
            .unwrap();
        assert!(orig_pos < norm_pos);
    }

    #[test]
    fn title_variants_try_original_before_normalized_and_deduplicate() {
        assert_eq!(
            title_variants(HALFWIDTH_TITLE),
            vec![HALFWIDTH_TITLE.to_owned(), FULLWIDTH_TITLE.to_owned()]
        );
        assert_eq!(title_variants("Some Title"), vec!["Some Title".to_owned()]);
    }

    #[test]
    fn folds_fullwidth_ascii_halfwidth_katakana_and_whitespace() {
        assert_eq!(
            normalize_metadata("ＭｙＧＯ！！　  Ａｉｃｈｉ"),
            "MyGO!! Aichi"
        );
        assert_eq!(normalize_metadata("ｶﾞｷﾞｸﾞｹﾞｺﾞ ﾊﾟﾋﾟﾌﾟﾍﾟﾎﾟ"), "ガギグゲゴ パピプペポ");
        assert_eq!(compare("ＭｙＧＯ！！", "MyGO!!  "), 1.0);
        assert_eq!(compare("Ａｉｃｈｉ", "Aichi"), 1.0);
    }

    #[test]
    fn comma_joined_netease_artists_score_and_search_cleanly() {
        let req_artists: Vec<_> = split_artists("周杰伦,梁心颐").collect();
        assert_eq!(req_artists, vec!["周杰伦", "梁心颐"]);
        let cand_artists: Vec<_> = ["周杰伦", "Lara梁心颐"]
            .into_iter()
            .flat_map(split_artists)
            .collect();
        let total = score(
            Metadata {
                title: "珊瑚海",
                artists: &req_artists,
                album: "十一月的萧邦",
                duration_seconds: Some(256.0),
            },
            Metadata {
                title: "珊瑚海",
                artists: &cand_artists,
                album: "十一月的萧邦",
                duration_seconds: Some(256.0),
            },
        );
        assert!(total >= 90, "expected >= 90, got {total}");

        let queries = search_queries("珊瑚海", "周杰伦,梁心颐");
        assert_eq!(queries[0], "珊瑚海 周杰伦 梁心颐");
        assert!(queries.contains(&"珊瑚海 周杰伦".to_owned()));
        assert!(queries.contains(&"珊瑚海 梁心颐".to_owned()));
    }

    #[test]
    fn search_term_strips_cjk_translation_suffix_but_keeps_version_markers() {
        assert_eq!(search_term("Song (中文译名)"), "Song");
        assert_eq!(search_term("Song（中文译名）"), "Song");
        assert_eq!(search_term("Song (现场版)"), "Song (现场版)");
        assert_eq!(search_term("Song (Live 中文)"), "Song (Live 中文)");
        assert_eq!(
            search_term("Song (中文译名) (Live)"),
            "Song (中文译名) (Live)"
        );
        assert_eq!(search_term("Song (English)"), "Song (English)");
    }
}
