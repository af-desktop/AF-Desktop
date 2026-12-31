use std::{io, time::Duration};

use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer};
use windows::Win32::Foundation::ERROR_PIPE_BUSY;
use windows::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;

use crate::security;

const MAX_BUSY_RETRIES: usize = 50;
const BUSY_RETRY_DELAY: Duration = Duration::from_millis(10);

pub async fn connect(name: &str) -> io::Result<NamedPipeClient> {
    let mut options = ClientOptions::new();
    options.security_qos_flags(SECURITY_IDENTIFICATION.0);
    wait_for_instance(|| options.open(name)).await
}

pub async fn next_listener(name: &str, sid: &str, instances: usize) -> io::Result<NamedPipeServer> {
    wait_for_instance(|| security::create_bounded_server(name, sid, false, instances)).await
}

async fn wait_for_instance<T>(open: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    wait_for_instance_with_budget(open, MAX_BUSY_RETRIES, BUSY_RETRY_DELAY).await
}

async fn wait_for_instance_with_budget<T>(
    mut open: impl FnMut() -> io::Result<T>,
    max_retries: usize,
    delay: Duration,
) -> io::Result<T> {
    let mut retries = 0;
    loop {
        match open() {
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32)
                    && retries < max_retries =>
            {
                retries += 1;
                // Windows 可能仍在处理上一连接的取消通知。请求发送后不走此重试。
                tokio::time::sleep(delay).await;
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn busy_wait_stops_after_retry_budget_and_propagates_pipe_busy() {
        let mut attempts = 0usize;
        let err = wait_for_instance_with_budget(
            || -> io::Result<()> {
                attempts += 1;
                Err(io::Error::from_raw_os_error(ERROR_PIPE_BUSY.0 as i32))
            },
            3,
            Duration::from_millis(1),
        )
        .await
        .unwrap_err();
        assert_eq!(attempts, 4);
        assert_eq!(err.raw_os_error(), Some(ERROR_PIPE_BUSY.0 as i32));
    }
}
