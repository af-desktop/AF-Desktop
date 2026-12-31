//! LRCLIB 搜索传输。提供器由运行时显式启用。

use std::time::Duration;

use af_lyrics::arbitration::Source;
use af_lyrics::lrclib::{resolve, search_term, title_variants};
use tokio::sync::Mutex;
use tokio::time::{Instant, sleep_until};

#[cfg(test)]
use crate::http::ClientBuilder;
use crate::http::{HttpError, StatusCode, Url};

use super::coordinator::{Fetch, Provider, ProviderMatch, Request};
use super::http::{self, ProxyClients, SourceProxyPolicy};

const ENDPOINT: &str = "https://lrclib.net/api/search";
const REQUEST_INTERVAL: Duration = Duration::from_secs(1);
const FALLBACK_RETRY_AFTER: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(6);

pub(super) struct Lrclib {
    clients: ProxyClients,
    endpoint: Url,
    request_timeout: Option<Duration>,
    next_request: Mutex<Instant>,
}

impl Lrclib {
    pub fn new(policy: SourceProxyPolicy) -> Result<Self, HttpError> {
        let clients = ProxyClients::new(REQUEST_TIMEOUT, policy)?;
        Ok(Self {
            clients,
            endpoint: Url::parse(ENDPOINT).expect("fixed LRCLIB endpoint"),
            request_timeout: Some(REQUEST_TIMEOUT),
            next_request: Mutex::new(Instant::now()),
        })
    }

    #[cfg(test)]
    fn client_builder() -> ClientBuilder {
        http::client_builder(REQUEST_TIMEOUT)
    }

    #[cfg(test)]
    fn with_clients(clients: ProxyClients, endpoint: Url) -> Self {
        Self {
            clients,
            endpoint,
            request_timeout: None,
            next_request: Mutex::new(Instant::now()),
        }
    }

    async fn search(&self, request: &Request) -> Option<ProviderMatch> {
        // 先用原写法搜索，未命中时再换归一化写法重试（如半角中点折叠为全角中点）。
        let variants = title_variants(&request.title);
        if variants.is_empty() {
            return None;
        }
        let artist = search_term(&request.artist);
        let client = self.clients.client_for(Source::Lrclib.id());
        for title in variants {
            if request.is_cancelled() {
                return None;
            }
            let mut url = self.endpoint.clone();
            {
                let mut query = url.query_pairs_mut();
                query.append_pair("track_name", &title);
                if !artist.is_empty() {
                    query.append_pair("artist_name", artist);
                }
            }

            let scheduled = {
                let mut next_request = self.next_request.lock().await;
                let now = Instant::now();
                let wait_until = (*next_request).max(now);
                *next_request = wait_until + REQUEST_INTERVAL;
                wait_until
            };
            sleep_until(scheduled).await;
            if request.is_cancelled() {
                return None;
            }
            let mut req = client.get(url);
            if let Some(timeout) = self.request_timeout {
                req = req.timeout(timeout);
            }
            let response = req.send().await.ok()?;
            if response.status() == StatusCode::TOO_MANY_REQUESTS {
                let retry_after = response
                    .header("retry-after")
                    .and_then(|value| value.trim().parse::<u64>().ok())
                    .map(Duration::from_secs)
                    .unwrap_or(FALLBACK_RETRY_AFTER)
                    .max(REQUEST_INTERVAL);
                let now = Instant::now();
                let until = now
                    .checked_add(retry_after)
                    .unwrap_or(now + FALLBACK_RETRY_AFTER);
                let mut next_request = self.next_request.lock().await;
                if until > *next_request {
                    *next_request = until;
                }
                return None;
            }

            if !response.status().is_success() {
                return None;
            }
            let body = http::read_body(response).await?;
            if let Some(matched) = resolve(&body, &request.album, request.parse_options()) {
                return Some(ProviderMatch {
                    score: matched.score,
                    resolution: matched.resolution,
                });
            }
        }
        None
    }
}

impl Provider for Lrclib {
    fn source(&self) -> Source {
        Source::Lrclib
    }

    fn fetch<'a>(&'a self, request: &'a Request) -> Fetch<'a> {
        Box::pin(self.search(request))
    }
}

#[cfg(test)]
mod tests;
