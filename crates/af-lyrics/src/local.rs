//! 从用户配置的目录中查找本地歌词。文件读取应在后台执行。

use std::cmp::Reverse;
use std::fs::{self, DirEntry, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Document, Draft, MAX_INPUT_BYTES, ParseOptions};

mod scoring;
#[cfg(test)]
mod tests;

const TRANSLATION_SUFFIXES: &[&str] = &[
    "_qmts.lrc",
    "_qmts.qrc",
    "_qmts_tw.lrc",
    "_qmts_tw.qrc",
    ".tlyric",
];
const ROMANIZATION_SUFFIXES: &[&str] = &["_qmRoma.lrc", "_qmRoma.qrc", ".romalrc"];
const MAX_SEARCH_DEPTH: usize = 16;
const MAX_SEARCH_ENTRIES: usize = 10_000;

/// 本地证据的置信度，供后续取词仲裁使用。
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Corroborated,
    TitleOnly,
    Contradicted,
}

/// 当前搜索找到的最佳本地歌词。
#[derive(Debug)]
pub struct LocalMatch {
    pub path: PathBuf,
    pub score: u8,
    pub confidence: Confidence,
    pub document: Document,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Cancelled;

/// 搜索显式指定的目录并解析最佳候选。
///
/// 不可读目录、单个文件和无正文候选独立跳过。调用方提供取消探针，搜索在目录、
/// 文件及伴随文本读取之间检查取消。取消后返回 `Cancelled`，丢弃本轮候选。
pub fn search(
    roots: &[PathBuf],
    options: ParseOptions<'_>,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Option<LocalMatch>, Cancelled> {
    let track = scoring::Track::new(&options);
    let mut best = None;
    let mut check_cancelled = || if cancelled() { Err(Cancelled) } else { Ok(()) };

    let mut visited_entries = 0usize;
    for root in roots {
        if visited_entries >= MAX_SEARCH_ENTRIES {
            break;
        }
        check_cancelled()?;
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut directories = vec![(entries, 0usize)];
        while let Some((entries, depth)) = directories.last_mut() {
            if visited_entries >= MAX_SEARCH_ENTRIES {
                break;
            }
            let current_depth = *depth;
            check_cancelled()?;
            match entries.next() {
                Some(Ok(entry)) => {
                    visited_entries += 1;
                    let Ok(kind) = entry.file_type() else {
                        continue;
                    };
                    if kind.is_dir()
                        && current_depth < MAX_SEARCH_DEPTH
                        && !is_directory_link(&entry)
                        && let Ok(children) = fs::read_dir(entry.path())
                    {
                        directories.push((children, current_depth + 1));
                    } else if kind.is_file()
                        && let Some(candidate) =
                            evaluate(&entry.path(), &track, &options, &mut check_cancelled)?
                        && best
                            .as_ref()
                            .is_none_or(|current| rank(&candidate) > rank(current))
                    {
                        best = Some(candidate);
                    }
                }
                Some(Err(_)) => {
                    visited_entries += 1;
                }
                None => {
                    directories.pop();
                }
            }
        }
    }
    check_cancelled()?;
    Ok(best)
}

fn rank(candidate: &LocalMatch) -> (bool, u8, usize, Reverse<&Path>) {
    (
        candidate.confidence == Confidence::Corroborated,
        candidate.score,
        candidate.document.lines.len(),
        Reverse(&candidate.path),
    )
}

fn evaluate(
    path: &Path,
    track: &scoring::Track,
    options: &ParseOptions<'_>,
    check_cancelled: &mut impl FnMut() -> Result<(), Cancelled>,
) -> Result<Option<LocalMatch>, Cancelled> {
    let input = (|| {
        let stem = main_stem(path)?;
        let file_name = track.file_name_evidence(stem)?;
        let bytes = read_file(path)?;
        let text = crate::decode(&bytes).ok()?;
        let score = track.score(file_name, &text)?;
        let outcome = crate::parse_text_local(&text).ok()??;
        Some((stem, score, outcome))
    })();
    let Some((stem, score, outcome)) = input else {
        return Ok(None);
    };

    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let external_translation = read_companion(parent, stem, TRANSLATION_SUFFIXES, check_cancelled)?;
    let external_romanization =
        read_companion(parent, stem, ROMANIZATION_SUFFIXES, check_cancelled)?;
    let (translation, translation_tolerance) = if !external_translation.is_empty() {
        (
            external_translation.as_slice(),
            crate::COMPANION_TOLERANCE_MS,
        )
    } else {
        (outcome.translation.as_slice(), 0)
    };
    let (romanization, romanization_tolerance) = if !external_romanization.is_empty() {
        (
            external_romanization.as_slice(),
            crate::COMPANION_TOLERANCE_MS,
        )
    } else {
        (outcome.romanization.as_slice(), 0)
    };
    let document = crate::build_document_with_tolerances(
        outcome.format,
        outcome.main,
        translation,
        translation_tolerance,
        romanization,
        romanization_tolerance,
        ParseOptions {
            duration_ms: options
                .duration_ms
                .filter(|&ms| ms > 0)
                .or(score.duration_ms),
            ..*options
        },
    );
    Ok(document
        .ok()
        .filter(|document| !document.lines.is_empty())
        .map(|document| LocalMatch {
            path: path.to_owned(),
            score: score.score,
            confidence: score.confidence,
            document,
        }))
}

fn main_stem(path: &Path) -> Option<&str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(
        extension.as_str(),
        "lrc" | "qrc" | "krc" | "srt" | "ass" | "ssa" | "yrc" | "ttml"
    ) {
        return None;
    }
    let stem = path.file_stem()?.to_str()?;
    let lowercase = stem.to_ascii_lowercase();
    if ["_qmts", "_qmts_tw", "_qmroma"]
        .iter()
        .any(|suffix| lowercase.ends_with(suffix))
    {
        return None;
    }
    Some(if lowercase.ends_with("_qm") {
        &stem[..stem.len() - 3]
    } else {
        stem
    })
}

fn read_file(path: &Path) -> Option<Vec<u8>> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= MAX_INPUT_BYTES && !bytes.is_empty()).then_some(bytes)
}

fn read_companion(
    directory: &Path,
    stem: &str,
    suffixes: &[&str],
    check_cancelled: &mut impl FnMut() -> Result<(), Cancelled>,
) -> Result<Vec<Draft>, Cancelled> {
    for suffix in suffixes {
        check_cancelled()?;
        let file = directory.join(format!("{stem}{suffix}"));
        if let Some(bytes) = read_file(&file)
            && let Ok(drafts) = crate::companion(Some(&bytes))
            && !drafts.is_empty()
        {
            return Ok(drafts);
        }
    }
    Ok(Vec::new())
}

#[cfg(windows)]
fn is_directory_link(entry: &DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt;
    // Junction 和其它目录重解析点也可能将递归扫描引出配置目录。
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    entry.metadata().map_or(true, |metadata| {
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    })
}

#[cfg(not(windows))]
fn is_directory_link(_: &DirEntry) -> bool {
    // DirEntry::file_type 已经将符号链接与普通目录区分开。
    false
}
