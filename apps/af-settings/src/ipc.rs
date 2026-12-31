//! 共享 Tokio 运行时、并发首屏快照与持久化命名管道事件总线订阅。

use std::{
    collections::BTreeSet, future::poll_fn, io, pin::pin, sync::OnceLock, task::Poll, thread,
};

use af_client::{BusStream, connect_bus_async, query_async};
use af_contract::{Command, Failure, Reply, bus};
use tokio::{runtime::Handle, sync::watch};

fn shared_runtime() -> &'static Handle {
    static HANDLE: OnceLock<Handle> = OnceLock::new();
    HANDLE.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let _ = thread::Builder::new()
            .name("af-settings-ipc".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("failed to build shared tokio runtime for af-settings");
                let _ = tx.send(rt.handle().clone());
                rt.block_on(std::future::pending::<()>());
            });
        rx.recv()
            .expect("failed to initialize shared tokio runtime handle")
    })
}

pub(crate) fn query_single(command: Command) -> io::Result<Result<Reply, Failure>> {
    shared_runtime().block_on(query_async(command))
}

pub(crate) struct SnapshotBundle {
    pub(crate) result: io::Result<Result<Reply, Failure>>,
    pub(crate) related: Vec<Reply>,
}

/// 获取设置快照；仅在 `include_related` 为真时并发拉取启动项、项目信息、媒体源与显示器列表。
pub(crate) fn fetch_snapshot(include_related: bool) -> SnapshotBundle {
    shared_runtime().block_on(async move {
        let result = query_async(Command::SettingsGet).await;
        let related =
            if include_related && matches!(&result, Ok(Ok(Reply::SettingsSnapshot { .. }))) {
                let rt = Handle::current();
                let startup = rt.spawn(query_async(Command::StartupGet));
                let home = rt.spawn(query_async(Command::HomeInspect { refresh: false }));
                let media = rt.spawn(query_async(Command::MediaList));
                let displays = rt.spawn(query_async(Command::DisplaysList));
                let layout_edit = rt.spawn(query_async(Command::LayoutEditGet));
                [
                    startup.await,
                    home.await,
                    media.await,
                    displays.await,
                    layout_edit.await,
                ]
                .into_iter()
                .filter_map(|item| match item {
                    Ok(Ok(Ok(reply))) => Some(reply),
                    _ => None,
                })
                .collect()
            } else {
                Vec::new()
            };
        SnapshotBundle { result, related }
    })
}

async fn race_cancel<T>(
    cancel_rx: &mut watch::Receiver<bool>,
    future: impl std::future::Future<Output = T>,
) -> Option<T> {
    if *cancel_rx.borrow() {
        return None;
    }
    let mut cancelled = pin!(cancel_rx.changed());
    let mut future = pin!(future);
    poll_fn(|cx| {
        if cancelled.as_mut().poll(cx).is_ready() {
            return Poll::Ready(None);
        }
        match future.as_mut().poll(cx) {
            Poll::Ready(value) => Poll::Ready(Some(value)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

/// 事件总线长连接取消令牌；丢弃或调用 `cancel()` 会立即唤醒等待中的事件轮询。
pub(crate) struct BusCancelToken(watch::Sender<bool>);

impl BusCancelToken {
    pub(crate) fn new() -> (Self, watch::Receiver<bool>) {
        let (tx, rx) = watch::channel(false);
        (Self(tx), rx)
    }

    pub(crate) fn cancel(&self) {
        let _ = self.0.send(true);
    }
}

impl Drop for BusCancelToken {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(crate) enum BusStep {
    SettingsChanged { instance_id: String, revision: u64 },
    LayoutEditChanged { active: bool },
    Error,
    Cancelled,
}

/// 复用单一长连接监听 `Topic::Settings` 与 `Topic::LayoutEdit`，避免每事件/每 60s 重建 Tokio Runtime。
pub(crate) struct PersistentBus {
    stream: Option<BusStream>,
    cursor: Option<bus::Cursor>,
}

impl PersistentBus {
    pub(crate) fn new() -> Self {
        Self {
            stream: None,
            cursor: None,
        }
    }

    pub(crate) fn next_event(&mut self, cancel_rx: &mut watch::Receiver<bool>) -> BusStep {
        shared_runtime().block_on(async {
            if *cancel_rx.borrow() {
                return BusStep::Cancelled;
            }
            if self.stream.is_none() {
                let topics = BTreeSet::from([bus::Topic::Settings, bus::Topic::LayoutEdit]);
                let after = self.cursor.clone();
                match race_cancel(cancel_rx, connect_bus_async(topics, None, after)).await {
                    Some(Ok(stream)) => self.stream = Some(stream),
                    Some(Err(_)) => return BusStep::Error,
                    None => return BusStep::Cancelled,
                }
            }
            let Some(stream) = self.stream.as_mut() else {
                return BusStep::Error;
            };
            match race_cancel(cancel_rx, stream.next()).await {
                None => BusStep::Cancelled,
                Some(Ok(Ok(event))) => {
                    let instance_id = event.cursor.instance_id.clone();
                    self.cursor = Some(event.cursor);
                    match event.payload {
                        bus::Payload::Settings { revision, .. } => BusStep::SettingsChanged {
                            instance_id,
                            revision,
                        },
                        bus::Payload::LayoutEdit { active } => {
                            BusStep::LayoutEditChanged { active }
                        }
                        _ => BusStep::Error,
                    }
                }
                // `BusStream::next()` 无客户端读超时；服务端任何错误帧（含 Timeout）后均会关闭管道，
                // 因此统一丢弃当前流并在下轮按游标重连。
                Some(Ok(Err(_)) | Err(_)) => {
                    self.stream = None;
                    BusStep::Error
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{BusCancelToken, race_cancel, shared_runtime};

    #[test]
    fn shared_runtime_drives_concurrent_futures_and_cancel_token_wakes_waiter() {
        let (token, mut rx) = BusCancelToken::new();
        let (a, b) = shared_runtime().block_on(async {
            let wake = tokio::spawn(async move {
                let _ = rx.changed().await;
                *rx.borrow()
            });
            let trigger = tokio::spawn(async move {
                token.cancel();
                true
            });
            (
                wake.await.expect("wake task"),
                trigger.await.expect("trigger task"),
            )
        });
        assert!(a);
        assert!(b);
    }

    #[test]
    fn race_cancel_interrupts_pending_future_when_cancelled_or_dropped() {
        let (token, mut rx) = BusCancelToken::new();
        let completed =
            shared_runtime().block_on(async { race_cancel(&mut rx, async { 42 }).await });
        assert_eq!(completed, Some(42));

        let cancelled = shared_runtime().block_on(async {
            let trigger = tokio::spawn(async move {
                tokio::task::yield_now().await;
                token.cancel();
            });
            let res = race_cancel(&mut rx, std::future::pending::<()>()).await;
            trigger.await.expect("trigger task");
            res
        });
        assert!(cancelled.is_none());

        let (token, mut rx) = BusCancelToken::new();
        drop(token);
        let dropped = shared_runtime()
            .block_on(async { race_cancel(&mut rx, std::future::pending::<()>()).await });
        assert!(dropped.is_none());
    }
}
