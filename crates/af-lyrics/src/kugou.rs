//! 酷狗曲目搜索、歌词候选选择与 KRC 响应。

use std::cmp::Reverse;
use std::fmt::Write as _;

use serde::Deserialize;
use serde_json::Value;

use crate::arbitration::Source;
use crate::online_metadata::{MINIMUM_SCORE, Metadata, score, split_artists};
use crate::retrieval::Resolution;
use crate::{MAX_INPUT_BYTES, ParseOptions};

// 兼容三位分钟上限，避免畸形大时间戳在解析或格式化时溢出并影响主歌词。
const MAX_KRC_TIMESTAMP_MS: u64 = 999 * 60 * 1_000 + 59_999;

#[derive(Debug)]
pub struct SearchMatch {
    pub hash: String,
    pub score: u8,
}

impl SearchMatch {
    pub fn meets_minimum(&self) -> bool {
        self.score >= MINIMUM_SCORE
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Song {
    file_hash: String,
    song_name: String,
    singer_name: String,
    album_name: Option<String>,
    duration: Option<f64>,
}

/// 按曲目元数据选取哈希。同分保留服务顺序，酷狗播放时保留低分候选。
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
    let response: Value = serde_json::from_slice(body).ok()?;
    if response["status"].as_i64() != Some(1) || response["error_code"].as_i64() != Some(0) {
        return None;
    }
    let request = Metadata {
        title,
        artists: &artists,
        album,
        duration_seconds: options.duration_ms.map(|ms| ms as f64 / 1000.0),
    };
    let current_source = Source::Kugou.matches_playback(&playback_source.to_lowercase());
    response
        .pointer("/data/lists")?
        .as_array()?
        .iter()
        .filter_map(|song| Song::deserialize(song).ok())
        .filter(|song| {
            song.file_hash.len() == 32
                && song.file_hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .map(|song| {
            let artists: Vec<_> = song
                .singer_name
                .split('、')
                .flat_map(split_artists)
                .collect();
            let score = score(
                request,
                Metadata {
                    title: &song.song_name,
                    artists: &artists,
                    album: song.album_name.as_deref().unwrap_or_default(),
                    duration_seconds: song.duration,
                },
            );
            SearchMatch {
                hash: song.file_hash,
                score,
            }
        })
        .filter(|candidate| current_source || candidate.meets_minimum())
        .min_by_key(|candidate| Reverse(candidate.score))
}

#[derive(Debug, Eq, PartialEq)]
pub enum Candidate {
    Download { id: String, access_key: String },
    ConfirmedNoLyrics,
}

#[derive(Deserialize)]
struct CandidatesResponse {
    status: u16,
    errcode: u16,
    candidates: Vec<Value>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    accesskey: String,
    duration: Option<u64>,
}

/// 从成功响应选取最接近目标毫秒数的有效候选。无时长时采用服务顺序。
/// 明确空数组表示无词，缺字段、服务错误和不可下载条目由上层重试。
pub fn choose_candidate(body: &[u8], duration_ms: Option<u64>) -> Option<Candidate> {
    if body.len() > MAX_INPUT_BYTES {
        return None;
    }
    let response: CandidatesResponse = serde_json::from_slice(body).ok()?;
    if response.status != 200 || !matches!(response.errcode, 0 | 200) {
        return None;
    }
    if response.candidates.is_empty() {
        return Some(Candidate::ConfirmedNoLyrics);
    }
    let target = duration_ms.filter(|&ms| ms > 0);
    let chosen = response
        .candidates
        .iter()
        .filter_map(|entry| Entry::deserialize(entry).ok())
        .filter(|entry| !entry.id.trim().is_empty() && !entry.accesskey.trim().is_empty())
        .min_by_key(|entry| {
            target.map_or(0, |ms| {
                entry
                    .duration
                    .filter(|&duration| duration > 0)
                    .map_or(u64::MAX, |duration| duration.abs_diff(ms))
            })
        })?;
    Some(Candidate::Download {
        id: chosen.id,
        access_key: chosen.accesskey,
    })
}

#[derive(Deserialize)]
struct DownloadResponse {
    status: u16,
    error_code: u16,
    fmt: String,
    content: String,
}

/// 验证下载响应并复用本地 KRC 容器解码、内嵌伴随文本和时间轴解析。
pub fn resolve_download(body: &[u8], options: ParseOptions<'_>) -> Option<Resolution> {
    if body.len() > MAX_INPUT_BYTES {
        return None;
    }
    let response: DownloadResponse = serde_json::from_slice(body).ok()?;
    if response.status != 200 || response.error_code != 0 || response.fmt != "krc" {
        return None;
    }
    let krc = crate::base64::decode(response.content.trim()).ok()?;
    if !krc.starts_with(b"krc1") {
        return None;
    }
    let document = crate::parse_with_options(&krc, None, None, options).ok()?;
    Resolution::from_document(document)
}

/// 从已解码的酷狗 KRC 文本提取内嵌 `[language:base64]` 罗马音，返回带 `[offset:]` 与毫秒时间戳的 LRC 文本。
/// 缺失、损坏、时间戳超界或行数与 KRC 正文行不一致时返回 `None`。
pub fn extract_krc_romanization(krc: &str) -> Option<String> {
    if krc.trim().is_empty() {
        return None;
    }
    let payload = crate::timed::decode_krc_language(krc)?;
    // type 0 是罗马音；type 1（行译文）等其它项不作为音译混入。
    let rows = payload
        .content?
        .into_iter()
        .find(|entry| entry.content_type == 0)?
        .lyric_content?;
    if rows.is_empty() {
        return None;
    }

    let raw_times: Vec<_> = krc.lines().filter_map(krc_line_time_digits).collect();
    if raw_times.len() != rows.len() {
        return None;
    }

    let mut times = Vec::with_capacity(raw_times.len());
    for digits in raw_times {
        let ms: u64 = digits.parse().ok()?;
        if ms > MAX_KRC_TIMESTAMP_MS {
            return None;
        }
        times.push(ms);
    }

    let mut output = String::new();
    let mut has_lines = false;
    for (ms, row) in times.into_iter().zip(rows) {
        let joined = row.unwrap_or_default().concat();
        let text = joined.trim();
        if text.is_empty() {
            continue;
        }
        if !has_lines {
            for offset in krc.lines().filter_map(find_krc_offset_tag) {
                output.push_str(offset);
                output.push('\n');
            }
            has_lines = true;
        }
        let total_minutes = ms / 60_000;
        let seconds = (ms % 60_000) / 1_000;
        let milliseconds = ms % 1_000;
        let _ = writeln!(
            output,
            "[{total_minutes:02}:{seconds:02}.{milliseconds:03}]{text}"
        );
    }

    has_lines.then_some(output)
}

fn find_krc_offset_tag(line: &str) -> Option<&str> {
    if line.len() <= 9 || !line.as_bytes()[..8].eq_ignore_ascii_case(b"[offset:") {
        return None;
    }
    let close = line[8..].find(']')?;
    (close > 0).then_some(&line[..8 + close + 1])
}

fn krc_line_time_digits(line: &str) -> Option<&str> {
    let rest = line.strip_prefix('[')?;
    let (start_str, after_comma) = rest.split_once(',')?;
    if start_str.is_empty() || !start_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (dur_str, _) = after_comma.split_once(']')?;
    if dur_str.is_empty() || !dur_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(start_str)
}

#[cfg(test)]
mod tests;
