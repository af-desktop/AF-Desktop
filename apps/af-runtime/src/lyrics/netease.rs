//! 网易云匿名 HTTPS 取词。直取与元数据搜索分别启用。

use std::time::Duration;

use af_lyrics::arbitration::Source;
use af_lyrics::netease::{SearchMatch, match_search, resolve, search_queries};
use af_lyrics::retrieval::Resolution;
use tokio::time::{Instant, timeout_at};

use crate::http::{HttpError, Url};

use super::coordinator::{Fetch, Provider, ProviderMatch, Request};
use super::http::{self, ProxyClients, SourceProxyPolicy};

const ORIGIN: &str = "https://music.163.com";
const LEGACY_PATH: &str = "/api/song/lyric";
const WORD_LEVEL_PATH: &str = "/api/song/lyric/v1";
const SEARCH_PATH: &str = "/api/search/get/web";
const SEARCH_DEADLINE: Duration = Duration::from_secs(2);
const SEARCH_LYRIC_TIMEOUT: Duration = Duration::from_millis(3_500);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone)]
pub(super) struct NetEase {
    clients: ProxyClients,
    origin: Url,
}

impl NetEase {
    pub fn new(policy: SourceProxyPolicy) -> Result<Self, HttpError> {
        // 端点超时须短于仲裁时限，使另一端点的成功结果仍能交付。
        let clients = ProxyClients::new(CLIENT_TIMEOUT, policy)?;
        Ok(Self {
            clients,
            origin: Url::parse(ORIGIN).expect("fixed NetEase origin"),
        })
    }

    async fn fetch_id(
        &self,
        source: Source,
        id: &str,
        request: &Request,
        timeout: Option<Duration>,
    ) -> Option<Resolution> {
        if request.is_cancelled() {
            return None;
        }
        let legacy = self.origin.join(LEGACY_PATH).ok()?;
        let word_level = self.origin.join(WORD_LEVEL_PATH).ok()?;
        let legacy_query = [
            ("id", id),
            ("lv", "-1"),
            ("kv", "-1"),
            ("tv", "-1"),
            ("rv", "-1"),
        ];
        let word_query = [
            ("id", id),
            ("cp", "false"),
            ("lv", "0"),
            ("kv", "0"),
            ("tv", "0"),
            ("rv", "0"),
            ("yv", "0"),
            ("ytv", "0"),
            ("yrv", "0"),
        ];
        let (legacy, word_level) = tokio::join!(
            self.get(source, legacy, &legacy_query, timeout),
            self.get(source, word_level, &word_query, timeout),
        );
        resolve(
            legacy.as_deref(),
            word_level.as_deref(),
            request.parse_options(),
        )
    }

    async fn get(
        &self,
        source: Source,
        mut url: Url,
        query: &[(&str, &str)],
        timeout: Option<Duration>,
    ) -> Option<Vec<u8>> {
        url.query_pairs_mut().extend_pairs(query);
        let mut request = self
            .clients
            .client_for(source.id())
            .get(url)
            .header("Referer", "https://music.163.com/");
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        let response = request.send().await.ok()?;
        http::read_body(response).await
    }
}

impl Provider for NetEase {
    fn source(&self) -> Source {
        Source::NetEase
    }

    fn fetch<'a>(&'a self, request: &'a Request) -> Fetch<'a> {
        Box::pin(async move {
            let id = request.netease_track_id.as_deref()?;
            if !id.bytes().all(|byte| byte.is_ascii_digit()) || id.parse::<u64>().ok()? == 0 {
                return None;
            }
            Some(ProviderMatch {
                score: 100,
                resolution: self.fetch_id(Source::NetEase, id, request, None).await?,
            })
        })
    }
}

pub(super) struct NetEaseSearch(pub NetEase);

impl NetEaseSearch {
    async fn find_id(&self, request: &Request) -> Option<SearchMatch> {
        let endpoint = self.0.origin.join(SEARCH_PATH).ok()?;
        let deadline = Instant::now() + SEARCH_DEADLINE;
        let mut best: Option<SearchMatch> = None;
        for term in search_queries(&request.title, &request.artist) {
            if request.is_cancelled() {
                return None;
            }
            let query = [
                ("s", term.as_str()),
                ("type", "1"),
                ("offset", "0"),
                ("total", "true"),
                ("limit", "20"),
            ];
            let Ok(body) = timeout_at(
                deadline,
                self.0
                    .get(Source::NetEaseSearch, endpoint.clone(), &query, None),
            )
            .await
            else {
                break;
            };
            let Some(candidate) = body.as_deref().and_then(|body| {
                match_search(
                    body,
                    &request.album,
                    request.parse_options(),
                    &request.playback_source,
                )
            }) else {
                continue;
            };
            if candidate.meets_minimum() {
                return Some(candidate);
            }
            if best
                .as_ref()
                .is_none_or(|current| candidate.score > current.score)
            {
                best = Some(candidate);
            }
        }
        best
    }
}

impl Provider for NetEaseSearch {
    fn source(&self) -> Source {
        Source::NetEaseSearch
    }

    fn fetch<'a>(&'a self, request: &'a Request) -> Fetch<'a> {
        Box::pin(async move {
            let candidate = self.find_id(request).await?;
            let resolution = self
                .0
                .fetch_id(
                    Source::NetEaseSearch,
                    &candidate.id.to_string(),
                    request,
                    Some(SEARCH_LYRIC_TIMEOUT),
                )
                .await?;
            Some(ProviderMatch {
                score: candidate.score,
                resolution,
            })
        })
    }
}

#[cfg(test)]
mod tests;
