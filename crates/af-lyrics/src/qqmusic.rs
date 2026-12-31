//! QQ 音乐候选匹配与新旧取词响应。

use std::borrow::Cow;
use std::cmp::Reverse;
use std::num::NonZeroU64;

use serde::Deserialize;
use serde_json::Value;

use crate::online_metadata::{Metadata, score, split_artists};
use crate::retrieval::Resolution;
use crate::{COMPANION_TOLERANCE_MS, Document, MAX_INPUT_BYTES, ParseOptions};

#[derive(Debug)]
pub struct SearchMatch {
    pub id: Option<NonZeroU64>,
    pub mid: Option<String>,
    pub score: u8,
}

#[derive(Deserialize)]
struct Song {
    id: Option<u64>,
    mid: Option<String>,
    title: String,
    #[serde(default)]
    singer: Vec<Singer>,
    album: Option<Album>,
    interval: Option<f64>,
}

#[derive(Deserialize)]
struct Singer {
    name: String,
}

#[derive(Deserialize)]
struct Album {
    title: Option<String>,
    name: Option<String>,
}

/// 从搜索响应中的主曲目与同组版本选择最高分候选。
/// 低分候选由取词协调器与其他来源比较。
pub fn match_search(body: &[u8], album: &str, options: ParseOptions<'_>) -> Option<SearchMatch> {
    if body.len() > MAX_INPUT_BYTES {
        return None;
    }
    let title = options.title.filter(|title| !title.trim().is_empty())?;
    let artists: Vec<_> = split_artists(options.artist?).collect();
    if artists.is_empty() {
        return None;
    }
    let request = Metadata {
        title,
        artists: &artists,
        album,
        duration_seconds: options.duration_ms.map(|ms| ms as f64 / 1000.0),
    };
    let response: Value = serde_json::from_slice(body).ok()?;
    let reply = &response["req_1"];
    let data = &reply["data"];
    if response["code"].as_i64() != Some(0)
        || reply["code"].as_i64() != Some(0)
        || data
            .get("code")
            .is_some_and(|code| code.as_i64() != Some(0))
    {
        return None;
    }
    data.pointer("/body/song/list")?
        .as_array()?
        .iter()
        .flat_map(|song| std::iter::once(song).chain(song["grp"].as_array().into_iter().flatten()))
        .filter_map(|song| score_song(Song::deserialize(song).ok()?, request))
        .min_by_key(|candidate| Reverse(candidate.score))
}

fn score_song(song: Song, request: Metadata<'_>) -> Option<SearchMatch> {
    let id = song.id.and_then(NonZeroU64::new);
    let mid = song.mid.filter(|mid| {
        !mid.is_empty() && mid.len() <= 32 && mid.bytes().all(|byte| byte.is_ascii_alphanumeric())
    });
    if id.is_none() && mid.is_none() {
        return None;
    }
    let artists: Vec<_> = song
        .singer
        .iter()
        .flat_map(|singer| split_artists(&singer.name))
        .collect();
    let album = song
        .album
        .as_ref()
        .and_then(|album| album.title.as_deref().or(album.name.as_deref()))
        .unwrap_or_default();
    Some(SearchMatch {
        id,
        mid,
        score: score(
            request,
            Metadata {
                title: &song.title,
                artists: &artists,
                album,
                duration_seconds: song.interval,
            },
        ),
    })
}

/// 读取数字 ID 接口的原文与译文。空正文或格式错误交给旧接口回退。
pub fn resolve_word_level(body: &[u8], options: ParseOptions<'_>) -> Option<Resolution> {
    resolve_word_level_with_romanization(body, None, options)
}

/// 读取数字 ID 接口的原文、译文，并可选合并音译（解密后 QRC/LRC 或十六进制 QRC 密文）。
pub fn resolve_word_level_with_romanization(
    body: &[u8],
    romanization: Option<&[u8]>,
    options: ParseOptions<'_>,
) -> Option<Resolution> {
    if body.len() > MAX_INPUT_BYTES {
        return None;
    }
    let body = std::str::from_utf8(body)
        .ok()?
        .trim_start_matches('\u{feff}')
        .trim();
    let body = body
        .strip_prefix("<!--")
        .and_then(|body| body.strip_suffix("-->"))
        .map_or(body, str::trim);
    // 兼容响应中缺少属性名的版本标签。仅修正第一个匹配，保留歌词 CDATA。
    let corrected = fix_invalid_miniversion(body);
    let document = roxmltree::Document::parse(&corrected).ok()?;
    let root = document.root_element();
    if !root.has_tag_name("command-lable-xwl78-qq-music") {
        return None;
    }
    let command = root.children().find(|node| node.has_tag_name("cmd"))?;
    let status = command
        .children()
        .find(|node| node.has_tag_name("result"))?;
    if status.text()?.trim() != "0" {
        return None;
    }
    let lyrics = command.children().find(|node| node.has_tag_name("lyric"))?;
    let field = |name| {
        lyrics
            .children()
            .find(|node| node.has_tag_name(name))
            .and_then(|node| node.text())
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::as_bytes)
    };
    parse(field("content")?, field("contentts"), romanization, options)
}

#[derive(Deserialize)]
struct LegacyResponse {
    code: i64,
    retcode: Option<i64>,
    // 字段缺失是协议错误。成功响应中的 null 或空正文表示无词。
    #[serde(deserialize_with = "Deserialize::deserialize")]
    lyric: Option<String>,
    trans: Option<String>,
}

/// 读取 songmid 接口的 Base64 行级歌词。仅成功的显式空正文确认无词。
pub fn resolve_legacy(body: &[u8], options: ParseOptions<'_>) -> Option<Resolution> {
    resolve_legacy_with_romanization(body, None, options)
}

/// 读取 songmid 接口的 Base64 行级歌词，并可选合并音译。
pub fn resolve_legacy_with_romanization(
    body: &[u8],
    romanization: Option<&[u8]>,
    options: ParseOptions<'_>,
) -> Option<Resolution> {
    if body.len() > MAX_INPUT_BYTES {
        return None;
    }
    let response: LegacyResponse = serde_json::from_slice(body).ok()?;
    if response.code != 0 || response.retcode.is_some_and(|code| code != 0) {
        return None;
    }
    let main = decode_base64(response.lyric.as_deref().unwrap_or_default())?;
    if main.iter().all(u8::is_ascii_whitespace) {
        return Some(Resolution::ConfirmedNoLyrics);
    }
    let translation = response.trans.as_deref().and_then(decode_base64);
    parse(&main, translation.as_deref(), romanization, options)
}

/// 从 QQ 音乐 `musicu.fcg` (`GetPlayLyricInfo`) JSON 响应中提取并解密 `roma` 音译 QRC。
/// 接口错误、缺少 `roma` 字段或密文无效时返回 `None`。
pub fn extract_romanization(body: &[u8]) -> Option<String> {
    if body.len() > MAX_INPUT_BYTES {
        return None;
    }
    let root: Value = serde_json::from_slice(body).ok()?;
    if root
        .get("code")
        .and_then(Value::as_i64)
        .is_some_and(|code| code != 0)
    {
        return None;
    }
    let request = root.get("request")?;
    if request
        .get("code")
        .and_then(Value::as_i64)
        .is_some_and(|code| code != 0)
    {
        return None;
    }
    let hex = request.pointer("/data/roma")?.as_str()?.trim();
    if hex.is_empty() {
        return None;
    }
    let decrypted = crate::container::decode_qrc_hex(hex).ok()?;
    (!decrypted.trim().is_empty()).then_some(decrypted)
}

/// 将解密后的音译文本（或十六进制 QRC 密文）按时间容差合并到已有文档的空音译行。
pub fn attach_romanization(document: &Document, romanization: &[u8]) -> Document {
    let Ok(fragments) = crate::companion(Some(romanization)) else {
        return document.clone();
    };
    if fragments.is_empty() {
        return document.clone();
    }
    let mut merged = document.clone();
    for line in &mut merged.lines {
        if line.romanization.is_none()
            && let Some(text) =
                crate::nearby_text_within(&fragments, line.start_ms, COMPANION_TOLERANCE_MS)
        {
            line.romanization = Some(text.to_owned());
        }
    }
    merged
}

fn fix_invalid_miniversion(body: &str) -> Cow<'_, str> {
    const PREFIX: &str = "<miniversion=\"";
    let mut search = 0usize;
    while let Some(rel) = body[search..].find(PREFIX) {
        let start = search + rel;
        let digits_start = start + PREFIX.len();
        let bytes = body.as_bytes();
        let mut cursor = digits_start;
        while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
            cursor += 1;
        }
        if cursor > digits_start && bytes.get(cursor) == Some(&b'"') {
            let after_quote = body[cursor + 1..].trim_start();
            if let Some(rest) = after_quote.strip_prefix("/>") {
                let end = body.len() - rest.len();
                let mut out = String::with_capacity(body.len());
                out.push_str(&body[..start]);
                out.push_str("<miniversion/>");
                out.push_str(&body[end..]);
                return Cow::Owned(out);
            }
        }
        search = digits_start;
    }
    Cow::Borrowed(body)
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let text = if text.bytes().any(|byte| byte.is_ascii_whitespace()) {
        Cow::Owned(
            text.bytes()
                .filter(|byte| !byte.is_ascii_whitespace())
                .collect(),
        )
    } else {
        Cow::Borrowed(text.as_bytes())
    };
    crate::base64::decode(text).ok()
}

fn parse(
    main: &[u8],
    translation: Option<&[u8]>,
    romanization: Option<&[u8]>,
    options: ParseOptions<'_>,
) -> Option<Resolution> {
    let main = crate::decode(main).ok()?;
    let (format, drafts) = crate::parse_text(&main).ok()??;
    let translation = crate::companion(translation).unwrap_or_default();
    let romanization = crate::companion(romanization).unwrap_or_default();
    let document =
        crate::build_document(format, drafts, &translation, &romanization, options).ok()?;
    Resolution::from_document(document)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Format;

    #[test]
    fn ranks_grouped_versions_and_keeps_a_weak_match_for_arbitration() {
        let body = br#"{"code":0,"req_1":{"code":0,"data":{"body":{"song":{"list":[
            {"id":1,"mid":"bad&mid","title":"Track","singer":[{"name":"Other"}],
                "grp":[{"id":2,"mid":"AnotherVersion","title":"Track","singer":[{"name":"Singer"}],
                    "album":{"title":"Album"},"interval":210}]}
        ]}}}}}"#;
        let options = ParseOptions {
            title: Some("Track"),
            artist: Some("Singer"),
            duration_ms: Some(20_000),
            ..ParseOptions::default()
        };
        let found = match_search(body, "Album", options).unwrap();
        assert_eq!(found.id.unwrap().get(), 2);
        assert_eq!(found.mid.as_deref(), Some("AnotherVersion"));
        assert_eq!(found.score, 90);
        let weak = match_search(
            body,
            "Album",
            ParseOptions {
                artist: Some("ZZ"),
                ..options
            },
        )
        .unwrap();
        assert_eq!(weak.id.unwrap().get(), 2);
        assert_eq!(weak.score, 50);
    }

    #[test]
    fn unwraps_qq_response_and_reuses_qrc_decryption() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../fixtures/qrc-encrypted.json")).unwrap();
        let encrypted = fixture["lyrics"]
            .as_str()
            .unwrap()
            .trim_start_matches('\u{feff}');
        let response = format!(
            r#"<!--
            <command-lable-xwl78-qq-music>
              <cmd value="1031"><miniversion="1" /><result>0</result>
                <lyric>
                  <content><![CDATA[{encrypted}]]></content>
                  <contentts><![CDATA[[00:01]Translated]]></contentts>
                </lyric>
              </cmd>
            </command-lable-xwl78-qq-music>
            -->"#
        );
        let Some(Resolution::Available(document)) =
            resolve_word_level(response.as_bytes(), ParseOptions::default())
        else {
            panic!("expected decrypted QRC");
        };
        assert_eq!(document.format, Format::Qrc);
        assert_eq!(document.lines[0].words[0].text, "Probe");
        assert_eq!(document.lines[0].translation.as_deref(), Some("Translated"));
    }

    #[test]
    fn legacy_decodes_body_and_recognizes_only_explicit_empty() {
        let body = serde_json::json!({
            "code": 0, "retcode": 0,
            "lyric": crate::base64::encode(b"[00:01]Body"),
            "trans": crate::base64::encode(b"[00:01]Translated"),
        });
        let Some(Resolution::Available(document)) =
            resolve_legacy(body.to_string().as_bytes(), ParseOptions::default())
        else {
            panic!("expected decoded LRC");
        };
        assert_eq!(document.lines[0].text, "Body");
        assert_eq!(document.lines[0].translation.as_deref(), Some("Translated"));
        assert!(matches!(
            resolve_legacy(br#"{"code":0,"lyric":""}"#, ParseOptions::default()),
            Some(Resolution::ConfirmedNoLyrics)
        ));
        for invalid in [
            br#"{"code":0}"#.as_slice(),
            br#"{"code":0,"retcode":1,"lyric":""}"#,
            br#"{"code":0,"lyric":"?"}"#,
            br#"{"code":1,"lyric":null}"#,
        ] {
            assert!(resolve_legacy(invalid, ParseOptions::default()).is_none());
        }
    }

    #[test]
    fn extracts_and_merges_qq_music_qrc_romanization() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../fixtures/qrc-encrypted.json")).unwrap();
        let encrypted = fixture["lyrics"]
            .as_str()
            .unwrap()
            .trim_start_matches('\u{feff}')
            .trim();
        let roma_response = serde_json::json!({
            "code": 0,
            "request": {
                "code": 0,
                "data": {
                    "roma": encrypted,
                }
            }
        });
        let decrypted = extract_romanization(roma_response.to_string().as_bytes()).unwrap();
        assert!(decrypted.contains("Probe(1000,500)"));

        // 通过 resolve_legacy_with_romanization 合并正文、译文与音译
        let legacy = serde_json::json!({
            "code": 0, "retcode": 0,
            "lyric": crate::base64::encode(b"[00:01]Body"),
            "trans": crate::base64::encode(b"[00:01]Translated"),
        });
        let Some(Resolution::Available(document)) = resolve_legacy_with_romanization(
            legacy.to_string().as_bytes(),
            Some(decrypted.as_bytes()),
            ParseOptions::default(),
        ) else {
            panic!("expected merged document");
        };
        assert_eq!(document.lines[0].text, "Body");
        assert_eq!(document.lines[0].translation.as_deref(), Some("Translated"));
        assert_eq!(document.lines[0].romanization.as_deref(), Some("Probe"));

        // 通过 attach_romanization 事后合并到已有文档
        let Some(Resolution::Available(base)) =
            resolve_legacy(legacy.to_string().as_bytes(), ParseOptions::default())
        else {
            panic!("expected base document");
        };
        assert_eq!(base.lines[0].romanization, None);
        let attached = attach_romanization(&base, decrypted.as_bytes());
        assert_eq!(attached.lines[0].romanization.as_deref(), Some("Probe"));

        // 错误码或空/损坏 roma 字段返回 None
        for invalid in [
            br#"{"code":1,"request":{"code":0,"data":{"roma":"00"}}}"#.as_slice(),
            br#"{"code":0,"request":{"code":1,"data":{"roma":"00"}}}"#,
            br#"{"code":0,"request":{"code":0,"data":{"roma":""}}}"#,
            br#"{"code":0,"request":{"code":0,"data":{"roma":"zzzz"}}}"#,
            br#"{"code":0,"request":{"code":0,"data":{}}}"#,
        ] {
            assert!(extract_romanization(invalid).is_none());
        }
    }
}
