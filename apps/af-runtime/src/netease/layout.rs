//! 识别固定 WPF 基线的 x64 播放布局。签名源自 NetEase-Cloud-Music-DiscordRPC，经 WPF 版采用。

use std::ops::Range;
use std::sync::LazyLock;

const MAX_TEXT_BYTES: usize = 32 * 1024 * 1024;
const SECTION_ENTRY_BYTES: usize = 40;

static PLAYER_SIGNATURE: LazyLock<Vec<Option<u8>>> = LazyLock::new(|| {
    signature(
        "48 8D 0D ? ? ? ? E8 ? ? ? ? 48 8D 0D ? ? ? ? E8 ? ? ? ? 90 48 8D 0D ? ? ? ? E8 ? ? ? ? 48 8D 05 ? ? ? ? 48 8D A5 ? ? ? ? 5F 5D C3 CC CC CC CC CC 48 89 4C 24 ? 55 57 48 81 EC ? ? ? ? 48 8D 6C 24 ? 48 8D 7C 24",
    )
});
static POSITION_SIGNATURE: LazyLock<Vec<Option<u8>>> =
    LazyLock::new(|| signature("66 0F 2E 0D ? ? ? ? 7A ? 75 ? 66 0F 2E 15"));

#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    pub player_rva: usize,
    pub position_rva: usize,
}

pub(super) fn text_section(headers: &[u8], image_size: usize) -> Option<Range<usize>> {
    if !headers.starts_with(b"MZ") {
        return None;
    }
    let pe = usize::try_from(u32::from_le_bytes(bytes(headers, 0x3c)?)).ok()?;
    let file = pe.checked_add(4)?;
    if bytes::<4>(headers, pe)? != *b"PE\0\0" || u16::from_le_bytes(bytes(headers, file)?) != 0x8664
    {
        return None;
    }
    let count = usize::from(u16::from_le_bytes(bytes(headers, file.checked_add(2)?)?));
    let optional_bytes = usize::from(u16::from_le_bytes(bytes(headers, file.checked_add(16)?)?));
    let optional = file.checked_add(20)?;
    if optional_bytes < 2 || u16::from_le_bytes(bytes(headers, optional)?) != 0x20b || count > 96 {
        return None;
    }
    let table = optional.checked_add(optional_bytes)?;
    let length = count.checked_mul(SECTION_ENTRY_BYTES)?;
    let sections = headers.get(table..table.checked_add(length)?)?;
    let (sections, _) = sections.as_chunks::<SECTION_ENTRY_BYTES>();
    let text = sections
        .iter()
        .find(|section| section.starts_with(b".text\0"))?;
    let len = u32::from_le_bytes(bytes(text, 8)?) as usize;
    let start = u32::from_le_bytes(bytes(text, 12)?) as usize;
    let end = start.checked_add(len)?;
    (start != 0 && len != 0 && len <= MAX_TEXT_BYTES && end <= image_size).then_some(start..end)
}

pub(super) fn locate(text: &[u8], text_rva: usize, image_size: usize) -> Option<Layout> {
    let player = unique_reference(text, text_rva, &PLAYER_SIGNATURE, 3)?;
    let position = unique_reference(text, text_rva, &POSITION_SIGNATURE, 4)?;
    if player.checked_add(0xb0)? > image_size || position.checked_add(8)? > image_size {
        return None;
    }
    Some(Layout {
        player_rva: player,
        position_rva: position,
    })
}

fn unique_reference(
    text: &[u8],
    text_rva: usize,
    signature: &[Option<u8>],
    offset: usize,
) -> Option<usize> {
    let at = find_unique_pattern(text, signature)?;
    let instruction = text.get(at..at.checked_add(signature.len())?)?;
    let displacement = i32::from_le_bytes(bytes(instruction, offset)?);
    text_rva
        .checked_add(at)?
        .checked_add(offset + 4)?
        .checked_add_signed(displacement as isize)
}

/// 在 `.text` 字节流中用 Horspool 跳跃表查找唯一命中，避免 Debug 构建下大段扫描耗时。
fn find_unique_pattern(haystack: &[u8], pattern: &[Option<u8>]) -> Option<usize> {
    let pat_len = pattern.len();
    if pat_len == 0 || haystack.len() < pat_len {
        return None;
    }
    // 选取签名中最长的连续固定字节段作为 Horspool 锚点。
    let (anchor_start, anchor_len) = longest_fixed_run(pattern)?;
    let anchor: Vec<u8> = pattern[anchor_start..anchor_start + anchor_len]
        .iter()
        .map(|b| b.unwrap())
        .collect();
    let checks: Vec<(usize, u8)> = pattern
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            let byte = (*b)?;
            (!(anchor_start..anchor_start + anchor_len).contains(&i)).then_some((i, byte))
        })
        .collect();

    let mut shift = [anchor_len; 256];
    let last_anchor = anchor_len - 1;
    let mut k = 0;
    while k < last_anchor {
        shift[usize::from(anchor[k])] = last_anchor - k;
        k += 1;
    }

    let anchor_tail = anchor[last_anchor];
    let limit = haystack.len() - pat_len;
    let mut i = 0usize;
    let mut matched: Option<usize> = None;
    while i <= limit {
        let tail_byte = haystack[i + anchor_start + last_anchor];
        if tail_byte == anchor_tail
            && haystack[i + anchor_start..i + anchor_start + anchor_len] == anchor[..]
        {
            let mut full = true;
            for &(idx, expected) in &checks {
                if haystack[i + idx] != expected {
                    full = false;
                    break;
                }
            }
            if full {
                if matched.is_some() {
                    return None;
                }
                matched = Some(i);
            }
        }
        i += shift[usize::from(tail_byte)];
    }
    matched
}

fn longest_fixed_run(pattern: &[Option<u8>]) -> Option<(usize, usize)> {
    let mut best = (0usize, 0usize);
    let mut cur_start = 0usize;
    let mut cur_len = 0usize;
    for (i, byte) in pattern.iter().enumerate() {
        if byte.is_some() {
            if cur_len == 0 {
                cur_start = i;
            }
            cur_len += 1;
            if cur_len > best.1 {
                best = (cur_start, cur_len);
            }
        } else {
            cur_len = 0;
        }
    }
    (best.1 > 0).then_some(best)
}

fn signature(text: &str) -> Vec<Option<u8>> {
    text.split_ascii_whitespace()
        .map(|token| {
            (token != "?").then(|| u8::from_str_radix(token, 16).expect("valid static signature"))
        })
        .collect()
}

fn bytes<const N: usize>(body: &[u8], offset: usize) -> Option<[u8; N]> {
    body.get(offset..offset.checked_add(N)?)?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instruction(signature: &[Option<u8>], displacement_at: usize, displacement: i32) -> Vec<u8> {
        let mut result: Vec<_> = signature
            .iter()
            .map(|value| value.unwrap_or_default())
            .collect();
        result[displacement_at..displacement_at + 4].copy_from_slice(&displacement.to_le_bytes());
        result
    }

    #[test]
    fn recognizes_unique_in_bounds_x64_layout() {
        let mut text = instruction(&PLAYER_SIGNATURE, 3, 1024);
        let position = text.len();
        text.extend(instruction(&POSITION_SIGNATURE, 4, -16));
        let layout = locate(&text, 512, 4096).unwrap();
        assert_eq!(layout.player_rva, 512 + 7 + 1024);
        assert_eq!(layout.position_rva, 512 + position + 8 - 16);
        assert!(locate(&text, 512, 1600).is_none());
        text.extend(instruction(&PLAYER_SIGNATURE, 3, 1024));
        assert!(locate(&text, 512, 4096).is_none());
    }

    #[test]
    fn rejects_invalid_or_truncated_module_headers() {
        let mut headers = vec![0; 128];
        headers[0..2].copy_from_slice(b"MZ");
        headers[0x3c..0x40].copy_from_slice(&64_u32.to_le_bytes());
        headers[64..68].copy_from_slice(b"PE\0\0");
        headers[68..70].copy_from_slice(&0x8664_u16.to_le_bytes());
        headers[70..72].copy_from_slice(&1_u16.to_le_bytes());
        headers[84..86].copy_from_slice(&2_u16.to_le_bytes());
        headers[88..90].copy_from_slice(&0x20b_u16.to_le_bytes());
        headers.extend([0; 2]);
        headers[90..96].copy_from_slice(b".text\0");
        headers[98..102].copy_from_slice(&400_u32.to_le_bytes());
        headers[102..106].copy_from_slice(&1024_u32.to_le_bytes());
        assert_eq!(text_section(&headers, 4096), Some(1024..1424));
        assert!(text_section(&headers, 1423).is_none());
        assert!(text_section(&headers[..129], 4096).is_none());
        headers[68..70].copy_from_slice(&0x14c_u16.to_le_bytes());
        assert!(text_section(&headers, 4096).is_none());
    }
}
