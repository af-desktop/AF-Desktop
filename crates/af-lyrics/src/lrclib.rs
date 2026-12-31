//! 解析 LRCLIB v1 搜索响应，按固定 WPF 基线筛选曲目。

use std::cmp::Reverse;

use serde::Deserialize;

use crate::online_metadata::{MINIMUM_SCORE, Metadata, score};
pub use crate::online_metadata::{normalize_metadata, search_term, title_variants};
use crate::retrieval::Resolution;
use crate::{MAX_INPUT_BYTES, ParseOptions};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    track_name: String,
    artist_name: String,
    album_name: String,
    duration: Option<f64>,
    instrumental: bool,
    // v1 正文键允许 null。缺少键的摘要响应不能作为确认无歌词缓存。
    #[serde(deserialize_with = "Deserialize::deserialize")]
    plain_lyrics: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    synced_lyrics: Option<String>,
}

#[derive(Debug)]
pub struct Match {
    pub score: u8,
    pub resolution: Resolution,
}

/// 先按曲目身份选中最高分候选，再读取正文。未命中、无时间轴与无效响应均返回空。
pub fn resolve(body: &[u8], album: &str, options: ParseOptions<'_>) -> Option<Match> {
    if body.len() > MAX_INPUT_BYTES || options.title.is_none_or(|title| title.trim().is_empty()) {
        return None;
    }
    let candidates: Vec<Candidate> = serde_json::from_slice(body).ok()?;
    let (candidate, score) = candidates
        .into_iter()
        .map(|candidate| {
            let score = score(
                Metadata {
                    title: options.title.unwrap_or_default(),
                    artists: &[options.artist.unwrap_or_default()],
                    album,
                    duration_seconds: options.duration_ms.map(|ms| ms as f64 / 1000.0),
                },
                Metadata {
                    title: &candidate.track_name,
                    artists: &[&candidate.artist_name],
                    album: &candidate.album_name,
                    duration_seconds: candidate.duration,
                },
            );
            (candidate, score)
        })
        .filter(|(_, score)| *score >= MINIMUM_SCORE)
        .min_by_key(|(_, score)| Reverse(*score))?;

    let synced = candidate
        .synced_lyrics
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    let plain = candidate
        .plain_lyrics
        .as_deref()
        .filter(|value| !value.trim().is_empty());
    let resolution = if candidate.instrumental || (synced.is_none() && plain.is_none()) {
        Resolution::ConfirmedNoLyrics
    } else {
        let document =
            crate::parse_with_options(synced.or(plain)?.as_bytes(), None, None, options).ok()?;
        Resolution::from_document(document)?
    };
    Some(Match { score, resolution })
}
