//! 本机 NONS 开放 API 播放队列伴侣客户端与 SMTC 会话降级适配。

use std::time::Duration;

use crate::http::{Client, RedirectPolicy, Response, StatusCode};
use af_contract::media::MediaSnapshot;
use af_contract::queue::{QueueCapabilities, QueueCommand, QueueSnapshot, QueueSource, QueueTrack};
use af_contract::{ErrorCode, Failure, Problem};
use serde::{Deserialize, Serialize};

const DEFAULT_BASE_URL: &str = "http://127.0.0.1:46321";
const CONNECT_TIMEOUT: Duration = Duration::from_millis(300);
const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
const MAX_QUEUE_ITEMS: usize = 256;
const NONS_PLAYER_NAME: &str = "Nons";

#[derive(Clone)]
pub(crate) struct CompanionService {
    client: Option<Client>,
    base_url: String,
}

impl Default for CompanionService {
    fn default() -> Self {
        Self::new()
    }
}

impl CompanionService {
    pub(crate) fn new() -> Self {
        Self {
            client: build_client(),
            base_url: DEFAULT_BASE_URL.to_owned(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_base_url(base_url: String) -> Self {
        Self {
            client: build_client(),
            base_url: base_url.trim_end_matches('/').to_owned(),
        }
    }

    pub(crate) async fn inspect(&self, smtc_fallback: Option<&MediaSnapshot>) -> QueueSnapshot {
        if let Some(snapshot) = self.inspect_nons().await {
            return snapshot;
        }
        smtc_fallback
            .and_then(smtc_fallback_snapshot)
            .unwrap_or_default()
    }

    pub(crate) async fn control(&self, command: QueueCommand) -> Result<QueueSnapshot, Failure> {
        let payload = match &command {
            QueueCommand::Jump {
                queue_revision,
                track_id,
            } => NonsCommandPayload::Jump {
                queue_revision: *queue_revision,
                track_id: track_id.as_str(),
            },
            QueueCommand::SetShuffle {
                queue_revision,
                shuffle,
            } => NonsCommandPayload::SetShuffle {
                queue_revision: *queue_revision,
                shuffle: *shuffle,
            },
        };
        let encoded = serde_json::to_vec(&payload).map_err(|_| {
            Failure::Contract(Problem::new(
                ErrorCode::InvalidRequest,
                "Failed to serialize queue command",
            ))
        })?;

        let client = self.client.as_ref().ok_or_else(|| {
            Failure::Unavailable(Problem::new(
                ErrorCode::Unavailable,
                "Companion HTTP client is unavailable",
            ))
        })?;
        let url = format!("{}/v1/player/commands", self.base_url);
        let response = client
            .post(url)
            .header("Content-Type", "application/json")
            .body(encoded)
            .send()
            .await
            .map_err(|_| {
                Failure::Unavailable(Problem::new(
                    ErrorCode::Unavailable,
                    "Nons companion service is unavailable",
                ))
            })?;

        let status = response.status();
        if status.is_success() {
            drop(response);
            return self.inspect_nons().await.ok_or_else(|| {
                Failure::Unavailable(Problem::new(
                    ErrorCode::Unavailable,
                    "Nons companion snapshot refresh failed after command",
                ))
            });
        }

        let bytes = read_response_bytes(response, MAX_BODY_BYTES)
            .await
            .unwrap_or_default();

        let error_body = serde_json::from_slice::<NonsErrorBody>(&bytes).unwrap_or_default();
        let detail = error_body.detail();

        if status == StatusCode::CONFLICT || error_body.is_stale_queue() {
            return Err(Failure::Rejected(Problem::new(
                ErrorCode::Rejected,
                detail.unwrap_or("Queue revision is stale"),
            )));
        }

        if status == StatusCode::BAD_REQUEST || status == StatusCode::NOT_FOUND {
            return Err(Failure::Contract(Problem::new(
                ErrorCode::InvalidRequest,
                detail.unwrap_or("Invalid queue command"),
            )));
        }

        Err(Failure::Unavailable(Problem::new(
            ErrorCode::Unavailable,
            detail.unwrap_or("Nons companion command failed"),
        )))
    }

    async fn inspect_nons(&self) -> Option<QueueSnapshot> {
        let health: NonsHealth = self.get_json("/v1/health").await?;
        if !health.is_healthy() {
            return None;
        }
        let player: NonsPlayer = self.get_json("/v1/player").await?;
        let queue: NonsQueue = self.get_json("/v1/queue").await?;

        let items: Vec<QueueTrack> = queue
            .items
            .into_iter()
            .take(MAX_QUEUE_ITEMS)
            .map(Into::into)
            .collect();
        let shuffle_order: Vec<usize> = queue
            .shuffle_order
            .into_iter()
            .filter(|&index| index < items.len())
            .take(MAX_QUEUE_ITEMS)
            .collect();
        let current_index = queue
            .current_index
            .or(player.current_index)
            .filter(|&index| index < items.len());
        let revision = if player.revision != 0 {
            player.revision
        } else {
            queue.revision.unwrap_or(player.revision)
        };
        let queue_revision = if queue.queue_revision != 0 {
            queue.queue_revision
        } else {
            player.queue_revision.unwrap_or(queue.queue_revision)
        };
        let shuffle = queue.shuffle.or(player.shuffle).unwrap_or(false);

        Some(QueueSnapshot {
            source: QueueSource::Nons,
            connected: true,
            player_name: NONS_PLAYER_NAME.to_owned(),
            revision,
            queue_revision,
            current_index,
            shuffle,
            items,
            shuffle_order,
            capabilities: QueueCapabilities {
                can_jump: true,
                can_shuffle: true,
            },
        })
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Option<T> {
        let client = self.client.as_ref()?;
        let url = format!("{}{path}", self.base_url);
        let response = client.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let bytes = read_response_bytes(response, MAX_BODY_BYTES).await?;
        serde_json::from_slice(&bytes).ok()
    }
}

fn build_client() -> Option<Client> {
    Client::builder()
        .no_proxy()
        .redirect(RedirectPolicy::none())
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .ok()
}

async fn read_response_bytes(mut response: Response, limit: usize) -> Option<Vec<u8>> {
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > limit.saturating_sub(body.len()) {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

fn smtc_fallback_snapshot(snapshot: &MediaSnapshot) -> Option<QueueSnapshot> {
    if snapshot.sessions.is_empty() {
        return None;
    }

    let current_index = snapshot.selection.key.as_deref().and_then(|selected_key| {
        snapshot
            .sessions
            .iter()
            .position(|session| session.key == selected_key)
    });
    let player_name = current_index
        .and_then(|index| snapshot.sessions.get(index))
        .map(|session| session.source_id.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or("SMTC")
        .to_owned();

    let items = snapshot
        .sessions
        .iter()
        .map(|session| {
            let track = session.track.as_ref();
            let title = track
                .map(|item| item.title.trim())
                .filter(|title| !title.is_empty())
                .unwrap_or(session.source_id.as_str())
                .to_owned();
            let artists = track
                .map(|item| item.artist.trim())
                .filter(|artist| !artist.is_empty())
                .map(|artist| vec![artist.to_owned()])
                .unwrap_or_default();
            let album = track.map(|item| item.album.clone()).unwrap_or_default();
            let duration_ms = session
                .timeline
                .and_then(|timeline| timeline.end_ms.checked_sub(timeline.start_ms))
                .map(|duration| duration.max(0))
                .unwrap_or(0);
            QueueTrack {
                track_id: session.key.clone(),
                title,
                artists,
                album,
                duration_ms,
                source: session.source_id.clone(),
                cover_url: None,
            }
        })
        .collect();

    Some(QueueSnapshot {
        source: QueueSource::SmtcSessions,
        connected: true,
        player_name,
        revision: i64::try_from(snapshot.sequence).unwrap_or(i64::MAX),
        queue_revision: 0,
        current_index,
        shuffle: false,
        items,
        shuffle_order: Vec::new(),
        capabilities: QueueCapabilities::default(),
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct NonsHealth {
    ok: Option<bool>,
    status: Option<String>,
}

impl NonsHealth {
    fn is_healthy(&self) -> bool {
        if self.ok == Some(false) {
            return false;
        }
        let status_healthy = match self.status.as_deref() {
            Some(status) => {
                let normalized = status.trim();
                if normalized.eq_ignore_ascii_case("ok")
                    || normalized.eq_ignore_ascii_case("healthy")
                    || normalized.eq_ignore_ascii_case("ready")
                {
                    true
                } else {
                    return false;
                }
            }
            None => false,
        };
        self.ok == Some(true) || status_healthy
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct NonsTrack {
    #[serde(alias = "id")]
    track_id: String,
    title: String,
    artists: Vec<String>,
    album: String,
    duration_ms: i64,
    source: String,
    cover_url: Option<String>,
}

impl From<NonsTrack> for QueueTrack {
    fn from(track: NonsTrack) -> Self {
        Self {
            track_id: track.track_id,
            title: track.title,
            artists: track.artists,
            album: track.album,
            duration_ms: track.duration_ms,
            source: track.source,
            cover_url: track.cover_url,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NonsPlayer {
    revision: i64,
    #[serde(default)]
    queue_revision: Option<i64>,
    #[serde(default)]
    current_index: Option<usize>,
    #[serde(default)]
    shuffle: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NonsQueue {
    #[serde(default)]
    revision: Option<i64>,
    queue_revision: i64,
    #[serde(default)]
    current_index: Option<usize>,
    #[serde(default)]
    shuffle: Option<bool>,
    items: Vec<NonsTrack>,
    #[serde(default)]
    shuffle_order: Vec<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct NonsErrorBody {
    code: Option<String>,
    error: Option<String>,
    message: Option<String>,
}

impl NonsErrorBody {
    fn is_stale_queue(&self) -> bool {
        self.code
            .as_deref()
            .is_some_and(|code| code.eq_ignore_ascii_case("stale_queue"))
            || self
                .error
                .as_deref()
                .is_some_and(|code| code.eq_ignore_ascii_case("stale_queue"))
    }

    fn detail(&self) -> Option<&str> {
        self.message
            .as_deref()
            .map(str::trim)
            .filter(|message| !message.is_empty())
    }
}

#[derive(Serialize)]
#[serde(tag = "action")]
enum NonsCommandPayload<'a> {
    #[serde(rename = "jump", rename_all = "camelCase")]
    Jump {
        queue_revision: i64,
        track_id: &'a str,
    },
    #[serde(rename = "shuffle", rename_all = "camelCase")]
    SetShuffle { queue_revision: i64, shuffle: bool },
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use af_contract::media::{MediaSession, Playback, Timeline, Track};
    use serde_json::Value;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    struct MockRequest {
        method: String,
        path: String,
        body: Vec<u8>,
    }

    struct MockResponse {
        status: u16,
        reason: &'static str,
        location: Option<String>,
        body: String,
    }

    impl MockResponse {
        fn ok(body: impl Into<String>) -> Self {
            Self {
                status: 200,
                reason: "OK",
                location: None,
                body: body.into(),
            }
        }

        fn error(status: u16, reason: &'static str, body: impl Into<String>) -> Self {
            Self {
                status,
                reason,
                location: None,
                body: body.into(),
            }
        }

        fn redirect(status: u16, reason: &'static str, location: impl Into<String>) -> Self {
            Self {
                status,
                reason,
                location: Some(location.into()),
                body: String::new(),
            }
        }
    }

    async fn spawn_mock_server<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
    where
        F: Fn(MockRequest) -> MockResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let header_end = loop {
                        let Ok(read) = stream.read(&mut chunk).await else {
                            return;
                        };
                        if read == 0 {
                            return;
                        }
                        raw.extend_from_slice(&chunk[..read]);
                        if let Some(pos) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]);
                    let mut lines = head.lines();
                    let first_line = lines.next().unwrap_or_default();
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or_default().to_owned();
                    let path = parts.next().unwrap_or_default().to_owned();
                    let content_length = lines
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    while raw.len() < header_end + content_length {
                        let Ok(read) = stream.read(&mut chunk).await else {
                            return;
                        };
                        if read == 0 {
                            break;
                        }
                        raw.extend_from_slice(&chunk[..read]);
                    }
                    let body = raw[header_end..raw.len().min(header_end + content_length)].to_vec();
                    let response = handler(MockRequest { method, path, body });
                    let location_header = response
                        .location
                        .as_deref()
                        .map(|loc| format!("Location: {loc}\r\n"))
                        .unwrap_or_default();
                    let reply = format!(
                        "HTTP/1.1 {} {}\r\n{}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        response.status,
                        response.reason,
                        location_header,
                        response.body.len(),
                        response.body
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), task)
    }

    fn sample_smtc_snapshot() -> MediaSnapshot {
        MediaSnapshot {
            sequence: 19,
            selection: af_media::Selection {
                key: Some("smtc:2".into()),
                manual: false,
                recovering: false,
            },
            sessions: vec![
                MediaSession {
                    key: "smtc:1".into(),
                    source_id: "spotify".into(),
                    generation: 1,
                    playback: Playback::Paused,
                    track: Some(Track {
                        title: "Track A".into(),
                        artist: "Artist A".into(),
                        album: "Album A".into(),
                        artwork_available: false,
                        is_video: false,
                        source_track_id: None,
                        netease_metadata_origin: None,
                    }),
                    timeline: Some(Timeline {
                        start_ms: 0,
                        end_ms: 180_000,
                        position_ms: 10_000,
                        updated_at_unix_ms: None,
                    }),
                    commands: Vec::new(),
                },
                MediaSession {
                    key: "smtc:2".into(),
                    source_id: "cloudmusic".into(),
                    generation: 2,
                    playback: Playback::Playing,
                    track: Some(Track {
                        title: "Track B".into(),
                        artist: "Artist B".into(),
                        album: "Album B".into(),
                        artwork_available: true,
                        is_video: false,
                        source_track_id: None,
                        netease_metadata_origin: None,
                    }),
                    timeline: Some(Timeline {
                        start_ms: 1_000,
                        end_ms: 241_000,
                        position_ms: 50_000,
                        updated_at_unix_ms: None,
                    }),
                    commands: Vec::new(),
                },
            ],
            netease: None,
            kugou: None,
        }
    }

    #[tokio::test]
    async fn nons_online_reads_full_queue_snapshot() {
        let (base_url, server) =
            spawn_mock_server(|req| match (req.method.as_str(), req.path.as_str()) {
                ("GET", "/v1/health") => MockResponse::ok(r#"{"ok":true,"status":"ok"}"#),
                ("GET", "/v1/player") => MockResponse::ok(r#"{"revision":12,"shuffle":true}"#),
                ("GET", "/v1/queue") => MockResponse::ok(
                    r#"{
                    "queueRevision": 5,
                    "currentIndex": 1,
                    "shuffle": true,
                    "shuffleOrder": [1, 0],
                    "items": [
                        {
                            "trackId": "t-1",
                            "title": "First",
                            "artists": ["A", "B"],
                            "album": "Alb 1",
                            "durationMs": 200000,
                            "source": "netease",
                            "coverUrl": "https://example.invalid/1.jpg"
                        },
                        {
                            "trackId": "t-2",
                            "title": "Second",
                            "artists": ["C"],
                            "album": "Alb 2",
                            "durationMs": 185000,
                            "source": "local"
                        }
                    ]
                }"#,
                ),
                _ => MockResponse::error(404, "Not Found", r#"{"code":"not_found"}"#),
            })
            .await;

        let service = CompanionService::with_base_url(base_url);
        let snapshot = service.inspect(Some(&sample_smtc_snapshot())).await;

        assert_eq!(snapshot.source, QueueSource::Nons);
        assert!(snapshot.connected);
        assert_eq!(snapshot.player_name, "Nons");
        assert_eq!(snapshot.revision, 12);
        assert_eq!(snapshot.queue_revision, 5);
        assert_eq!(snapshot.current_index, Some(1));
        assert!(snapshot.shuffle);
        assert_eq!(snapshot.shuffle_order, vec![1, 0]);
        assert_eq!(
            snapshot.capabilities,
            QueueCapabilities {
                can_jump: true,
                can_shuffle: true,
            }
        );
        assert_eq!(snapshot.items.len(), 2);
        assert_eq!(snapshot.items[0].track_id, "t-1");
        assert_eq!(
            snapshot.items[0].cover_url.as_deref(),
            Some("https://example.invalid/1.jpg")
        );
        assert_eq!(snapshot.items[1].cover_url, None);

        server.abort();
    }

    #[tokio::test]
    async fn control_sends_jump_and_shuffle_json_and_reads_back_snapshot() {
        #[derive(Default)]
        struct State {
            commands: Vec<Value>,
            current_index: usize,
            shuffle: bool,
            queue_revision: i64,
        }

        let state = Arc::new(Mutex::new(State {
            commands: Vec::new(),
            current_index: 0,
            shuffle: false,
            queue_revision: 5,
        }));
        let server_state = Arc::clone(&state);

        let (base_url, server) = spawn_mock_server(move |req| {
            match (req.method.as_str(), req.path.as_str()) {
                ("POST", "/v1/player/commands") => {
                    let body: Value = serde_json::from_slice(&req.body).unwrap();
                    let mut guard = server_state.lock().unwrap();
                    guard.commands.push(body.clone());
                    match body["action"].as_str() {
                        Some("jump") => {
                            guard.current_index = 1;
                            guard.queue_revision += 1;
                        }
                        Some("shuffle") => {
                            guard.shuffle = body["shuffle"].as_bool().unwrap();
                            guard.queue_revision += 1;
                        }
                        _ => {}
                    }
                    MockResponse::ok(r#"{"ok":true}"#)
                }
                ("GET", "/v1/health") => MockResponse::ok(r#"{"ok":true}"#),
                ("GET", "/v1/player") => {
                    let guard = server_state.lock().unwrap();
                    MockResponse::ok(format!(
                        r#"{{"revision":20,"shuffle":{}}}"#,
                        guard.shuffle
                    ))
                }
                ("GET", "/v1/queue") => {
                    let guard = server_state.lock().unwrap();
                    MockResponse::ok(format!(
                        r#"{{
                            "queueRevision": {},
                            "currentIndex": {},
                            "shuffle": {},
                            "shuffleOrder": [1, 0],
                            "items": [
                                {{"trackId":"t-1","title":"One","artists":[],"album":"","durationMs":1000,"source":"local"}},
                                {{"trackId":"t-2","title":"Two","artists":[],"album":"","durationMs":2000,"source":"local"}}
                            ]
                        }}"#,
                        guard.queue_revision, guard.current_index, guard.shuffle
                    ))
                }
                _ => MockResponse::error(404, "Not Found", "{}"),
            }
        })
        .await;

        let service = CompanionService::with_base_url(base_url);

        let after_jump = service
            .control(QueueCommand::Jump {
                queue_revision: 5,
                track_id: "t-2".into(),
            })
            .await
            .unwrap();
        assert_eq!(after_jump.source, QueueSource::Nons);
        assert_eq!(after_jump.current_index, Some(1));
        assert_eq!(after_jump.queue_revision, 6);

        let after_shuffle = service
            .control(QueueCommand::SetShuffle {
                queue_revision: 6,
                shuffle: true,
            })
            .await
            .unwrap();
        assert!(after_shuffle.shuffle);
        assert_eq!(after_shuffle.queue_revision, 7);

        let sent = state.lock().unwrap().commands.clone();
        assert_eq!(sent.len(), 2);
        assert_eq!(
            sent[0],
            serde_json::json!({"action": "jump", "queueRevision": 5, "trackId": "t-2"})
        );
        assert_eq!(
            sent[1],
            serde_json::json!({"action": "shuffle", "queueRevision": 6, "shuffle": true})
        );

        server.abort();
    }

    #[tokio::test]
    async fn conflict_and_stale_queue_map_to_rejected_and_client_errors_to_contract() {
        let (base_url, server) = spawn_mock_server(|req| {
            let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
            match body["trackId"].as_str() {
                Some("conflict") => MockResponse::error(
                    409,
                    "Conflict",
                    r#"{"code":"stale_queue","message":"Queue changed"}"#,
                ),
                Some("stale-body") => MockResponse::error(
                    400,
                    "Bad Request",
                    r#"{"error":"stale_queue","message":"Outdated revision"}"#,
                ),
                Some("missing") => MockResponse::error(
                    404,
                    "Not Found",
                    r#"{"code":"track_not_found","message":"Track missing"}"#,
                ),
                _ => MockResponse::error(503, "Service Unavailable", r#"{"message":"Busy"}"#),
            }
        })
        .await;

        let service = CompanionService::with_base_url(base_url);

        let conflict = service
            .control(QueueCommand::Jump {
                queue_revision: 1,
                track_id: "conflict".into(),
            })
            .await
            .unwrap_err();
        assert!(matches!(conflict, Failure::Rejected(_)));
        assert_eq!(conflict.problem().message, "Queue changed");

        let stale_body = service
            .control(QueueCommand::Jump {
                queue_revision: 1,
                track_id: "stale-body".into(),
            })
            .await
            .unwrap_err();
        assert!(matches!(stale_body, Failure::Rejected(_)));

        let not_found = service
            .control(QueueCommand::Jump {
                queue_revision: 1,
                track_id: "missing".into(),
            })
            .await
            .unwrap_err();
        assert!(matches!(not_found, Failure::Contract(_)));
        assert_eq!(not_found.code(), ErrorCode::InvalidRequest);

        let server_busy = service
            .control(QueueCommand::Jump {
                queue_revision: 1,
                track_id: "other".into(),
            })
            .await
            .unwrap_err();
        assert!(matches!(server_busy, Failure::Unavailable(_)));

        server.abort();
    }

    #[tokio::test]
    async fn nons_offline_degrades_to_smtc_sessions_or_default() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unused_addr = listener.local_addr().unwrap();
        drop(listener);

        let service = CompanionService::with_base_url(format!("http://{unused_addr}"));
        let smtc = sample_smtc_snapshot();

        let degraded = service.inspect(Some(&smtc)).await;
        assert_eq!(degraded.source, QueueSource::SmtcSessions);
        assert!(degraded.connected);
        assert_eq!(degraded.player_name, "cloudmusic");
        assert_eq!(degraded.current_index, Some(1));
        assert_eq!(degraded.capabilities, QueueCapabilities::default());
        assert_eq!(degraded.items.len(), 2);
        assert_eq!(degraded.items[0].track_id, "smtc:1");
        assert_eq!(degraded.items[0].title, "Track A");
        assert_eq!(degraded.items[0].artists, vec!["Artist A"]);
        assert_eq!(degraded.items[0].duration_ms, 180_000);
        assert_eq!(degraded.items[1].track_id, "smtc:2");
        assert_eq!(degraded.items[1].duration_ms, 240_000);

        let mut no_selection = smtc.clone();
        no_selection.selection.key = None;
        let degraded_unnamed = service.inspect(Some(&no_selection)).await;
        assert_eq!(degraded_unnamed.source, QueueSource::SmtcSessions);
        assert_eq!(degraded_unnamed.player_name, "SMTC");
        assert_eq!(degraded_unnamed.current_index, None);

        let mut empty_smtc = smtc;
        empty_smtc.sessions.clear();
        assert_eq!(
            service.inspect(Some(&empty_smtc)).await,
            QueueSnapshot::default()
        );
        assert_eq!(service.inspect(None).await, QueueSnapshot::default());

        let control_err = service
            .control(QueueCommand::SetShuffle {
                queue_revision: 1,
                shuffle: true,
            })
            .await
            .unwrap_err();
        assert!(matches!(control_err, Failure::Unavailable(_)));
    }

    #[tokio::test]
    async fn redirects_are_not_followed_and_post_refresh_failure_returns_error() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let target_hit = Arc::new(AtomicBool::new(false));
        let target_hit_srv = Arc::clone(&target_hit);
        let (target_url, target_srv) = spawn_mock_server(move |_| {
            target_hit_srv.store(true, Ordering::SeqCst);
            MockResponse::ok(r#"{"ok":true,"status":"ok"}"#)
        })
        .await;

        let target_health = format!("{target_url}/v1/health");
        let (redir_url, redir_srv) = spawn_mock_server(move |_| {
            MockResponse::redirect(307, "Temporary Redirect", target_health.clone())
        })
        .await;

        let service = CompanionService::with_base_url(redir_url);
        assert_eq!(service.inspect(None).await, QueueSnapshot::default());
        let err = service
            .control(QueueCommand::SetShuffle {
                queue_revision: 1,
                shuffle: true,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, Failure::Unavailable(_)));
        assert!(
            !target_hit.load(Ordering::SeqCst),
            "redirect target must never be requested"
        );
        redir_srv.abort();
        target_srv.abort();

        let (partial_url, partial_srv) =
            spawn_mock_server(|req| match (req.method.as_str(), req.path.as_str()) {
                ("POST", "/v1/player/commands") => MockResponse::ok(r#"{"ok":true}"#),
                ("GET", "/v1/health") => MockResponse::ok(r#"{"ok":true,"status":"ok"}"#),
                ("GET", "/v1/player") => MockResponse::ok(r#"{"revision":1}"#),
                _ => MockResponse::error(503, "Service Unavailable", "{}"),
            })
            .await;
        let partial = CompanionService::with_base_url(partial_url);
        let err = partial
            .control(QueueCommand::SetShuffle {
                queue_revision: 1,
                shuffle: true,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, Failure::Unavailable(_)));
        partial_srv.abort();
    }

    #[test]
    fn nons_payloads_reject_empty_objects_and_require_explicit_health() {
        let is_healthy = |json| {
            serde_json::from_str::<NonsHealth>(json)
                .unwrap()
                .is_healthy()
        };

        assert!(!is_healthy("{}"));
        assert!(!is_healthy(r#"{"ok":false,"status":"ok"}"#));
        assert!(!is_healthy(r#"{"ok":true,"status":"degraded"}"#));
        assert!(!is_healthy(r#"{"ok":true,"status":"   "}"#));
        assert!(!is_healthy(r#"{"status":""}"#));
        assert!(is_healthy(r#"{"ok":true}"#));
        assert!(is_healthy(r#"{"status":" Ready "}"#));
        assert!(is_healthy(r#"{"ok":true,"status":"healthy"}"#));

        assert!(serde_json::from_str::<NonsPlayer>("{}").is_err());
        let player: NonsPlayer = serde_json::from_str(r#"{"revision":7}"#).unwrap();
        assert_eq!(player.revision, 7);
        assert_eq!(player.queue_revision, None);
        assert_eq!(player.current_index, None);
        assert_eq!(player.shuffle, None);

        assert!(serde_json::from_str::<NonsQueue>("{}").is_err());
        assert!(serde_json::from_str::<NonsQueue>(r#"{"queueRevision":3}"#).is_err());
        assert!(serde_json::from_str::<NonsQueue>(r#"{"items":[]}"#).is_err());
        let queue: NonsQueue = serde_json::from_str(r#"{"queueRevision":3,"items":[]}"#).unwrap();
        assert_eq!(queue.queue_revision, 3);
        assert!(queue.items.is_empty());
        assert_eq!(queue.revision, None);
        assert_eq!(queue.current_index, None);
        assert_eq!(queue.shuffle, None);
        assert!(queue.shuffle_order.is_empty());
    }
}
