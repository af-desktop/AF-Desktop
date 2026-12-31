//! 有界 JSON 帧和当前 Windows 登录会话的管道传输。

use std::io;

use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[cfg(windows)]
mod platform;
#[cfg(windows)]
pub mod security;
#[cfg(windows)]
pub use platform::{connect, next_listener};

pub const MAX_FRAME_BYTES: u32 = 1024 * 1024;

pub fn name_in_namespace(sid: &str, namespace: Option<&str>) -> String {
    match namespace.and_then(af_contract::identity::parse_test_namespace) {
        Some(ns) => format!("{}{sid}-{ns}", af_contract::identity::PIPE_PREFIX),
        None => format!("{}{sid}", af_contract::identity::PIPE_PREFIX),
    }
}

pub fn name(sid: &str) -> String {
    name_in_namespace(
        sid,
        af_contract::identity::active_test_namespace().as_deref(),
    )
}

pub fn events_endpoint(base: &str) -> String {
    format!("{base}-events")
}

pub fn bus_endpoint(base: &str) -> String {
    format!("{base}-bus")
}

pub async fn read_frame<T: DeserializeOwned>(
    reader: &mut (impl AsyncRead + Unpin),
) -> io::Result<T> {
    serde_json::from_slice(&read_payload(reader).await?).map_err(invalid_data)
}

pub async fn read_payload(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let len = reader.read_u32_le().await?;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(invalid_data("Invalid pipe message length"));
    }
    let mut bytes = vec![0; len as usize];
    reader.read_exact(&mut bytes).await?;
    Ok(bytes)
}

pub async fn write_frame(
    writer: &mut (impl AsyncWrite + Unpin),
    value: &impl Serialize,
) -> io::Result<()> {
    let mut frame = Vec::with_capacity(256);
    frame.extend_from_slice(&0u32.to_le_bytes());
    serde_json::to_writer(&mut frame, value).map_err(invalid_data)?;
    let len = u32::try_from(frame.len() - 4).map_err(invalid_data)?;
    if len > MAX_FRAME_BYTES {
        return Err(invalid_data("Pipe message exceeds 1 MiB"));
    }
    frame[..4].copy_from_slice(&len.to_le_bytes());
    writer.write_all(&frame).await?;
    writer.flush().await
}

pub fn invalid_data(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use super::*;

    #[derive(Default)]
    struct RecordingWriter {
        buf: Vec<u8>,
        write_lengths: Vec<usize>,
        flush_calls: usize,
    }

    impl AsyncWrite for RecordingWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            let this = self.get_mut();
            this.buf.extend_from_slice(buf);
            this.write_lengths.push(buf.len());
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.get_mut().flush_calls += 1;
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn frames_round_trip_and_reject_bounds_before_reading_the_body() {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &"text").await.unwrap();
        assert_eq!(&bytes[..4], &[6, 0, 0, 0]);
        assert_eq!(
            read_frame::<String>(&mut bytes.as_slice()).await.unwrap(),
            "text"
        );
        for len in [0, MAX_FRAME_BYTES + 1] {
            let header = len.to_le_bytes();
            let error = read_frame::<String>(&mut header.as_slice())
                .await
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
        let error = read_frame::<String>(&mut &bytes[..bytes.len() - 1])
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        let error = write_frame(&mut bytes, &"a".repeat(MAX_FRAME_BYTES as usize))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(bytes.len(), 10);
    }

    #[tokio::test]
    async fn write_frame_emits_single_contiguous_buffer_and_flushes() {
        let payload = "hello";
        let expected_payload = serde_json::to_vec(&payload).unwrap();
        let mut writer = RecordingWriter::default();

        write_frame(&mut writer, &payload).await.unwrap();

        assert_eq!(writer.write_lengths, [4 + expected_payload.len()]);
        assert_eq!(writer.flush_calls, 1);
        let decoded: String = read_frame(&mut writer.buf.as_slice()).await.unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn bus_endpoint_appends_bus_suffix() {
        let base = name_in_namespace("S-1-5-21-1000", None);
        assert_eq!(
            bus_endpoint(&base),
            format!("{}S-1-5-21-1000-bus", af_contract::identity::PIPE_PREFIX)
        );
        let scoped = name_in_namespace("S-1-5-21-1000", Some("rt-42"));
        assert_eq!(
            scoped,
            format!("{}S-1-5-21-1000-rt-42", af_contract::identity::PIPE_PREFIX)
        );
        assert_eq!(
            bus_endpoint(&scoped),
            format!(
                "{}S-1-5-21-1000-rt-42-bus",
                af_contract::identity::PIPE_PREFIX
            )
        );
        assert_eq!(name_in_namespace("S-1-5-21-1000", Some(r"bad\ns")), base);
    }
}
