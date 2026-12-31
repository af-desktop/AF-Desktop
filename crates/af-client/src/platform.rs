use std::{
    collections::BTreeSet,
    io,
    time::{Duration, Instant},
};

use af_contract::{
    Command, ErrorCode, Failure, MAX_MEDIA_EVENTS, PROTOCOL_VERSION, Problem, Reply, Request,
    Response, Schema, Subscription, bus,
    media::{Cursor, Event},
};
use af_wire::{bus_endpoint, connect, events_endpoint, name, read_frame, security, write_frame};
use tokio::net::windows::named_pipe::NamedPipeClient;
use tokio::time::timeout;
use uuid::Uuid;

const IO_TIMEOUT: Duration = Duration::from_secs(3);
const ADMISSION_TIMEOUT: Duration = Duration::from_millis(200);
const WATCH_TIMEOUT: Duration = Duration::from_secs(8);

/// 长连接事件总线流，持有单个命名管道租约直至被丢弃。
pub struct BusStream {
    pipe: NamedPipeClient,
    request_id: Uuid,
}

impl BusStream {
    pub async fn next(&mut self) -> io::Result<Result<bus::Event, Failure>> {
        checked::<bus::Event>(read_frame(&mut self.pipe).await, self.request_id)
    }
}

pub async fn connect_bus_async(
    topics: BTreeSet<bus::Topic>,
    options: Option<bus::SubscriptionOptions>,
    after: Option<bus::Cursor>,
) -> io::Result<BusStream> {
    let sid = security::current_logon_sid()?;
    connect_bus_at(&name(&sid), &sid, topics, options, after).await
}

#[doc(hidden)]
pub async fn connect_bus_at(
    base: &str,
    sid: &str,
    topics: BTreeSet<bus::Topic>,
    options: Option<bus::SubscriptionOptions>,
    after: Option<bus::Cursor>,
) -> io::Result<BusStream> {
    if topics.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "At least one bus topic is required",
        ));
    }
    let id = Uuid::new_v4();
    let pipe = timeout(IO_TIMEOUT, async {
        let mut pipe = connect(&bus_endpoint(base)).await?;
        security::check_peer(&pipe, sid, true)?;
        write_frame(
            &mut pipe,
            &bus::Subscription {
                protocol_version: PROTOCOL_VERSION,
                protocol_schema: Schema::Schema1,
                request_id: id,
                topics,
                after,
                options,
            },
        )
        .await?;
        Ok::<_, io::Error>(pipe)
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Bus handshake timed out"))??;
    Ok(BusStream {
        pipe,
        request_id: id,
    })
}

pub async fn query_async(command: Command) -> io::Result<Result<Reply, Failure>> {
    let sid = security::current_logon_sid()?;
    request_at(&name(&sid), &sid, Request::new(Uuid::new_v4(), command)).await
}

#[doc(hidden)]
pub async fn request_at(
    path: &str,
    sid: &str,
    request: Request,
) -> io::Result<Result<Reply, Failure>> {
    let started = Instant::now();
    let id = request.request_id;
    let command = request.command.name();
    let result = timeout(IO_TIMEOUT, async {
        let mut pipe = match timeout(ADMISSION_TIMEOUT, connect(path)).await {
            Ok(result) => result?,
            Err(_) => {
                return Ok(Err(failure(
                    id,
                    ErrorCode::Unavailable,
                    "Runtime command queue is full",
                )));
            }
        };
        security::check_peer(&pipe, sid, true)?;
        write_frame(&mut pipe, &request).await?;
        checked(read_frame(&mut pipe).await, id)
    })
    .await
    .unwrap_or_else(|_| {
        Ok(Err(failure(
            id,
            ErrorCode::Timeout,
            "Runtime request timed out",
        )))
    });
    record(id, command, started, &result);
    result
}

pub async fn watch_media_async(
    after: Option<Cursor>,
    count: usize,
) -> io::Result<Result<Vec<Event>, Failure>> {
    let sid = security::current_logon_sid()?;
    watch_at(&name(&sid), &sid, after, count).await
}

#[doc(hidden)]
pub async fn watch_at(
    base: &str,
    sid: &str,
    after: Option<Cursor>,
    count: usize,
) -> io::Result<Result<Vec<Event>, Failure>> {
    if !(1..=MAX_MEDIA_EVENTS).contains(&count) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid media event count",
        ));
    }
    let started = Instant::now();
    let id = Uuid::new_v4();
    let result = timeout(WATCH_TIMEOUT, async {
        let mut pipe = connect(&events_endpoint(base)).await?;
        security::check_peer(&pipe, sid, true)?;
        write_frame(
            &mut pipe,
            &Subscription {
                protocol_version: PROTOCOL_VERSION,
                protocol_schema: Schema::Schema1,
                request_id: id,
                after,
            },
        )
        .await?;
        let mut events = Vec::with_capacity(count);
        while events.len() < count {
            let event = match checked::<Event>(read_frame(&mut pipe).await, id)? {
                Ok(event) => event,
                Err(error) => return Ok(Err(error)),
            };
            let unavailable = event.snapshot.is_none();
            events.push(event);
            if unavailable {
                break;
            }
        }
        Ok(Ok(events))
    })
    .await
    .unwrap_or_else(|_| {
        Ok(Err(failure(
            id,
            ErrorCode::Timeout,
            "Media subscription timed out",
        )))
    });
    record(id, "watch_media", started, &result);
    result
}

pub async fn watch_bus_async(
    topics: BTreeSet<bus::Topic>,
    after: Option<bus::Cursor>,
    count: usize,
    wait: Duration,
) -> io::Result<Result<Vec<bus::Event>, Failure>> {
    let sid = security::current_logon_sid()?;
    watch_bus_at(&name(&sid), &sid, topics, after, count, wait).await
}

#[doc(hidden)]
pub async fn watch_bus_at(
    base: &str,
    sid: &str,
    topics: BTreeSet<bus::Topic>,
    after: Option<bus::Cursor>,
    count: usize,
    wait: Duration,
) -> io::Result<Result<Vec<bus::Event>, Failure>> {
    if topics.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "At least one bus topic is required",
        ));
    }
    if !(1..=bus::MAX_BUS_EVENTS).contains(&count) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid bus event count",
        ));
    }
    if wait.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Bus subscription timeout must be positive",
        ));
    }
    let started = Instant::now();
    let id = Uuid::new_v4();
    let mut connected = false;
    let result = timeout(wait, async {
        let mut pipe = timeout(IO_TIMEOUT, async {
            let mut pipe = connect(&bus_endpoint(base)).await?;
            security::check_peer(&pipe, sid, true)?;
            write_frame(
                &mut pipe,
                &bus::Subscription {
                    protocol_version: PROTOCOL_VERSION,
                    protocol_schema: Schema::Schema1,
                    request_id: id,
                    topics,
                    after,
                    options: None,
                },
            )
            .await?;
            Ok::<_, io::Error>(pipe)
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Bus handshake timed out"))??;
        connected = true;
        let mut events = Vec::with_capacity(count);
        while events.len() < count {
            let event = match checked::<bus::Event>(read_frame(&mut pipe).await, id)? {
                Ok(event) => event,
                Err(error) => return Ok(Err(error)),
            };
            events.push(event);
        }
        Ok(Ok(events))
    })
    .await
    .unwrap_or_else(|_| {
        Ok(Err(failure(
            id,
            ErrorCode::Timeout,
            "Bus subscription timed out",
        )))
    });
    if connected
        && matches!(
            &result,
            Ok(Err(err)) if err.code() == ErrorCode::Timeout
        )
    {
        let id_str = id.to_string();
        tracing::info!(
            event = "AF-IPC-010",
            request_id = id_str.as_str(),
            command = "watch_bus",
            duration_ms = started.elapsed().as_millis() as u64,
            result = "idle"
        );
    } else {
        record(id, "watch_bus", started, &result);
    }
    result
}

fn checked<T>(response: io::Result<Response<T>>, id: Uuid) -> io::Result<Result<T, Failure>> {
    let response = match response {
        Ok(response) => response,
        Err(error) if error.kind() == io::ErrorKind::InvalidData => return Ok(Err(mismatch(id))),
        Err(error) => return Err(error),
    };
    if response.protocol_version != PROTOCOL_VERSION
        || response.protocol_schema != Schema::Schema1
        || response.request_id != Some(id)
        || response.result.as_ref().err().is_some_and(|error| {
            error.problem().request_id != Some(id) || error.problem().code.is_none()
        })
    {
        return Ok(Err(mismatch(id)));
    }
    Ok(response.result)
}

fn mismatch(id: Uuid) -> Failure {
    let mut error = Failure::Contract(Problem::new(
        ErrorCode::ResponseMismatch,
        af_contract::identity::RESPONSE_MISMATCH_MESSAGE,
    ));
    error.correlated(Some(id));
    error
}

#[cfg(test)]
#[test]
fn mismatched_reply_returns_the_original_diagnostic_id() {
    let id = Uuid::from_u128(5);
    let wrong_id = Response::new(Some(Uuid::from_u128(8)), Ok(Reply::Stopping));
    let malformed = io::Error::new(io::ErrorKind::InvalidData, "Old response");
    for response in [Ok(wrong_id), Err(malformed)] {
        let error = checked(response, id).unwrap().unwrap_err();
        assert_eq!(error.code(), ErrorCode::ResponseMismatch);
        assert_eq!(error.problem().request_id, Some(id));
    }
}

#[cfg(test)]
#[test]
fn watch_bus_rejects_invalid_inputs_before_connecting() {
    let rt = crate::runtime().unwrap();
    let timer_only = BTreeSet::from([bus::Topic::Timer]);
    let wait = Duration::from_secs(1);

    for (topics, count, timeout) in [
        (BTreeSet::new(), 1, wait),
        (timer_only.clone(), 0, wait),
        (timer_only.clone(), bus::MAX_BUS_EVENTS + 1, wait),
        (timer_only, 1, Duration::ZERO),
    ] {
        let error = rt
            .block_on(watch_bus_at(
                r"\\.\pipe\af-invalid-test",
                "S-1-5-21-1000",
                topics,
                None,
                count,
                timeout,
            ))
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}

fn failure(id: Uuid, code: ErrorCode, message: &'static str) -> Failure {
    let mut failure = Failure::Unavailable(Problem::new(code, message));
    failure.correlated(Some(id));
    failure
}

fn record<T>(
    id: Uuid,
    command: &'static str,
    started: Instant,
    result: &io::Result<Result<T, Failure>>,
) {
    let id = id.to_string();
    let duration_ms = started.elapsed().as_millis() as u64;
    let error_code = match result {
        Ok(Ok(_)) => None,
        Ok(Err(failure)) => Some(failure.code()),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            Some(ErrorCode::ResponseMismatch)
        }
        Err(_) => Some(ErrorCode::Unavailable),
    };
    if let Some(code) = error_code {
        tracing::warn!(
            event = "AF-IPC-010",
            request_id = id.as_str(),
            command,
            duration_ms,
            result = "failed",
            error_code = code.as_str()
        );
    } else {
        tracing::info!(
            event = "AF-IPC-010",
            request_id = id.as_str(),
            command,
            duration_ms,
            result = "ok"
        );
    }
}
