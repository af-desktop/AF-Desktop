//! 轻量 RFC 4648 Standard Base64 编解码（含严格填充与尾位校验）。

use std::fmt;

const ENCODE_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

const INVALID: u8 = 0xFF;

const fn build_decode_table() -> [u8; 256] {
    let mut table = [INVALID; 256];
    let mut i = 0;
    while i < 64 {
        table[ENCODE_TABLE[i] as usize] = i as u8;
        i += 1;
    }
    table
}

const DECODE_TABLE: [u8; 256] = build_decode_table();

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeError {
    InvalidLength,
    InvalidByte(usize, u8),
    InvalidPadding,
    NonZeroTrailingBits,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::InvalidLength => f.write_str("invalid base64 length"),
            Self::InvalidByte(index, byte) => {
                write!(f, "invalid base64 byte 0x{byte:02X} at offset {index}")
            }
            Self::InvalidPadding => f.write_str("invalid base64 padding"),
            Self::NonZeroTrailingBits => f.write_str("non-zero trailing bits in base64"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// 将字节切片编码为标准 RFC 4648 Base64 字符串（带 `=` 填充）。
pub fn encode(input: &[u8]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let mut out = Vec::with_capacity(input.len().div_ceil(3) * 4);
    let (chunks, rem) = input.as_chunks::<3>();
    for chunk in chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(ENCODE_TABLE[((n >> 18) & 0x3F) as usize]);
        out.push(ENCODE_TABLE[((n >> 12) & 0x3F) as usize]);
        out.push(ENCODE_TABLE[((n >> 6) & 0x3F) as usize]);
        out.push(ENCODE_TABLE[(n & 0x3F) as usize]);
    }
    match rem.len() {
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(ENCODE_TABLE[((n >> 18) & 0x3F) as usize]);
            out.push(ENCODE_TABLE[((n >> 12) & 0x3F) as usize]);
            out.push(b'=');
            out.push(b'=');
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(ENCODE_TABLE[((n >> 18) & 0x3F) as usize]);
            out.push(ENCODE_TABLE[((n >> 12) & 0x3F) as usize]);
            out.push(ENCODE_TABLE[((n >> 6) & 0x3F) as usize]);
            out.push(b'=');
        }
        _ => {}
    }
    String::from_utf8(out).expect("base64 alphabet is valid UTF-8")
}

/// 解码标准 RFC 4648 Base64 数据（要求合法 4 字节分组与规范 `=` 填充）。
pub fn decode(input: impl AsRef<[u8]>) -> Result<Vec<u8>, DecodeError> {
    let bytes = input.as_ref();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return Err(DecodeError::InvalidLength);
    }

    let pad = if bytes[bytes.len() - 1] == b'=' {
        if bytes[bytes.len() - 2] == b'=' { 2 } else { 1 }
    } else {
        0
    };

    let out_len = (bytes.len() / 4) * 3 - pad;
    let mut out = Vec::with_capacity(out_len);
    let last_block_start = bytes.len() - 4;

    let mut offset = 0;
    while offset < last_block_start {
        let v0 = decode_digit(bytes[offset], offset)?;
        let v1 = decode_digit(bytes[offset + 1], offset + 1)?;
        let v2 = decode_digit(bytes[offset + 2], offset + 2)?;
        let v3 = decode_digit(bytes[offset + 3], offset + 3)?;
        let n = ((v0 as u32) << 18) | ((v1 as u32) << 12) | ((v2 as u32) << 6) | (v3 as u32);
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
        offset += 4;
    }

    let b0 = bytes[last_block_start];
    let b1 = bytes[last_block_start + 1];
    let b2 = bytes[last_block_start + 2];
    let b3 = bytes[last_block_start + 3];

    let v0 = decode_digit(b0, last_block_start)?;
    let v1 = decode_digit(b1, last_block_start + 1)?;
    match pad {
        0 => {
            let v2 = decode_digit(b2, last_block_start + 2)?;
            let v3 = decode_digit(b3, last_block_start + 3)?;
            let n = ((v0 as u32) << 18) | ((v1 as u32) << 12) | ((v2 as u32) << 6) | (v3 as u32);
            out.push((n >> 16) as u8);
            out.push((n >> 8) as u8);
            out.push(n as u8);
        }
        1 => {
            let v2 = decode_digit(b2, last_block_start + 2)?;
            if (v2 & 0x03) != 0 {
                return Err(DecodeError::NonZeroTrailingBits);
            }
            let n = ((v0 as u32) << 18) | ((v1 as u32) << 12) | ((v2 as u32) << 6);
            out.push((n >> 16) as u8);
            out.push((n >> 8) as u8);
        }
        2 => {
            if (v1 & 0x0F) != 0 {
                return Err(DecodeError::NonZeroTrailingBits);
            }
            let n = ((v0 as u32) << 18) | ((v1 as u32) << 12);
            out.push((n >> 16) as u8);
        }
        _ => unreachable!(),
    }

    Ok(out)
}

#[inline]
fn decode_digit(byte: u8, offset: usize) -> Result<u8, DecodeError> {
    if byte == b'=' {
        return Err(DecodeError::InvalidPadding);
    }
    let val = DECODE_TABLE[byte as usize];
    if val == INVALID {
        return Err(DecodeError::InvalidByte(offset, byte));
    }
    Ok(val)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_vectors_roundtrip() {
        let vectors = [
            (b"".as_slice(), ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
            (&[0x00, 0xFF, 0x80, 0x7F], "AP+Afw=="),
        ];
        for (raw, encoded) in vectors {
            assert_eq!(encode(raw), encoded);
            assert_eq!(decode(encoded).unwrap(), raw);
        }
    }

    #[test]
    fn rejects_invalid_inputs() {
        assert_eq!(decode("Zg="), Err(DecodeError::InvalidLength));
        assert_eq!(decode("===="), Err(DecodeError::InvalidPadding));
        assert_eq!(decode("Z==="), Err(DecodeError::InvalidPadding));
        assert_eq!(decode("Zg==AAAA"), Err(DecodeError::InvalidPadding));
        assert_eq!(decode("Zh=="), Err(DecodeError::NonZeroTrailingBits));
        assert_eq!(decode("Zm9="), Err(DecodeError::NonZeroTrailingBits));
        assert_eq!(decode("Zm9!"), Err(DecodeError::InvalidByte(3, b'!')));
    }
}
