//! 酷狗来源识别及实时窗口标题解析。

pub const SOURCE_ID: &str = "kugou";
pub const SELECTION_KEY: &str = "source:kugou";

pub(crate) fn matches_normalized(value: &str) -> bool {
    value.contains("kugou") || value.contains("kgmusic")
}

/// 解析主窗口标题中的曲名和歌手。是否为播放器主窗口由 Windows 适配器核对。
pub fn parse_caption(caption: &str) -> Option<(&str, String)> {
    let caption = caption.trim().strip_suffix(" - 酷狗音乐")?.trim();
    let (title, artist) = caption
        .split_once(" - ")
        .map_or((caption, ""), |(artist, title)| {
            (title.trim(), artist.trim())
        });
    (!title.is_empty()).then(|| (title, artist.replace('、', ",")))
}
