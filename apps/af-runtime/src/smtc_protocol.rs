//! SMTC 独立工作进程与 `af-runtime` 主进程之间的命名管道二进制帧协议。

use std::ffi::OsString;
use std::io;

use af_contract::media::{MediaAction, MediaSession};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const WORKER_ARG: &str = "--smtc-worker";
pub const PIPE_ARG: &str = "--pipe";
pub const PARENT_PID_ARG: &str = "--parent-pid";
pub const MAX_HEADER_BYTES: usize = 256 * 1024;
pub const MAX_BINARY_BYTES: usize = 4 * 1024 * 1024;
/// 原始封面上限：Base64 编码后需稳定装入 `af-wire` 的 1 MiB 单帧上限。
pub const MAX_ARTWORK_BYTES: usize = 512 * 1024;

/// 固定帧头长度：`kind(1) + request_id(4) + header_len(4) + binary_len(4)`。
const FRAME_HEADER_LEN: usize = 13;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum FrameKind {
    Request = 1,
    Response = 2,
    Event = 3,
}

impl FrameKind {
    fn from_byte(byte: u8) -> io::Result<Self> {
        match byte {
            1 => Ok(Self::Request),
            2 => Ok(Self::Response),
            3 => Ok(Self::Event),
            _ => Err(invalid_data(format!("unknown SMTC frame kind: {byte}"))),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub kind: FrameKind,
    pub request_id: u32,
    pub header: Vec<u8>,
    pub binary: Option<Vec<u8>>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum WorkerRequest {
    GetSessions,
    Artwork {
        key: String,
    },
    Control {
        key: String,
        operation: MediaAction,
        position_ms: Option<i64>,
    },
    Stop,
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct WorkerResponse {
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub sessions: Vec<MediaSession>,
    #[serde(default)]
    pub focused_key: Option<String>,
    #[serde(default)]
    pub artwork_content_type: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum WorkerEvent {
    SessionsDirty,
}

pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, frame: &Frame) -> io::Result<()> {
    let header_len = frame.header.len();
    if header_len > MAX_HEADER_BYTES {
        return Err(invalid_data(format!(
            "SMTC frame header exceeds limit: {header_len}"
        )));
    }
    let binary = frame.binary.as_deref().unwrap_or(&[]);
    let binary_len = binary.len();
    if binary_len > MAX_BINARY_BYTES {
        return Err(invalid_data(format!(
            "SMTC frame binary exceeds limit: {binary_len}"
        )));
    }
    let header_len_u32 = u32::try_from(header_len).map_err(invalid_data)?;
    let binary_len_u32 = u32::try_from(binary_len).map_err(invalid_data)?;

    let mut prefix = [0u8; FRAME_HEADER_LEN];
    prefix[0] = frame.kind as u8;
    prefix[1..5].copy_from_slice(&frame.request_id.to_le_bytes());
    prefix[5..9].copy_from_slice(&header_len_u32.to_le_bytes());
    prefix[9..13].copy_from_slice(&binary_len_u32.to_le_bytes());

    writer.write_all(&prefix).await?;
    if !frame.header.is_empty() {
        writer.write_all(&frame.header).await?;
    }
    if !binary.is_empty() {
        writer.write_all(binary).await?;
    }
    writer.flush().await
}

pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Option<Frame>> {
    let mut kind_byte = [0u8; 1];
    match reader.read(&mut kind_byte).await {
        Ok(0) => return Ok(None),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let kind = FrameKind::from_byte(kind_byte[0])?;

    let mut rest = [0u8; FRAME_HEADER_LEN - 1];
    reader.read_exact(&mut rest).await?;
    let request_id = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]);
    let header_len = u32::from_le_bytes([rest[4], rest[5], rest[6], rest[7]]) as usize;
    let binary_len = u32::from_le_bytes([rest[8], rest[9], rest[10], rest[11]]) as usize;

    if header_len > MAX_HEADER_BYTES {
        return Err(invalid_data(format!(
            "SMTC frame header exceeds limit: {header_len}"
        )));
    }
    if binary_len > MAX_BINARY_BYTES {
        return Err(invalid_data(format!(
            "SMTC frame binary exceeds limit: {binary_len}"
        )));
    }

    let mut header = vec![0u8; header_len];
    if header_len > 0 {
        reader.read_exact(&mut header).await?;
    }
    let binary = if binary_len > 0 {
        let mut bytes = vec![0u8; binary_len];
        reader.read_exact(&mut bytes).await?;
        Some(bytes)
    } else {
        None
    };

    Ok(Some(Frame {
        kind,
        request_id,
        header,
        binary,
    }))
}

pub fn encode_request(request_id: u32, request: &WorkerRequest) -> io::Result<Frame> {
    encode_json_frame(FrameKind::Request, request_id, request, None)
}

pub fn decode_request(frame: &Frame) -> io::Result<WorkerRequest> {
    decode_json_frame(FrameKind::Request, frame)
}

pub fn encode_response(
    request_id: u32,
    response: &WorkerResponse,
    binary: Option<Vec<u8>>,
) -> io::Result<Frame> {
    encode_json_frame(FrameKind::Response, request_id, response, binary)
}

pub fn decode_response(frame: &Frame) -> io::Result<WorkerResponse> {
    decode_json_frame(FrameKind::Response, frame)
}

pub fn encode_event(event: &WorkerEvent) -> io::Result<Frame> {
    encode_json_frame(FrameKind::Event, 0, event, None)
}

pub fn decode_event(frame: &Frame) -> io::Result<WorkerEvent> {
    decode_json_frame(FrameKind::Event, frame)
}

/// 解析 `--smtc-worker --pipe <name> --parent-pid <pid>`（允许两个选项交换顺序）。
pub fn try_parse_worker_args(args: &[OsString]) -> Option<(String, u32)> {
    let [first, rest @ ..] = args else {
        return None;
    };
    if first != WORKER_ARG {
        return None;
    }

    let mut pipe = None;
    let mut parent_pid = None;
    let mut remaining = rest;
    while !remaining.is_empty() {
        remaining = match remaining {
            [flag, value, tail @ ..] if flag == PIPE_ARG && pipe.is_none() => {
                let text = value.to_str()?;
                if text.is_empty() || text.starts_with("--") {
                    return None;
                }
                pipe = Some(text.to_owned());
                tail
            }
            [flag, value, tail @ ..] if flag == PARENT_PID_ARG && parent_pid.is_none() => {
                let pid = value.to_str()?.parse::<u32>().ok()?;
                if pid == 0 {
                    return None;
                }
                parent_pid = Some(pid);
                tail
            }
            _ => return None,
        };
    }

    Some((pipe?, parent_pid?))
}

fn encode_json_frame<T: Serialize>(
    kind: FrameKind,
    request_id: u32,
    value: &T,
    binary: Option<Vec<u8>>,
) -> io::Result<Frame> {
    let header = serde_json::to_vec(value).map_err(invalid_data)?;
    if header.len() > MAX_HEADER_BYTES {
        return Err(invalid_data(format!(
            "SMTC frame header exceeds limit: {}",
            header.len()
        )));
    }
    if binary
        .as_deref()
        .is_some_and(|b| b.len() > MAX_BINARY_BYTES)
    {
        return Err(invalid_data("SMTC frame binary exceeds limit"));
    }
    Ok(Frame {
        kind,
        request_id,
        header,
        binary,
    })
}

fn decode_json_frame<T: for<'de> Deserialize<'de>>(
    expected: FrameKind,
    frame: &Frame,
) -> io::Result<T> {
    if frame.kind != expected {
        return Err(invalid_data(format!(
            "unexpected SMTC frame kind: expected {:?}, got {:?}",
            expected, frame.kind
        )));
    }
    serde_json::from_slice(&frame.header).map_err(invalid_data)
}

fn invalid_data(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[tokio::test]
    async fn frames_round_trip_with_request_response_event_and_raw_binary() {
        let mut buf = Vec::new();

        let req = encode_request(
            7,
            &WorkerRequest::Control {
                key: "smtc-1".into(),
                operation: MediaAction::Seek,
                position_ms: Some(12_345),
            },
        )
        .unwrap();
        write_frame(&mut buf, &req).await.unwrap();

        let raw_png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0xff, 0x00];
        let resp = encode_response(
            7,
            &WorkerResponse {
                ok: true,
                artwork_content_type: Some("image/png".into()),
                ..Default::default()
            },
            Some(raw_png.clone()),
        )
        .unwrap();
        write_frame(&mut buf, &resp).await.unwrap();

        let event = encode_event(&WorkerEvent::SessionsDirty).unwrap();
        write_frame(&mut buf, &event).await.unwrap();

        let mut reader = Cursor::new(buf);

        let read_req = read_frame(&mut reader).await.unwrap().unwrap();
        assert_eq!(read_req.kind, FrameKind::Request);
        assert_eq!(read_req.request_id, 7);
        assert!(read_req.binary.is_none());
        assert!(matches!(
            decode_request(&read_req).unwrap(),
            WorkerRequest::Control {
                key,
                operation: MediaAction::Seek,
                position_ms: Some(12_345),
            } if key == "smtc-1"
        ));

        let read_resp = read_frame(&mut reader).await.unwrap().unwrap();
        assert_eq!(read_resp.kind, FrameKind::Response);
        assert_eq!(read_resp.request_id, 7);
        assert_eq!(read_resp.binary.as_deref(), Some(raw_png.as_slice()));
        let decoded_resp = decode_response(&read_resp).unwrap();
        assert!(decoded_resp.ok);
        assert_eq!(
            decoded_resp.artwork_content_type.as_deref(),
            Some("image/png")
        );

        let read_event = read_frame(&mut reader).await.unwrap().unwrap();
        assert_eq!(read_event.kind, FrameKind::Event);
        assert_eq!(read_event.request_id, 0);
        assert!(matches!(
            decode_event(&read_event).unwrap(),
            WorkerEvent::SessionsDirty
        ));

        assert!(read_frame(&mut reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_oversized_header_and_binary_and_unknown_kind() {
        let mut sink = Vec::new();
        let huge_header = Frame {
            kind: FrameKind::Request,
            request_id: 1,
            header: vec![b'a'; MAX_HEADER_BYTES + 1],
            binary: None,
        };
        assert_eq!(
            write_frame(&mut sink, &huge_header)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        let huge_binary = Frame {
            kind: FrameKind::Response,
            request_id: 2,
            header: br#"{"ok":true}"#.to_vec(),
            binary: Some(vec![0u8; MAX_BINARY_BYTES + 1]),
        };
        assert_eq!(
            write_frame(&mut sink, &huge_binary)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        let mut bad_header_prefix = [0u8; FRAME_HEADER_LEN];
        bad_header_prefix[0] = FrameKind::Request as u8;
        bad_header_prefix[5..9].copy_from_slice(&((MAX_HEADER_BYTES + 1) as u32).to_le_bytes());
        assert_eq!(
            read_frame(&mut bad_header_prefix.as_slice())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        let mut bad_binary_prefix = [0u8; FRAME_HEADER_LEN];
        bad_binary_prefix[0] = FrameKind::Response as u8;
        bad_binary_prefix[9..13].copy_from_slice(&((MAX_BINARY_BYTES + 1) as u32).to_le_bytes());
        assert_eq!(
            read_frame(&mut bad_binary_prefix.as_slice())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        let mut bad_kind = [0u8; FRAME_HEADER_LEN];
        bad_kind[0] = 9;
        assert_eq!(
            read_frame(&mut bad_kind.as_slice())
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[tokio::test]
    async fn eof_on_first_byte_returns_none_and_truncated_header_errors() {
        let empty: [u8; 0] = [];
        assert!(read_frame(&mut empty.as_slice()).await.unwrap().is_none());
        let err = read_frame(&mut [FrameKind::Request as u8, 1, 2].as_slice())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn parses_worker_args_and_rejects_invalid_forms() {
        let os = |items: &[&str]| {
            items
                .iter()
                .copied()
                .map(OsString::from)
                .collect::<Vec<_>>()
        };

        assert_eq!(
            try_parse_worker_args(&os(&[
                "--smtc-worker",
                "--pipe",
                r"\\.\pipe\AF-Desktop.Smtc.1.abc",
                "--parent-pid",
                "1234",
            ])),
            Some((r"\\.\pipe\AF-Desktop.Smtc.1.abc".into(), 1234))
        );
        assert_eq!(
            try_parse_worker_args(&os(&[
                "--smtc-worker",
                "--parent-pid",
                "42",
                "--pipe",
                "pipe-a",
            ])),
            Some(("pipe-a".into(), 42))
        );
        assert_eq!(try_parse_worker_args(&os(&[])), None);
        assert_eq!(
            try_parse_worker_args(&os(&["serve", "--pipe", "pipe-a", "--parent-pid", "42"])),
            None
        );
        assert_eq!(
            try_parse_worker_args(&os(&["--smtc-worker", "--pipe", "pipe-a"])),
            None
        );
        assert_eq!(
            try_parse_worker_args(&os(&[
                "--smtc-worker",
                "--pipe",
                "pipe-a",
                "--parent-pid",
                "0"
            ])),
            None
        );
        assert_eq!(
            try_parse_worker_args(&os(&["--smtc-worker", "--pipe", "--parent-pid", "42"])),
            None
        );
        assert_eq!(
            try_parse_worker_args(&os(&[
                "--smtc-worker",
                "--pipe",
                "pipe-a",
                "--pipe",
                "pipe-b",
                "--parent-pid",
                "42",
            ])),
            None
        );
        assert_eq!(
            try_parse_worker_args(&os(&[
                "--smtc-worker",
                "--pipe",
                "pipe-a",
                "--parent-pid",
                "42",
                "--extra",
            ])),
            None
        );
    }
}
