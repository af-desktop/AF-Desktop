//! 网易云候选匹配与取词响应合并。HTTP 请求与取消由运行时负责。

use std::cmp::Reverse;
use std::num::NonZeroU64;

use serde::Deserialize;

use crate::arbitration::Source;
pub use crate::online_metadata::search_queries;
use crate::online_metadata::{MINIMUM_SCORE, Metadata, score, split_artists};
use crate::retrieval::Resolution;
use crate::{Content, Draft, Format, MAX_INPUT_BYTES, ParseOptions};

#[derive(Debug)]
pub struct SearchMatch {
    pub id: NonZeroU64,
    pub score: u8,
}

impl SearchMatch {
    pub fn meets_minimum(&self) -> bool {
        self.score >= MINIMUM_SCORE
    }
}

#[derive(Deserialize)]
struct SearchResponse {
    code: u16,
    result: SearchResult,
}

#[derive(Deserialize)]
struct SearchResult {
    #[serde(default)]
    songs: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Song {
    id: NonZeroU64,
    name: String,
    #[serde(default)]
    artists: Vec<Name>,
    album: Option<Name>,
    duration: Option<u64>,
}

#[derive(Deserialize)]
struct Name {
    name: String,
}

/// 从单批匿名搜索结果选取最高分曲目。同分保留服务顺序。
/// 当前播放器为网易云时保留低分候选，由跨来源仲裁决定是否采用。
pub fn match_search(
    body: &[u8],
    album: &str,
    options: ParseOptions<'_>,
    playback_source: &str,
) -> Option<SearchMatch> {
    if body.len() > MAX_INPUT_BYTES {
        return None;
    }
    let title = options.title.filter(|title| !title.trim().is_empty())?;
    let artists: Vec<_> = split_artists(options.artist?).collect();
    if artists.is_empty() {
        return None;
    }
    let response: SearchResponse = serde_json::from_slice(body).ok()?;
    if response.code != 200 {
        return None;
    }
    let retain_below_minimum =
        Source::NetEaseSearch.matches_playback(&playback_source.to_lowercase());
    response
        .result
        .songs
        .into_iter()
        .filter_map(|song| serde_json::from_value::<Song>(song).ok())
        .map(|song| {
            let candidate_artists: Vec<_> = song
                .artists
                .iter()
                .flat_map(|artist| split_artists(&artist.name))
                .collect();
            let score = score(
                Metadata {
                    title,
                    artists: &artists,
                    album,
                    duration_seconds: options.duration_ms.map(|ms| ms as f64 / 1000.0),
                },
                Metadata {
                    title: &song.name,
                    artists: &candidate_artists,
                    album: song.album.as_ref().map_or("", |album| &album.name),
                    duration_seconds: song.duration.map(|ms| ms as f64 / 1000.0),
                },
            );
            SearchMatch { id: song.id, score }
        })
        .filter(|candidate| retain_below_minimum || candidate.meets_minimum())
        .min_by_key(|candidate| Reverse(candidate.score))
}

#[derive(Deserialize)]
struct Response {
    code: u16,
    #[serde(default)]
    nolyric: bool,
    lrc: Option<Lyric>,
    tlyric: Option<Lyric>,
    romalrc: Option<Lyric>,
    yrc: Option<Lyric>,
    ytlrc: Option<Lyric>,
    yromalrc: Option<Lyric>,
}

#[derive(Deserialize)]
struct Lyric {
    lyric: Option<String>,
}

fn response(body: Option<&[u8]>) -> Option<Response> {
    let body = body.filter(|body| body.len() <= MAX_INPUT_BYTES)?;
    let response: Response = serde_json::from_slice(body).ok()?;
    (response.code == 200).then_some(response)
}

fn text(lyric: &Option<Lyric>) -> Option<&str> {
    let text = lyric.as_ref()?.lyric.as_deref()?.trim();
    (!text.is_empty()).then_some(text)
}

fn companion(options: &[Option<&str>]) -> Vec<Draft> {
    options
        .iter()
        .copied()
        .flatten()
        .filter_map(|text| crate::companion(Some(text.as_bytes())).ok())
        .find(|drafts| !drafts.is_empty())
        .unwrap_or_default()
}

/// 正文优先选取新版逐字字段、旧版行级字段、新版行级字段。
/// 只有解析器确认纯音乐或服务明确返回无词时才缓存无词。
pub fn resolve(
    legacy: Option<&[u8]>,
    word_level: Option<&[u8]>,
    options: ParseOptions<'_>,
) -> Option<Resolution> {
    let legacy = response(legacy);
    let word_level = response(word_level);
    let no_lyrics = [&legacy, &word_level]
        .into_iter()
        .flatten()
        .any(|response| response.nolyric);
    let legacy = legacy.as_ref().filter(|response| !response.nolyric);
    let word_level = word_level.as_ref().filter(|response| !response.nolyric);

    let translation = companion(&[
        word_level.and_then(|response| text(&response.ytlrc)),
        legacy.and_then(|response| text(&response.tlyric)),
        word_level.and_then(|response| text(&response.tlyric)),
    ]);
    let romanization = companion(&[
        word_level.and_then(|response| text(&response.yromalrc)),
        legacy.and_then(|response| text(&response.romalrc)),
        word_level.and_then(|response| text(&response.romalrc)),
    ]);
    let legacy_line = legacy.and_then(|response| text(&response.lrc));
    let new_line = word_level.and_then(|response| text(&response.lrc));
    let candidates = [
        (word_level.and_then(|response| text(&response.yrc)), true),
        (legacy_line, false),
        (new_line.filter(|text| Some(*text) != legacy_line), false),
    ];
    let mut instrumental = None;
    let mut credits = None;
    for (candidate, syllable_field) in candidates {
        let Some((format, drafts)) =
            candidate.and_then(|text| crate::parse_text(text).ok().flatten())
        else {
            continue;
        };
        if syllable_field
            && !matches!(
                format,
                Format::Yrc | Format::Krc | Format::Qrc | Format::LyricifySyllable | Format::Ttml
            )
        {
            continue;
        }
        let Ok(document) =
            crate::build_document(format, drafts, &translation, &romanization, options)
        else {
            continue;
        };
        let content = document.content;
        let Some(resolution) = Resolution::from_document(document) else {
            continue;
        };
        match content {
            Content::Lyrics => return Some(resolution),
            Content::Instrumental | Content::ConfirmedNoLyrics => {
                instrumental.get_or_insert(resolution);
            }
            Content::CreditsOnly => {
                credits.get_or_insert(resolution);
            }
            Content::Missing => {}
        }
    }
    instrumental
        .or(credits)
        .or_else(|| no_lyrics.then_some(Resolution::ConfirmedNoLyrics))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_keep_version_and_try_each_artist_before_title_only() {
        assert_eq!(
            search_queries("Song (现场 2026)", "Singer (歌手) / Guest"),
            [
                "Song (现场 2026) Singer Guest",
                "Song (现场 2026) Singer (歌手) / Guest",
                "Song (现场 2026) Singer",
                "Song (现场 2026) Guest",
                "Song (现场 2026)",
            ],
        );
        assert!(search_queries("Song", " ").is_empty());
    }

    #[test]
    fn matches_individual_artists_and_keeps_service_order_on_ties() {
        let body = br#"{"code":200,"result":{"songs":[
            {"id":0,"name":"Track","artists":[{"name":"Singer"}]},
            {"id":1,"name":"Other","artists":[{"name":"Singer"}]},
            {"id":2,"name":"Track","artists":[{"name":"Singer / Guest"}],
                "album":{"name":"Album"},"duration":240000},
            {"id":3,"name":"Track","artists":[{"name":"Guest"}],
                "album":{"name":"Album"},"duration":240000}
        ]}}"#;
        let found = match_search(
            body,
            "Album",
            ParseOptions {
                title: Some("Track"),
                artist: Some("Band / Guest"),
                duration_ms: Some(30_000),
                ..ParseOptions::default()
            },
            "other player",
        )
        .unwrap();
        assert_eq!(found.id.get(), 2);
        assert_eq!(found.score, 90);
    }

    #[test]
    fn weak_match_is_only_retained_for_current_netease_player() {
        let body = br#"{"code":200,"result":{"songs":[
            {"id":8,"name":"Track","artists":[{"name":"Alpha"}]}
        ]}}"#;
        let options = ParseOptions {
            title: Some("Track"),
            artist: Some("ZZ"),
            ..ParseOptions::default()
        };
        assert!(match_search(body, "Album", options, "other").is_none());
        let found = match_search(body, "Album", options, "CloudMusic.exe").unwrap();
        assert_eq!(found.id.get(), 8);
        assert_eq!(found.score, 40);
        assert!(!found.meets_minimum());
        assert!(
            match_search(
                br#"{"code":200,"result":{"songs":[]}}"#,
                "Album",
                options,
                "CloudMusic.exe"
            )
            .is_none()
        );
    }

    #[test]
    fn resolves_credit_json_yrc_with_negative_flag_and_v1_translation_fallback() {
        let word_level = serde_json::json!({
            "code": 200,
            "tlyric": { "lyric": "[00:22.31]翻译行" },
            "yrc": {
                "lyric": "{\"t\":0,\"c\":[{\"tx\":\"作词: \"},{\"tx\":\"唐恬\"}]}\n[22310,4300] (22310,1000,-1)都(23310,1000,0)是(24310,2300,0)勇"
            }
        });
        let Some(Resolution::Available(doc)) = resolve(
            None,
            Some(word_level.to_string().as_bytes()),
            ParseOptions::default(),
        ) else {
            panic!("expected YRC document");
        };
        assert_eq!(doc.format, Format::Yrc);
        assert!(doc.has_word_timing());
        assert_eq!(doc.lines[0].text, "都是勇");
        assert_eq!(doc.lines[0].words.len(), 3);
        assert_eq!(doc.lines[0].translation.as_deref(), Some("翻译行"));
    }
}
