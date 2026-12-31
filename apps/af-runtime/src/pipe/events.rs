//! 媒体订阅使用独立只读管道，慢客户端只保留最新快照。

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use af_contract::{ErrorCode, Failure, Problem, Response};
use af_contract::{Subscription, decode_request};
use af_wire::{events_endpoint, next_listener, read_payload, security, write_frame};
use tokio::io::AsyncReadExt;
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::sync::{Notify, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{Instant, timeout};
use uuid::Uuid;

use super::{IO_TIMEOUT, RequestTrace};
use af_contract::media::{Cursor, Event, MediaSnapshot};

const MAX_SUBSCRIBERS: usize = 4;
const INSTANCES: usize = MAX_SUBSCRIBERS + 2;
const MAX_SNAPSHOT_AGE: Duration = Duration::from_millis(1_500);
const HEARTBEAT_REFRESH_AGE: Duration = Duration::from_millis(1_000);
const ERROR_NO_DATA_OS: i32 = 232;

fn same_content(left: &MediaSnapshot, right: &MediaSnapshot) -> bool {
    left.sequence == right.sequence
        && left.selection.key == right.selection.key
        && left.selection.manual == right.selection.manual
        && left.selection.recovering == right.selection.recovering
        && left.netease == right.netease
        && left.kugou == right.kugou
        && left.sessions.len() == right.sessions.len()
        && left.sessions.iter().zip(&right.sessions).all(|(a, b)| {
            a.key == b.key
                && a.source_id == b.source_id
                && a.generation == b.generation
                && a.playback == b.playback
                && a.track == b.track
                && a.timeline == b.timeline
                && a.commands == b.commands
        })
}

#[derive(Clone)]
struct Publication {
    sequence: u64,
    snapshot: Option<Arc<MediaSnapshot>>,
    sampled_at: Instant,
}

#[derive(Clone)]
pub(super) struct Hub {
    current: watch::Sender<Option<Publication>>,
    demand: Arc<Notify>,
    sequence: Arc<AtomicU64>,
}

impl Hub {
    pub fn publish(&self, snapshot: Option<MediaSnapshot>) {
        self.current.send_if_modified(|current| {
            let now = Instant::now();
            if let Some(old) = current.as_ref() {
                if snapshot.is_none() && old.snapshot.is_none() {
                    return false;
                }
                if let (Some(new_snap), Some(old_snap)) = (&snapshot, old.snapshot.as_deref())
                    && same_content(new_snap, old_snap)
                    && now.saturating_duration_since(old.sampled_at) < HEARTBEAT_REFRESH_AGE
                {
                    return false;
                }
            }
            let sequence = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
            *current = Some(Publication {
                sequence,
                snapshot: snapshot.map(Arc::new),
                sampled_at: now,
            });
            true
        });
    }

    pub fn invalidate(&self) {
        self.sequence.fetch_add(1, Ordering::Relaxed);
        self.current.send_replace(None);
    }

    pub fn active(&self) -> bool {
        self.current.receiver_count() > 0
    }

    pub async fn demand(&self) {
        self.demand.notified().await;
    }
}

pub(super) struct Server(JoinHandle<io::Result<()>>);

impl Server {
    pub fn start(base: &str, sid: &str, instance_id: &str) -> io::Result<(Self, Hub)> {
        let endpoint = events_endpoint(base);
        let listener = security::create_bounded_server(&endpoint, sid, true, INSTANCES)?;
        let hub = Hub {
            current: watch::channel(None).0,
            demand: Arc::new(Notify::new()),
            sequence: Arc::new(AtomicU64::new(0)),
        };
        let job = tokio::spawn(serve(
            listener,
            endpoint,
            sid.to_owned(),
            instance_id.to_owned(),
            hub.clone(),
        ));
        Ok((Self(job), hub))
    }

    pub async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn serve(
    mut listener: NamedPipeServer,
    endpoint: String,
    sid: String,
    instance_id: String,
    hub: Hub,
) -> io::Result<()> {
    let mut clients = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            biased;
            _ = clients.join_next(), if !clients.is_empty() => continue,
            result = listener.connect() => result,
        };
        match accepted {
            Ok(()) => {}
            Err(error) if error.raw_os_error() == Some(ERROR_NO_DATA_OS) => {
                let _ = listener.disconnect();
                continue;
            }
            Err(error) => return Err(error),
        }
        let next = timeout(IO_TIMEOUT, next_listener(&endpoint, &sid, INSTANCES))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Media event pipe is busy"))??;
        let mut pipe = std::mem::replace(&mut listener, next);
        if clients.len() >= MAX_SUBSCRIBERS {
            let _ = timeout(Duration::from_millis(250), async {
                let pid = security::check_peer(&pipe, &sid, false)?;
                let mut trace = RequestTrace::new(instance_id.as_str(), pid, "watch_media");
                let (id, failure) = match read_subscription(&mut pipe).await? {
                    Ok((id, _)) => (
                        Some(id),
                        Failure::Unavailable("Media subscription limit reached".into()),
                    ),
                    Err(error) => error,
                };
                trace.id = id;
                trace.finish("rejected", Some(failure.code()));
                reject(&mut pipe, id, failure).await
            })
            .await;
            continue;
        }
        let sid = sid.clone();
        let instance_id = instance_id.clone();
        let hub = hub.clone();
        clients.spawn(async move { stream(pipe, &sid, &instance_id, &hub).await });
    }
}

async fn stream(
    mut pipe: NamedPipeServer,
    sid: &str,
    instance_id: &str,
    hub: &Hub,
) -> io::Result<()> {
    let pid = security::check_peer(&pipe, sid, false)?;
    let mut trace = RequestTrace::new(instance_id, pid, "watch_media");
    let (id, request) = match timeout(IO_TIMEOUT, read_subscription(&mut pipe)).await {
        Ok(Ok(Ok(request))) => request,
        Ok(Ok(Err((id, failure)))) => {
            trace.id = id;
            trace.finish("rejected", Some(failure.code()));
            return reject(&mut pipe, id, failure).await;
        }
        Ok(Err(error)) => return Err(error),
        Err(_) => return Ok(()),
    };
    trace.id = Some(id);
    if request
        .after
        .as_ref()
        .is_some_and(|cursor| cursor.instance_id.is_empty() || cursor.instance_id.len() > 64)
    {
        let failure = Failure::Contract(Problem::new(
            ErrorCode::InvalidRequest,
            "Invalid media cursor",
        ));
        trace.finish("rejected", Some(failure.code()));
        return reject(&mut pipe, Some(id), failure).await;
    }
    let mut cursor = request.after;
    let mut publications = hub.current.subscribe();
    hub.demand.notify_one();
    loop {
        let latest = publications.borrow_and_update().clone();
        if let Some(latest) =
            latest.filter(|latest| latest.sampled_at.elapsed() <= MAX_SNAPSHOT_AGE)
        {
            let reset = needs_reset(cursor.as_ref(), instance_id, latest.sequence);
            if reset
                || cursor
                    .as_ref()
                    .is_none_or(|cursor| cursor.sequence != latest.sequence)
            {
                let next = Cursor {
                    instance_id: instance_id.to_owned(),
                    sequence: latest.sequence,
                };
                let event = Event {
                    cursor: next.clone(),
                    reset,
                    snapshot: latest.snapshot.as_deref().cloned(),
                };
                send(&mut pipe, Some(id), Ok(event)).await?;
                cursor = Some(next);
            }
        }
        tokio::select! {
            biased;
            _ = pipe.read_u8() => { trace.finish("complete", None); return Ok(()); },
            changed = publications.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
        }
    }
}

fn needs_reset(cursor: Option<&Cursor>, instance_id: &str, sequence: u64) -> bool {
    cursor.is_none_or(|cursor| {
        cursor.instance_id != instance_id
            || cursor.sequence > sequence
            || sequence.saturating_sub(cursor.sequence) > 1
    })
}

async fn read_subscription(
    pipe: &mut NamedPipeServer,
) -> io::Result<Result<(Uuid, Subscription), (Option<Uuid>, Failure)>> {
    match read_payload(pipe).await {
        Ok(payload) => Ok(decode_request(&payload)),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(Err((
            None,
            Failure::Contract(Problem::new(
                ErrorCode::InvalidRequest,
                "Invalid subscription frame",
            )),
        ))),
        Err(error) => Err(error),
    }
}

async fn send(
    pipe: &mut NamedPipeServer,
    id: Option<Uuid>,
    result: Result<Event, Failure>,
) -> io::Result<()> {
    timeout(IO_TIMEOUT, write_frame(pipe, &Response::new(id, result)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Media subscriber did not read"))?
}

async fn reject(pipe: &mut NamedPipeServer, id: Option<Uuid>, error: Failure) -> io::Result<()> {
    send(pipe, id, Err(error)).await?;
    // 客户端读取错误帧后关闭连接。
    let _ = timeout(Duration::from_millis(200), pipe.read_u8()).await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires Windows named pipes and a logged-on user token"]
async fn media_stream_recovers_gap_and_releases_subscriber() {
    use af_client::watch_at;
    use af_contract::{PROTOCOL_VERSION, Schema};
    use af_wire::connect;
    use windows::Win32::System::Com::CoCreateGuid;
    let sid = security::current_logon_sid().unwrap();
    // SAFETY: GUID 由 Win32 按值返回，只用于隔离测试端点。
    let base = format!("{}-test-{:?}", super::name(&sid), unsafe {
        CoCreateGuid().unwrap()
    });
    let (server, hub) = Server::start(&base, &sid, "current").unwrap();
    for sequence in 1..=3 {
        hub.publish(Some(MediaSnapshot {
            sequence,
            selection: af_media::Directory::default().selection(),
            sessions: Vec::new(),
            netease: None,
            kugou: None,
        }));
    }
    for (instance_id, sequence, reset) in [
        ("current", 1, true),
        ("old", 2, true),
        ("current", 2, false),
    ] {
        let cursor = Cursor {
            instance_id: instance_id.into(),
            sequence,
        };
        let events = watch_at(&base, &sid, Some(cursor), 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(events[0].cursor.instance_id, "current");
        assert_eq!(events[0].cursor.sequence, 3);
        assert_eq!(events[0].reset, reset);
        assert_eq!(events[0].snapshot.as_ref().unwrap().sequence, 3);
    }
    timeout(IO_TIMEOUT, async {
        while hub.active() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut streams = Vec::new();
    for _ in 0..MAX_SUBSCRIBERS {
        let mut pipe = connect(&events_endpoint(&base)).await.unwrap();
        write_frame(
            &mut pipe,
            &Subscription {
                protocol_version: PROTOCOL_VERSION,
                protocol_schema: Schema::Schema1,
                request_id: Uuid::new_v4(),
                after: Some(Cursor {
                    instance_id: "current".into(),
                    sequence: 3,
                }),
            },
        )
        .await
        .unwrap();
        streams.push(pipe);
    }
    timeout(IO_TIMEOUT, async {
        while hub.current.receiver_count() < MAX_SUBSCRIBERS {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        watch_at(&base, &sid, None, 1).await.unwrap(),
        Err(Failure::Unavailable(_))
    ));
    drop(streams);
    server.stop().await;
}
