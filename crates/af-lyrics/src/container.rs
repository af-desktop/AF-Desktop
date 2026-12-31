//! 解码本地歌词容器，先限制解压体积再交给文本解析。

use flate2::{Decompress, FlushDecompress, Status};

use super::{MAX_INPUT_BYTES, ParseError};

mod qrc_cipher;

// 酷狗 KRC 的固定掩码与 Lyricify 的解码契约一致。
const KRC_MASK: [u8; 16] = *b"@Gaw^2tGQ61-\xce\xd2ni";
pub(super) const QRC_CACHE_HEADER: &[u8; 11] = b"\x98\x25\xb0\xac\xe3\x02\x83\x68\xe8\xfc\x6c";
const QMC_MASK: [u8; 128] = [
    0xc3, 0x4a, 0xd6, 0xca, 0x90, 0x67, 0xf7, 0x52, 0xd8, 0xa1, 0x66, 0x62, 0x9f, 0x5b, 0x09, 0x00,
    0xc3, 0x5e, 0x95, 0x23, 0x9f, 0x13, 0x11, 0x7e, 0xd8, 0x92, 0x3f, 0xbc, 0x90, 0xbb, 0x74, 0x0e,
    0xc3, 0x47, 0x74, 0x3d, 0x90, 0xaa, 0x3f, 0x51, 0xd8, 0xf4, 0x11, 0x84, 0x9f, 0xde, 0x95, 0x1d,
    0xc3, 0xc6, 0x09, 0xd5, 0x9f, 0xfa, 0x66, 0xf9, 0xd8, 0xf0, 0xf7, 0xa0, 0x90, 0xa1, 0xd6, 0xf3,
    0xc3, 0xf3, 0xd6, 0xa1, 0x90, 0xa0, 0xf7, 0xf0, 0xd8, 0xf9, 0x66, 0xfa, 0x9f, 0xd5, 0x09, 0xc6,
    0xc3, 0x1d, 0x95, 0xde, 0x9f, 0x84, 0x11, 0xf4, 0xd8, 0x51, 0x3f, 0xaa, 0x90, 0x3d, 0x74, 0x47,
    0xc3, 0x0e, 0x74, 0xbb, 0x90, 0xbc, 0x3f, 0x92, 0xd8, 0x7e, 0x11, 0x13, 0x9f, 0x23, 0x95, 0x5e,
    0xc3, 0x00, 0x09, 0x5b, 0x9f, 0x62, 0x66, 0xa1, 0xd8, 0x52, 0xf7, 0x67, 0x90, 0xca, 0xd6, 0x4a,
];

pub(super) fn decode_krc(payload: &[u8]) -> Result<String, ParseError> {
    let compressed: Vec<_> = payload
        .iter()
        .zip(KRC_MASK.into_iter().cycle())
        .map(|(byte, mask)| byte ^ mask)
        .collect();
    inflate(&compressed, 0)
}

pub(super) fn decode_qrc_hex(hex: &str) -> Result<String, ParseError> {
    let (pairs, trailing) = hex.as_bytes().as_chunks::<2>();
    if !trailing.is_empty() {
        return Err(ParseError::InvalidContainer);
    }
    let bytes = pairs
        .iter()
        .map(|pair| {
            let digits = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(digits, 16).ok()
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(ParseError::InvalidContainer)?;
    decode_qrc(bytes)
}

pub(super) fn decode_qrc_cache(bytes: &[u8]) -> Result<String, ParseError> {
    let data = bytes
        .iter()
        .enumerate()
        .skip(QRC_CACHE_HEADER.len())
        .map(|(index, byte)| {
            let index = if index > 0x7fff {
                index % 0x7fff
            } else {
                index
            };
            byte ^ QMC_MASK[index & 0x7f]
        })
        .collect();
    decode_qrc(data)
}

fn decode_qrc(mut data: Vec<u8>) -> Result<String, ParseError> {
    let (blocks, trailing) = data.as_chunks_mut::<8>();
    if blocks.is_empty() || !trailing.is_empty() {
        return Err(ParseError::InvalidContainer);
    }
    qrc_cipher::decrypt(blocks);
    inflate(&data, 7)
}

fn inflate(compressed: &[u8], padding_limit: usize) -> Result<String, ParseError> {
    const MIN_INFLATE_CAPACITY: usize = 4_096;
    const MAX_INITIAL_INFLATE_CAPACITY: usize = 65_536;
    let max_output = MAX_INPUT_BYTES + 1;
    let initial = compressed
        .len()
        .saturating_mul(4)
        .clamp(MIN_INFLATE_CAPACITY, MAX_INITIAL_INFLATE_CAPACITY);
    let mut decoder = Decompress::new(true);
    let mut output = Vec::with_capacity(initial);
    loop {
        let before_in = decoder.total_in() as usize;
        let before_out = output.len();
        let status = decoder
            .decompress_vec(&compressed[before_in..], &mut output, FlushDecompress::None)
            .map_err(|_| ParseError::InvalidContainer)?;
        if output.len() > MAX_INPUT_BYTES {
            return Err(ParseError::InputTooLarge);
        }
        match status {
            Status::StreamEnd => break,
            Status::Ok | Status::BufError => {
                if output.len() == output.capacity() {
                    if output.capacity() >= max_output {
                        return Err(ParseError::InputTooLarge);
                    }
                    let next_cap = output.capacity().saturating_mul(2).min(max_output);
                    output.reserve_exact(next_cap - output.len());
                    continue;
                }
                if decoder.total_in() as usize == before_in && output.len() == before_out {
                    return Err(ParseError::InvalidContainer);
                }
            }
        }
    }
    if compressed.len() - decoder.total_in() as usize > padding_limit {
        return Err(ParseError::InvalidContainer);
    }
    output.shrink_to_fit();
    let mut text = String::from_utf8(output).map_err(|_| ParseError::InvalidEncoding)?;
    if text.starts_with('\u{feff}') {
        text.drain(..'\u{feff}'.len_utf8());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::{Compression, write::ZlibEncoder};

    use super::*;

    // 用 WPF 基线引用的 Lyricify 0.2.0 生成，验证独立的 QRC 密码块实现。
    const QRC_HEX: &str = "C5C78D7D1CC1EA89D2FB3974AC223E9C705A372C03CF6E8353205F9B3AC2F69D7C74D995A964CE777D6772410C61AEABA6D4CE69454C727057FC767AC804E84B";

    #[test]
    fn decodes_baseline_qrc_ciphertext() {
        let lyrics = decode_qrc_hex(QRC_HEX).unwrap();
        assert_eq!(
            lyrics,
            "<Qrc><Lyric_1 LyricContent=\"[1000,500]Probe(1000,500)\"/></Qrc>"
        );
        assert_eq!(
            decode_qrc_hex(&QRC_HEX[..QRC_HEX.len() - 2]),
            Err(ParseError::InvalidContainer)
        );
    }

    fn encode(text: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(text).unwrap();
        encoder
            .finish()
            .unwrap()
            .into_iter()
            .zip(KRC_MASK.into_iter().cycle())
            .map(|(byte, mask)| byte ^ mask)
            .collect()
    }

    #[test]
    fn rejects_truncated_and_oversized_krc() {
        let mut truncated = encode(b"[1000,500]<0,500,0>Example");
        truncated.pop();
        assert_eq!(decode_krc(&truncated), Err(ParseError::InvalidContainer));

        let expanded = encode(&vec![b'A'; MAX_INPUT_BYTES + 1]);
        assert_eq!(decode_krc(&expanded), Err(ParseError::InputTooLarge));

        let exact = encode(&vec![b'B'; MAX_INPUT_BYTES]);
        assert_eq!(decode_krc(&exact).unwrap().len(), MAX_INPUT_BYTES);
    }

    #[test]
    fn rejects_zlib_bomb_exceeding_max_input_bytes() {
        let bomb = encode(&vec![b' '; 8 * MAX_INPUT_BYTES]);
        assert!(bomb.len() < 65_536);
        assert_eq!(decode_krc(&bomb), Err(ParseError::InputTooLarge));
    }
}
