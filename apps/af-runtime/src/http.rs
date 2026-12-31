//! 轻量 HTTP 客户端（Windows 原生 WinHTTP）与共享 URL 解析/编码工具。

#[cfg(windows)]
mod client;
mod url;

#[cfg(windows)]
pub(crate) use self::client::{
    Client, ClientBuilder, HttpError, RedirectPolicy, RequestBuilder, Response, StatusCode,
};
pub(crate) use self::url::Url;
#[cfg(test)]
pub(crate) use self::url::parse_query_pairs;

#[cfg(windows)]
use std::time::Duration;

#[cfg(windows)]
pub(crate) const USER_AGENT: &str = concat!(
    "AF-Desktop/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/af-desktop/AF-Desktop)"
);

#[cfg(windows)]
pub(crate) fn client_builder(timeout: Duration) -> ClientBuilder {
    Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(3))
        .timeout(timeout)
        .redirect(RedirectPolicy::none())
}

/// 仅用于显式直连的歌词来源，绕过系统/环境变量代理，不影响其余业务请求。
#[cfg(windows)]
pub(crate) fn client_builder_direct(timeout: Duration) -> ClientBuilder {
    client_builder(timeout).no_proxy()
}

#[cfg(windows)]
pub(crate) async fn read_body(mut response: Response, limit: usize) -> Option<Vec<u8>> {
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|size| size > limit as u64)
    {
        return None;
    }
    let initial_cap = response.content_length().map_or(0, |size| {
        usize::try_from(size)
            .unwrap_or(limit)
            .min(limit)
            .min(64 * 1024)
    });
    let mut body = Vec::with_capacity(initial_cap);
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > limit - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

#[cfg(test)]
mod tests;
