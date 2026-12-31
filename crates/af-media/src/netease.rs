//! 解析网易云客户端的 playingList 和私人 FM 队列。调用方提供当前曲目 ID 及 SMTC 标题。

use std::fmt;

use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};

/// 文件适配器可在读取前使用相同上限。文件超限时保留 SMTC 回退。
pub const MAX_METADATA_BYTES: usize = 16 * 1024 * 1024;

pub const SOURCE_ID: &str = "cloudmusic";
pub const SELECTION_KEY: &str = "source:cloudmusic";

pub(crate) fn matches_normalized(value: &str) -> bool {
    ["cloudmusic", "netease", "163music"]
        .iter()
        .any(|alias| value.contains(alias))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MetadataOrigin {
    PlayingList,
    PrivateFm,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrackMetadata {
    pub origin: MetadataOrigin,
    pub title: String,
    pub artists: String,
    pub album: String,
    pub cover: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolved_by_index: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FmQueue {
    current_index: Option<i64>,
    queue: Vec<FmItem>,
}

#[derive(Deserialize)]
struct FmItem {
    id: String,
    #[serde(flatten)]
    track: Track,
}

#[derive(Deserialize)]
struct Track {
    name: Option<String>,
    artists: Option<Vec<Artist>>,
    album: Option<Album>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    dt: Option<f64>,
}

#[derive(Deserialize)]
struct Artist {
    name: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Album {
    name: Option<String>,
    cover: Option<String>,
    pic_url: Option<String>,
}

/// 正在播放列表优先按 ID 精确匹配。FM 队列先查 ID，索引兜底须由 SMTC 标题佐证。
pub fn resolve_track(
    playing_list: Option<&[u8]>,
    fm_queue: Option<&[u8]>,
    identity: &str,
    expected_title: Option<&str>,
) -> Option<TrackMetadata> {
    if identity.trim().is_empty() {
        return None;
    }
    if let Some(track) = find_in_playing_list(playing_list, identity) {
        return Some(track);
    }

    let queue: FmQueue = decode(fm_queue)?;
    if let Some(exact) = queue.queue.iter().position(|item| item.id == identity) {
        return queue
            .queue
            .into_iter()
            .nth(exact)?
            .track
            .into_metadata(MetadataOrigin::PrivateFm);
    }
    let index = usize::try_from(queue.current_index?).ok()?;
    let track = queue.queue.into_iter().nth(index)?.track;
    if !titles_match(expected_title?, track.name.as_deref()?) {
        return None;
    }
    let mut metadata = track.into_metadata(MetadataOrigin::PrivateFm)?;
    metadata.resolved_by_index = true;
    Some(metadata)
}

impl Track {
    fn into_metadata(self, origin: MetadataOrigin) -> Option<TrackMetadata> {
        let title = self.name.filter(|title| !title.trim().is_empty())?;
        let artists = self
            .artists
            .unwrap_or_default()
            .into_iter()
            .filter_map(|artist| artist.name.filter(|name| !name.trim().is_empty()))
            .collect::<Vec<_>>()
            .join(",");
        let album = self.album.unwrap_or_default();
        let mut cover = album.cover.filter(|cover| !cover.trim().is_empty());
        if origin == MetadataOrigin::PrivateFm {
            cover = cover.or(album.pic_url);
        }
        Some(TrackMetadata {
            origin,
            title,
            artists,
            album: album.name.unwrap_or_default(),
            cover: cover.unwrap_or_default(),
            resolved_by_index: false,
            duration_ms: resolve_duration_ms(self.duration, self.dt),
        })
    }
}

fn resolve_duration_ms(duration: Option<f64>, dt: Option<f64>) -> Option<u64> {
    let value = duration
        .filter(|value| value.is_finite() && *value > 0.0)
        .or_else(|| dt.filter(|value| value.is_finite() && *value > 0.0))?;
    if value >= 86_400_000.0 {
        return None;
    }
    // playingList 通常写毫秒；少数旧文件写秒。按量级择一，最终仍受播放器时长范围约束。
    let seconds = if value < 1_000.0 {
        value
    } else {
        value / 1_000.0
    };
    (seconds > 0.0 && seconds < 86_400.0).then(|| (seconds * 1_000.0).round() as u64)
}

fn find_in_playing_list(body: Option<&[u8]>, identity: &str) -> Option<TrackMetadata> {
    let body = body.filter(|body| body.len() <= MAX_METADATA_BYTES)?;
    let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body);
    let mut deserializer = serde_json::Deserializer::from_slice(body);
    let result = PlayingListSeed { identity }
        .deserialize(&mut deserializer)
        .ok()?;
    deserializer.end().ok()?;
    result
}

enum RootField {
    List,
    Ignore,
}

impl<'de> Deserialize<'de> for RootField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FieldVisitor;

        impl Visitor<'_> for FieldVisitor {
            type Value = RootField;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("playingList field name")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<RootField, E> {
                Ok(if value == "list" {
                    RootField::List
                } else {
                    RootField::Ignore
                })
            }
        }

        deserializer.deserialize_identifier(FieldVisitor)
    }
}

enum ItemField {
    Id,
    Track,
    Ignore,
}

impl<'de> Deserialize<'de> for ItemField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FieldVisitor;

        impl Visitor<'_> for FieldVisitor {
            type Value = ItemField;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("playingList item field name")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<ItemField, E> {
                Ok(match value {
                    "id" => ItemField::Id,
                    "track" => ItemField::Track,
                    _ => ItemField::Ignore,
                })
            }
        }

        deserializer.deserialize_identifier(FieldVisitor)
    }
}

struct EqualsStr<'a>(&'a str);

impl<'de> DeserializeSeed<'de> for EqualsStr<'_> {
    type Value = bool;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<bool, D::Error> {
        struct EqualsVisitor<'a>(&'a str);

        impl Visitor<'_> for EqualsVisitor<'_> {
            type Value = bool;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<bool, E> {
                Ok(value == self.0)
            }
        }

        deserializer.deserialize_str(EqualsVisitor(self.0))
    }
}

struct PlayingListSeed<'a> {
    identity: &'a str,
}

impl<'de> DeserializeSeed<'de> for PlayingListSeed<'_> {
    type Value = Option<TrackMetadata>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct PlayingListVisitor<'a> {
            identity: &'a str,
        }

        impl<'de> Visitor<'de> for PlayingListVisitor<'_> {
            type Value = Option<TrackMetadata>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("playingList object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut found: Option<Option<TrackMetadata>> = None;
                while let Some(field) = map.next_key::<RootField>()? {
                    match field {
                        RootField::List => {
                            if found.is_some() {
                                return Err(de::Error::duplicate_field("list"));
                            }
                            found = Some(map.next_value_seed(ListArraySeed {
                                identity: self.identity,
                            })?);
                        }
                        RootField::Ignore => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                found.ok_or_else(|| de::Error::missing_field("list"))
            }
        }

        deserializer.deserialize_map(PlayingListVisitor {
            identity: self.identity,
        })
    }
}

struct ListArraySeed<'a> {
    identity: &'a str,
}

impl<'de> DeserializeSeed<'de> for ListArraySeed<'_> {
    type Value = Option<TrackMetadata>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct ListArrayVisitor<'a> {
            identity: &'a str,
        }

        impl<'de> Visitor<'de> for ListArrayVisitor<'_> {
            type Value = Option<TrackMetadata>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("playingList list array")
            }

            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
                let mut found: Option<Option<TrackMetadata>> = None;
                while let Some(item) = seq.next_element_seed(ListItemSeed {
                    identity: self.identity,
                })? {
                    if let Some(maybe_track) = item {
                        found =
                            Some(maybe_track.and_then(|track| {
                                track.into_metadata(MetadataOrigin::PlayingList)
                            }));
                        while seq.next_element::<IgnoredAny>()?.is_some() {}
                        break;
                    }
                }
                Ok(found.flatten())
            }
        }

        deserializer.deserialize_seq(ListArrayVisitor {
            identity: self.identity,
        })
    }
}

struct ListItemSeed<'a> {
    identity: &'a str,
}

impl<'de> DeserializeSeed<'de> for ListItemSeed<'_> {
    type Value = Option<Option<Track>>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        struct ListItemVisitor<'a> {
            identity: &'a str,
        }

        impl<'de> Visitor<'de> for ListItemVisitor<'_> {
            type Value = Option<Option<Track>>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("playingList item object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut matched: Option<bool> = None;
                let mut track: Option<Option<Track>> = None;
                while let Some(field) = map.next_key::<ItemField>()? {
                    match field {
                        ItemField::Id => {
                            if matched.is_some() {
                                return Err(de::Error::duplicate_field("id"));
                            }
                            let is_match = map.next_value_seed(EqualsStr(self.identity))?;
                            if !is_match {
                                track = None;
                            }
                            matched = Some(is_match);
                        }
                        ItemField::Track => {
                            if matched == Some(false) {
                                let _: IgnoredAny = map.next_value()?;
                            } else {
                                if track.is_some() {
                                    return Err(de::Error::duplicate_field("track"));
                                }
                                track = Some(map.next_value()?);
                            }
                        }
                        ItemField::Ignore => {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                }
                let is_match = matched.ok_or_else(|| de::Error::missing_field("id"))?;
                Ok(is_match.then(|| track.flatten()))
            }
        }

        deserializer.deserialize_map(ListItemVisitor {
            identity: self.identity,
        })
    }
}

fn decode<T: serde::de::DeserializeOwned>(body: Option<&[u8]>) -> Option<T> {
    let body = body.filter(|body| body.len() <= MAX_METADATA_BYTES)?;
    let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body);
    serde_json::from_slice(body).ok()
}

/// 索引回退的标题校验，也用于拒绝先前基于旧 SMTC 标题得出的结果。
pub fn titles_match(expected: &str, actual: &str) -> bool {
    let expected = expected.trim().to_lowercase();
    let actual = actual.trim().to_lowercase();
    !expected.is_empty()
        && !actual.is_empty()
        && (expected.contains(&actual) || actual.contains(&expected))
}

fn split_artists(value: &str, split_ampersand: bool) -> Vec<String> {
    let mut parts = Vec::new();
    for part in value.split(|ch| {
        matches!(ch, ',' | '，' | '、' | '/' | ';' | '；') || (split_ampersand && ch == '&')
    }) {
        let normalized = part.trim().to_lowercase();
        if !normalized.is_empty() && !parts.contains(&normalized) {
            parts.push(normalized);
        }
    }
    parts
}

fn is_artist_subset(smaller: &[String], larger: &[String]) -> bool {
    !smaller.is_empty() && smaller.iter().all(|name| larger.contains(name))
}

/// 内存读取与 SMTC 歌手交叉校验：先做整串规范化直比（含双空），再按分隔符做集合包含校验。
pub fn artists_overlap(expected: &str, actual: &str) -> bool {
    let expected_norm = expected.trim().to_lowercase();
    let actual_norm = actual.trim().to_lowercase();
    if expected_norm == actual_norm {
        return true;
    }
    if expected_norm.is_empty() || actual_norm.is_empty() {
        return false;
    }

    let expected_parts = split_artists(expected, false);
    let actual_parts = split_artists(actual, false);
    if is_artist_subset(&expected_parts, &actual_parts)
        || is_artist_subset(&actual_parts, &expected_parts)
    {
        return true;
    }

    // 仅当存在 `&` 分隔符且双方拆分后同为多歌手集合时才做包含校验，
    // 避免组合名（如 "Simon & Garfunkel"）被拆碎后与独唱单名误匹配。
    if expected.contains('&') || actual.contains('&') {
        let expected_amp = split_artists(expected, true);
        let actual_amp = split_artists(actual, true);
        if expected_amp.len() >= 2
            && actual_amp.len() >= 2
            && (is_artist_subset(&expected_amp, &actual_amp)
                || is_artist_subset(&actual_amp, &expected_amp))
        {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playing_list_and_fm_queue_carry_duration_fallback() {
        let playing_list = br#"{
            "list":[{
                "id":"123",
                "track":{
                    "name":"Track",
                    "artists":[{"name":"Artist"}],
                    "album":{"name":"Album","cover":"https://example.invalid/cover.jpg"},
                    "duration":208546
                }
            }]
        }"#;
        let metadata = resolve_track(Some(playing_list), None, "123", None).unwrap();
        assert_eq!(metadata.duration_ms, Some(208_546));
        assert_eq!(metadata.title, "Track");
        assert_eq!(metadata.artists, "Artist");

        let fm_queue = br#"{
            "currentIndex":0,
            "queue":[{
                "id":"999",
                "name":"Track",
                "artists":[{"name":"Artist"}],
                "album":{"name":"Album","picUrl":"https://example.invalid/cover.jpg"},
                "dt":208.5
            }]
        }"#;
        assert!(resolve_track(None, Some(fm_queue), "123", Some("Another")).is_none());
        let fm = resolve_track(None, Some(fm_queue), "123", Some("Track")).unwrap();
        assert_eq!(fm.duration_ms, Some(208_500));
        assert!(fm.resolved_by_index);

        let null_and_oob = br#"{
            "list":[
                {"id":"1","track":{"name":"Null","duration":null,"dt":null}},
                {"id":"2","track":{"name":"Huge","duration":99999999}}
            ]
        }"#;
        assert_eq!(
            resolve_track(Some(null_and_oob), None, "1", None)
                .unwrap()
                .duration_ms,
            None
        );
        assert_eq!(
            resolve_track(Some(null_and_oob), None, "2", None)
                .unwrap()
                .duration_ms,
            None
        );
    }

    #[test]
    fn artists_overlap_handles_common_separators() {
        assert!(artists_overlap("", ""));
        assert!(artists_overlap("   ", ""));
        assert!(artists_overlap("周杰伦，梁心颐", "周杰伦,梁心颐"));
        assert!(artists_overlap("周杰伦；费玉清", "周杰伦 / 费玉清"));
        assert!(artists_overlap("周杰伦、费玉清", "周杰伦 & 费玉清"));
        assert!(artists_overlap("First Artist,Guest", "FIRST ARTIST"));
        assert!(artists_overlap("First Artist,Guest", "Guest"));
        assert!(artists_overlap("Simon & Garfunkel", "simon & garfunkel"));
        assert!(artists_overlap(
            "Simon & Garfunkel",
            "Simon & Garfunkel, Guest"
        ));

        assert!(!artists_overlap("Simon & Garfunkel", "Simon"));
        assert!(!artists_overlap("Simon & Garfunkel", "Simon & Schuster"));
        assert!(!artists_overlap("Singer A / Singer B", "Singer B,Singer C"));
        assert!(!artists_overlap("Singer A", "Singer B"));
        assert!(!artists_overlap("", "Singer B"));
    }

    #[test]
    fn streaming_playing_list_skips_distractors_and_handles_reversed_fields() {
        let mut list = String::from(r#"{"extra":{"ignored":true},"list":["#);
        for index in 0..500 {
            list.push_str(&format!(
                r#"{{"id":"{index}","extra":"noise","track":{{"name":"Noise {index}","artists":[{{"name":"A{index}"}}],"album":{{"name":"Alb{index}","cover":"https://example.invalid/{index}.jpg"}},"duration":123000}}}},"#
            ));
        }
        // 目标项采用 track 在 id 之前的键序，并验证其后大量干扰项被跳过。
        list.push_str(
            r#"{"track":{"name":"Target Song","artists":[{"name":"Singer A"},{"name":"Singer B"}],"album":{"name":"Target Album","cover":"https://example.invalid/target.jpg"},"duration":245000},"id":"target-1"},"#,
        );
        // 同 ID 第二项不应覆盖首项（若首项 track 为 null，应回退 FM 而不是继续向后匹配）。
        list.push_str(r#"{"id":"dup-1","track":null},"#);
        list.push_str(r#"{"id":"dup-1","track":{"name":"Second","duration":100000}},"#);
        list.push_str(r#"{"id":"tail","track":{"name":"Tail","duration":111000}}]}"#);

        let metadata = resolve_track(Some(list.as_bytes()), None, "target-1", None).unwrap();
        assert_eq!(metadata.origin, MetadataOrigin::PlayingList);
        assert_eq!(metadata.title, "Target Song");
        assert_eq!(metadata.artists, "Singer A,Singer B");
        assert_eq!(metadata.album, "Target Album");
        assert_eq!(metadata.cover, "https://example.invalid/target.jpg");
        assert_eq!(metadata.duration_ms, Some(245_000));

        assert!(resolve_track(Some(list.as_bytes()), None, "dup-1", None).is_none());
        let fm_queue = br#"{"currentIndex":0,"queue":[{"id":"dup-1","name":"From FM","artists":[{"name":"FM Artist"}]}]}"#;
        let fm_fallback =
            resolve_track(Some(list.as_bytes()), Some(fm_queue), "dup-1", None).unwrap();
        assert_eq!(fm_fallback.origin, MetadataOrigin::PrivateFm);
        assert_eq!(fm_fallback.title, "From FM");

        assert!(resolve_track(Some(list.as_bytes()), None, "missing", None).is_none());
    }
}
