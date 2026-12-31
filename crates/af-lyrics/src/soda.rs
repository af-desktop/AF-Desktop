//! 汽水音乐搜索与曲目详情。只采用匹配曲目的歌词。

use std::cmp::Reverse;
use std::num::NonZeroU64;

use serde::Deserialize;
use serde_json::Value;

use crate::arbitration::Source;
use crate::online_metadata::{MINIMUM_SCORE, Metadata, score, split_artists};
use crate::retrieval::Resolution;
use crate::{MAX_INPUT_BYTES, ParseOptions};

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
struct Track {
    id: String,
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

/// 在搜索分组中选取分数最高的曲目。汽水播放时保留低分候选参与跨来源仲裁。
pub fn match_search(
    body: &[u8],
    album: &str,
    options: ParseOptions<'_>,
    playback_source: &str,
) -> Option<SearchMatch> {
    let title = options.title.filter(|title| !title.trim().is_empty())?;
    let artists: Vec<_> = split_artists(options.artist?).collect();
    if artists.is_empty() {
        return None;
    }
    let response = parse_response(body)?;
    let request = Metadata {
        title,
        artists: &artists,
        album,
        duration_seconds: options.duration_ms.map(|ms| ms as f64 / 1000.0),
    };
    let current_source = Source::SodaMusic.matches_playback(&playback_source.to_lowercase());
    response["result_groups"]
        .as_array()?
        .iter()
        .filter_map(|group| group["data"].as_array())
        .flatten()
        .filter(|item| item.pointer("/meta/item_type").and_then(Value::as_str) == Some("track"))
        .filter_map(|item| Track::deserialize(item.pointer("/entity/track")?).ok())
        .filter_map(|track| {
            let id = track.id.parse().ok()?;
            let artists: Vec<_> = track
                .artists
                .iter()
                .flat_map(|artist| split_artists(&artist.name))
                .collect();
            let score = score(
                request,
                Metadata {
                    title: &track.name,
                    artists: &artists,
                    album: track.album.as_ref().map_or("", |album| &album.name),
                    duration_seconds: track.duration.map(|ms| ms as f64 / 1000.0),
                },
            );
            Some(SearchMatch { id, score })
        })
        .filter(|candidate| current_source || candidate.meets_minimum())
        .min_by_key(|candidate| Reverse(candidate.score))
}

/// 校验详情曲目身份。成功详情中缺少正文时确认无词，损坏正文保留重试机会。
pub fn resolve_detail(
    body: &[u8],
    expected_id: NonZeroU64,
    options: ParseOptions<'_>,
) -> Option<Resolution> {
    let response = parse_response(body)?;
    let track = response
        .get("track")
        .filter(|track| !track.is_null())
        .or_else(|| response.pointer("/seo_track/track"))?;
    if track["id"].as_str()?.parse::<NonZeroU64>().ok()? != expected_id {
        return None;
    }
    let lyric = &response["lyric"];
    if !lyric.is_null() && !lyric.is_object() {
        return None;
    }
    let main = match &lyric["content"] {
        Value::Null => return Some(Resolution::ConfirmedNoLyrics),
        Value::String(content) if content.trim().is_empty() => {
            return Some(Resolution::ConfirmedNoLyrics);
        }
        Value::String(content) => content,
        _ => return None,
    };
    let main = crate::decode(main.as_bytes()).ok()?;
    let (format, drafts) = crate::parse_text(&main).ok()??;
    let translation = ["/lang_translations/zh/content", "/translations/cn"]
        .into_iter()
        .filter_map(|path| lyric.pointer(path)?.as_str())
        .filter_map(|text| crate::companion(Some(text.as_bytes())).ok())
        .find(|drafts| !drafts.is_empty())
        .unwrap_or_default();
    let document = crate::build_document(format, drafts, &translation, &[], options).ok()?;
    Resolution::from_document(document)
}

fn parse_response(body: &[u8]) -> Option<Value> {
    if body.len() > MAX_INPUT_BYTES {
        return None;
    }
    let response: Value = serde_json::from_slice(body).ok()?;
    let success = match response.get("status_code") {
        Some(code) if !code.is_null() => code.as_i64() == Some(0),
        _ => {
            // 当前匿名端点省略成功码，只返回带时间戳的状态信息。
            let status = &response["status_info"];
            status["now_ts_ms"].as_u64().is_some_and(|ms| ms > 0)
                && status.get("status_msg").is_none_or(|message| {
                    message.is_null() || message.as_str().is_some_and(str::is_empty)
                })
        }
    };
    success.then_some(response)
}

#[cfg(test)]
mod tests;
