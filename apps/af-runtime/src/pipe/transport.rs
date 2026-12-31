//! 单次命名管道连接的帧读取、异步任务等待与响应写回步骤。

use std::io;
use std::sync::Arc;
use std::time::Duration;

use af_contract::{Command, ErrorCode, Failure, Problem, Reply, Request, Response, decode_request};
use af_wire::{invalid_data, read_payload, security, write_frame};
use tokio::io::AsyncReadExt;
use tokio::net::windows::named_pipe::NamedPipeServer;
use tokio::time::{Instant as AsyncInstant, timeout_at};
use uuid::Uuid;

use super::{IO_TIMEOUT, RequestTrace};

pub(super) struct IncomingRequest {
    pub(super) pipe: NamedPipeServer,
    pub(super) trace: RequestTrace,
    pub(super) id: Uuid,
    pub(super) command: Command,
    pub(super) deadline: AsyncInstant,
}

pub(super) enum ConnectionStep {
    Done {
        stopping: bool,
    },
    Dispatch(IncomingRequest),
    VerifySpectrum {
        pipe: NamedPipeServer,
        trace: RequestTrace,
        id: Uuid,
        deadline: AsyncInstant,
        selected: Option<(String, u64, String)>,
        result: Result<af_contract::spectrum::Snapshot, Failure>,
    },
}

pub(super) async fn read_request_step(
    mut pipe: NamedPipeServer,
    sid: Arc<str>,
    instance_id: Arc<str>,
) -> ConnectionStep {
    let Ok(peer_pid) = security::check_peer(&pipe, &sid, false) else {
        return ConnectionStep::Done { stopping: false };
    };
    let deadline = AsyncInstant::now() + IO_TIMEOUT;
    let mut trace = RequestTrace::new(instance_id, peer_pid, "invalid_request");
    let decoded = match timeout_at(deadline, read_payload(&mut pipe)).await {
        Ok(Ok(payload)) => decode_request::<Request>(&payload),
        Ok(Err(error)) if error.kind() == io::ErrorKind::InvalidData => Err((
            None,
            Failure::Contract(Problem::new(
                ErrorCode::InvalidRequest,
                "Invalid request frame",
            )),
        )),
        Ok(Err(_)) => return ConnectionStep::Done { stopping: false },
        Err(_) => {
            trace.finish("timeout", Some(ErrorCode::Timeout));
            return ConnectionStep::Done { stopping: false };
        }
    };
    match decoded {
        Ok((id, request)) => {
            trace.id = Some(id);
            trace.command = request.command.name();
            ConnectionStep::Dispatch(IncomingRequest {
                pipe,
                trace,
                id,
                command: request.command,
                deadline,
            })
        }
        Err((id, failure)) => {
            trace.id = id;
            let result = Err(failure);
            trace.complete(&result);
            write_response(&mut pipe, id, result, deadline).await;
            ConnectionStep::Done { stopping: false }
        }
    }
}

pub(super) async fn background_step(
    mut pipe: NamedPipeServer,
    mut trace: RequestTrace,
    id: Uuid,
    sampling: bool,
    job: impl Future<Output = Result<Reply, Failure>>,
    deadline: AsyncInstant,
) -> ConnectionStep {
    let outcome = timeout_at(deadline, async {
        if sampling {
            // 采样租约随连接结束。客户端退出时取消后台工作。
            tokio::select! {
                biased;
                closed = pipe.read_u8() => match closed {
                    Ok(_) => Err(invalid_data("Unexpected data after sampling request")),
                    Err(error) => Err(error),
                },
                result = job => Ok(result),
            }
        } else {
            Ok(job.await)
        }
    })
    .await;
    match outcome {
        Ok(Ok(result)) => reply_step(pipe, trace, Some(id), result, deadline).await,
        Ok(Err(_)) => ConnectionStep::Done { stopping: false },
        Err(_) => {
            trace.finish("timeout", Some(ErrorCode::Timeout));
            ConnectionStep::Done { stopping: false }
        }
    }
}

pub(super) async fn follow_spectrum_step(
    mut pipe: NamedPipeServer,
    mut trace: RequestTrace,
    id: Uuid,
    deadline: AsyncInstant,
    selected: Option<(String, u64, String)>,
    job: impl Future<Output = Result<af_contract::spectrum::Snapshot, Failure>>,
) -> ConnectionStep {
    let outcome = timeout_at(deadline, async {
        tokio::select! {
            biased;
            closed = pipe.read_u8() => match closed {
                Ok(_) => Err(invalid_data("Unexpected data after sampling request")),
                Err(error) => Err(error),
            },
            result = job => Ok(result),
        }
    })
    .await;
    match outcome {
        Ok(Ok(result)) => ConnectionStep::VerifySpectrum {
            pipe,
            trace,
            id,
            deadline,
            selected,
            result,
        },
        Ok(Err(_)) => ConnectionStep::Done { stopping: false },
        Err(_) => {
            trace.finish("timeout", Some(ErrorCode::Timeout));
            ConnectionStep::Done { stopping: false }
        }
    }
}

pub(super) async fn reply_step(
    mut pipe: NamedPipeServer,
    mut trace: RequestTrace,
    id: Option<Uuid>,
    result: Result<Reply, Failure>,
    deadline: AsyncInstant,
) -> ConnectionStep {
    let stopping = matches!(result, Ok(Reply::Stopping));
    trace.complete(&result);
    write_response(&mut pipe, id, result, deadline).await;
    ConnectionStep::Done { stopping }
}

async fn write_response(
    pipe: &mut NamedPipeServer,
    id: Option<Uuid>,
    result: Result<Reply, Failure>,
    deadline: AsyncInstant,
) {
    if let Ok(Ok(())) = timeout_at(deadline, write_frame(pipe, &Response::new(id, result))).await {
        // 给客户端留出读取响应并关闭连接的时间。
        let close_deadline = deadline.min(AsyncInstant::now() + Duration::from_millis(500));
        let _ = timeout_at(close_deadline, pipe.read_u8()).await;
    }
}
