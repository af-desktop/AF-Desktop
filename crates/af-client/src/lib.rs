//! 前端查询和媒体订阅。写请求发送后不自动重试。
#![forbid(unsafe_code)]

use std::{collections::BTreeSet, io, time::Duration};

use af_contract::{
    Command, Failure, Reply, bus,
    media::{Cursor, Event},
};

#[cfg(windows)]
mod platform;
#[cfg(windows)]
pub use platform::{
    BusStream, connect_bus_async, connect_bus_at, query_async, request_at, watch_at,
    watch_bus_async, watch_bus_at, watch_media_async,
};

pub fn query(command: Command) -> io::Result<Result<Reply, Failure>> {
    #[cfg(windows)]
    {
        runtime()?.block_on(query_async(command))
    }
    #[cfg(not(windows))]
    {
        let _ = command;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows is required",
        ))
    }
}

pub fn watch_media(after: Option<Cursor>, count: usize) -> io::Result<Result<Vec<Event>, Failure>> {
    #[cfg(windows)]
    {
        runtime()?.block_on(watch_media_async(after, count))
    }
    #[cfg(not(windows))]
    {
        let _ = (after, count);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows is required",
        ))
    }
}

pub fn watch_bus(
    topics: BTreeSet<bus::Topic>,
    after: Option<bus::Cursor>,
    count: usize,
    timeout: Duration,
) -> io::Result<Result<Vec<bus::Event>, Failure>> {
    #[cfg(windows)]
    {
        runtime()?.block_on(watch_bus_async(topics, after, count, timeout))
    }
    #[cfg(not(windows))]
    {
        let _ = (topics, after, count, timeout);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows is required",
        ))
    }
}

#[cfg(windows)]
fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}
