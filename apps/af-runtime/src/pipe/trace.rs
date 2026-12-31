//! 本地管道请求追踪与结构化完成日志。

use std::sync::Arc;
use std::time::Instant;

use af_contract::{ErrorCode, Failure, Reply, settings::ApplyStatus};
use uuid::Uuid;

use super::IO_TIMEOUT;

pub(crate) struct RequestTrace {
    started: Instant,
    instance_id: Arc<str>,
    pub(super) peer_pid: u32,
    pub id: Option<Uuid>,
    pub command: &'static str,
    completed: bool,
}

impl RequestTrace {
    pub fn new(instance_id: impl Into<Arc<str>>, peer_pid: u32, command: &'static str) -> Self {
        Self {
            started: Instant::now(),
            instance_id: instance_id.into(),
            peer_pid,
            id: None,
            command,
            completed: false,
        }
    }

    pub(super) fn complete(&mut self, result: &Result<Reply, Failure>) {
        match result {
            Ok(Reply::SettingsApplied { result, .. }) if result.status == ApplyStatus::Conflict => {
                self.finish("conflict", Some(ErrorCode::SettingsConflict));
            }
            Ok(_) => self.finish("ok", None),
            Err(failure) => self.finish("failed", Some(failure.code())),
        }
    }

    pub fn finish(&mut self, result: &'static str, code: Option<ErrorCode>) {
        self.completed = true;
        self.emit(result, code);
    }

    fn emit(&self, result: &'static str, code: Option<ErrorCode>) {
        let request_id = self.id.map(|id| id.to_string()).unwrap_or_default();
        let instance_id = &*self.instance_id;
        let client_pid = u64::from(self.peer_pid);
        let command = self.command;
        let duration_ms = self.started.elapsed().as_millis() as u64;
        if let Some(code) = code {
            tracing::warn!(
                event = "AF-IPC-011",
                request_id = request_id.as_str(),
                instance_id,
                client_pid,
                command,
                duration_ms,
                result,
                error_code = code.as_str()
            );
        } else {
            tracing::info!(
                event = "AF-IPC-011",
                request_id = request_id.as_str(),
                instance_id,
                client_pid,
                command,
                duration_ms,
                result
            );
        }
    }
}

impl Drop for RequestTrace {
    fn drop(&mut self) {
        if !self.completed {
            if self.started.elapsed() >= IO_TIMEOUT {
                self.emit("timeout", Some(ErrorCode::Timeout));
            } else {
                self.emit("cancelled", None);
            }
        }
    }
}
