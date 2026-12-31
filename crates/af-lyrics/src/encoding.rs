//! 文本编码解码：BOM / UTF-8 快速路径 + Win32 `MultiByteToWideChar` 传统代码页回退。

use std::borrow::Cow;

use super::ParseError;

#[cfg(windows)]
const CP_GBK: u32 = 936;
#[cfg(windows)]
const CP_SHIFT_JIS: u32 = 932;
#[cfg(windows)]
const CP_UHC: u32 = 949;
#[cfg(windows)]
const CP_BIG5: u32 = 950;
#[cfg(windows)]
const CP_EUC_KR: u32 = 51949;
#[cfg(windows)]
const CP_GB18030: u32 = 54936;

/// 传统代码页严格探测顺序：GB18030（GBK 超集）优先，与既有 `encoding_rs::GB18030` 行为一致。
#[cfg(windows)]
const LEGACY_CODEPAGES: [u32; 6] = [CP_GB18030, CP_GBK, CP_BIG5, CP_SHIFT_JIS, CP_EUC_KR, CP_UHC];

/// 按 BOM、严格 UTF-8、Win32 传统代码页的顺序解码歌词文本。
pub(super) fn decode_text(bytes: &[u8]) -> Result<Cow<'_, str>, ParseError> {
    if let Some(body) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(body)
            .map(Cow::Borrowed)
            .map_err(|_| ParseError::InvalidEncoding);
    }
    if let Some(body) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(body, u16::from_le_bytes).map(Cow::Owned);
    }
    if let Some(body) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(body, u16::from_be_bytes).map(Cow::Owned);
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Ok(Cow::Borrowed(text));
    }

    #[cfg(windows)]
    {
        for codepage in LEGACY_CODEPAGES {
            if let Some(decoded) = decode_codepage(bytes, codepage) {
                return Ok(Cow::Owned(decoded));
            }
        }
        Err(ParseError::InvalidEncoding)
    }

    #[cfg(not(windows))]
    {
        Ok(String::from_utf8_lossy(bytes))
    }
}

fn decode_utf16(bytes: &[u8], from_bytes: fn([u8; 2]) -> u16) -> Result<String, ParseError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(ParseError::InvalidEncoding);
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| from_bytes(pair))
        .collect();
    String::from_utf16(&units).map_err(|_| ParseError::InvalidEncoding)
}

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn decode_codepage(bytes: &[u8], codepage: u32) -> Option<String> {
    use windows::Win32::Foundation::{ERROR_INVALID_FLAGS, GetLastError};
    use windows::Win32::Globalization::{
        MB_ERR_INVALID_CHARS, MULTI_BYTE_TO_WIDE_CHAR_FLAGS, MultiByteToWideChar,
    };

    if bytes.is_empty() {
        return Some(String::new());
    }
    if i32::try_from(bytes.len()).is_err() {
        return None;
    }

    let mut flags = MB_ERR_INVALID_CHARS;
    // SAFETY: `bytes` is non-empty with length fitting in `i32`, and passing `None` queries the
    // required UTF-16 output length without writing to memory.
    let mut required = unsafe { MultiByteToWideChar(codepage, flags, bytes, None) };
    let mut used_fallback_flags = false;
    if required == 0 {
        // SAFETY: Reads the thread-local error code from the immediately preceding Win32 call.
        let err = unsafe { GetLastError() };
        if err == ERROR_INVALID_FLAGS {
            flags = MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0);
            used_fallback_flags = true;
            // SAFETY: Same validated input slice; retries with zero flags for environments that
            // reject `MB_ERR_INVALID_CHARS` on this codepage (checked for U+FFFD below).
            required = unsafe { MultiByteToWideChar(codepage, flags, bytes, None) };
        }
    }
    if required <= 0 {
        return None;
    }

    let mut utf16 = vec![0u16; required as usize];
    // SAFETY: `utf16` is uniquely owned and sized to the exact count returned by the query call
    // above, with the same `codepage`, `flags`, and `bytes`.
    let written =
        unsafe { MultiByteToWideChar(codepage, flags, bytes, Some(utf16.as_mut_slice())) };
    if written <= 0 || (written as usize) > utf16.len() {
        return None;
    }
    utf16.truncate(written as usize);

    let decoded = String::from_utf16(&utf16).ok()?;
    if used_fallback_flags && decoded.contains('\u{FFFD}') {
        return None;
    }
    Some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_and_boms() {
        let plain = "[00:01]你好世界";
        let decoded = decode_text(plain.as_bytes()).unwrap();
        assert_eq!(decoded, plain);
        assert!(matches!(decoded, Cow::Borrowed(_)));

        let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
        utf8_bom.extend_from_slice(plain.as_bytes());
        assert_eq!(decode_text(&utf8_bom).unwrap(), plain);

        let mut utf16_le = vec![0xFF, 0xFE];
        for unit in plain.encode_utf16() {
            utf16_le.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(decode_text(&utf16_le).unwrap(), plain);

        let mut utf16_be = vec![0xFE, 0xFF];
        for unit in plain.encode_utf16() {
            utf16_be.extend_from_slice(&unit.to_be_bytes());
        }
        assert_eq!(decode_text(&utf16_be).unwrap(), plain);
    }

    #[test]
    fn rejects_malformed_bom_payloads() {
        assert_eq!(
            decode_text(&[0xEF, 0xBB, 0xBF, 0xFC, 0x20]),
            Err(ParseError::InvalidEncoding)
        );
        assert_eq!(
            decode_text(&[0xFF, 0xFE, 0x41]),
            Err(ParseError::InvalidEncoding)
        );
        assert_eq!(
            decode_text(&[0xFE, 0xFF, 0xD8, 0x00]),
            Err(ParseError::InvalidEncoding)
        );
    }

    #[cfg(windows)]
    #[test]
    fn decodes_legacy_cjk_codepages() {
        let gbk = [
            0x5B, 0x30, 0x30, 0x3A, 0x30, 0x31, 0x5D, 0xC4, 0xE3, 0xBA, 0xC3, 0xCA, 0xC0, 0xBD,
            0xE7,
        ];
        let gb18030 = [
            0x5B, 0x30, 0x30, 0x3A, 0x30, 0x31, 0x5D, 0xC4, 0xE3, 0xBA, 0xC3, 0x94, 0x39, 0xFC,
            0x36,
        ];
        let big5 = [
            0x5B, 0x30, 0x30, 0x3A, 0x30, 0x31, 0x5D, 0xC1, 0x63, 0xC5, 0xE9, 0xBA, 0x71, 0xB5,
            0xFC,
        ];
        let shift_jis = [
            0x5B, 0x30, 0x30, 0x3A, 0x30, 0x31, 0x5D, 0x82, 0xB1, 0x82, 0xF1, 0x82, 0xC9, 0x82,
            0xBF, 0x82, 0xCD,
        ];
        let euc_kr = [
            0x5B, 0x30, 0x30, 0x3A, 0x30, 0x31, 0x5D, 0xBE, 0xC8, 0xB3, 0xE7, 0xC7, 0xCF, 0xBC,
            0xBC, 0xBF, 0xE4,
        ];

        assert_eq!(decode_text(&gbk).unwrap(), "[00:01]你好世界");
        assert_eq!(decode_text(&gb18030).unwrap(), "[00:01]你好😀");
        assert_eq!(
            decode_codepage(&gbk, CP_GBK).as_deref(),
            Some("[00:01]你好世界")
        );
        assert_eq!(
            decode_codepage(&gb18030, CP_GB18030).as_deref(),
            Some("[00:01]你好😀")
        );
        assert_eq!(
            decode_codepage(&big5, CP_BIG5).as_deref(),
            Some("[00:01]繁體歌詞")
        );
        assert_eq!(
            decode_codepage(&shift_jis, CP_SHIFT_JIS).as_deref(),
            Some("[00:01]こんにちは")
        );
        assert_eq!(
            decode_codepage(&euc_kr, CP_EUC_KR).as_deref(),
            Some("[00:01]안녕하세요")
        );
        assert_eq!(
            decode_codepage(&euc_kr, CP_UHC).as_deref(),
            Some("[00:01]안녕하세요")
        );

        assert_eq!(decode_codepage(&gb18030, CP_GBK), None);
        assert_eq!(decode_text(&[0xFC, 0x20]), Err(ParseError::InvalidEncoding));
    }
}
