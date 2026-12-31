//! 汽水音乐匿名 HTTPS 搜索和详情取词。

use std::time::Duration;

use af_lyrics::arbitration::Source;
use af_lyrics::online_metadata::search_queries;
use af_lyrics::soda::{SearchMatch, match_search, resolve_detail};
use tokio::time::{Instant, timeout_at};

use crate::http::{HttpError, Url};

use super::coordinator::{Fetch, Provider, ProviderMatch, Request};
use super::http::{self, ProxyClients, SourceProxyPolicy};

const SEARCH: &str = "https://api.qishui.com/luna/search/track";
const DETAIL: &str = "https://beta-luna.douyin.com/luna/h5/seo_track";
const SEARCH_BUDGET: Duration = Duration::from_secs(2);
const DETAIL_BUDGET: Duration = Duration::from_millis(2_500);

pub(super) struct SodaMusic {
    clients: ProxyClients,
    search: Url,
    detail: Url,
}

impl SodaMusic {
    pub fn new(policy: SourceProxyPolicy) -> Result<Self, HttpError> {
        let clients = ProxyClients::new(DETAIL_BUDGET, policy)?;
        Ok(Self {
            clients,
            search: Url::parse(SEARCH).expect("fixed Soda Music search endpoint"),
            detail: Url::parse(DETAIL).expect("fixed Soda Music detail endpoint"),
        })
    }

    async fn find_track(&self, request: &Request) -> Option<SearchMatch> {
        let deadline = Instant::now() + SEARCH_BUDGET;
        let mut best: Option<SearchMatch> = None;
        for term in search_queries(&request.title, &request.artist) {
            if request.is_cancelled() {
                return None;
            }
            let mut endpoint = self.search.clone();
            endpoint.query_pairs_mut().extend_pairs([
                ("device_platform", "android"),
                ("aid", "386088"),
                ("cursor", "0"),
                ("count", "20"),
                ("q", term.as_str()),
            ]);
            let Ok(body) = timeout_at(deadline, self.get(endpoint, SEARCH_BUDGET)).await else {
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

    async fn get(&self, endpoint: Url, budget: Duration) -> Option<Vec<u8>> {
        let response = self
            .clients
            .client_for(Source::SodaMusic.id())
            .get(endpoint)
            .header("Accept", "application/json")
            .timeout(budget)
            .send()
            .await
            .ok()?;
        // 汽水音乐受限或代理异常时可能返回 200 空响应，按不可达/无结果处理。
        http::read_body(response)
            .await
            .filter(|body| !body.is_empty())
    }
}

impl Provider for SodaMusic {
    fn source(&self) -> Source {
        Source::SodaMusic
    }

    fn fetch<'a>(&'a self, request: &'a Request) -> Fetch<'a> {
        Box::pin(async move {
            let candidate = self.find_track(request).await?;
            if request.is_cancelled() {
                return None;
            }
            let mut endpoint = self.detail.clone();
            endpoint.query_pairs_mut().extend_pairs([
                ("device_platform", "web"),
                ("track_id", &candidate.id.to_string()),
            ]);
            let body = self.get(endpoint, DETAIL_BUDGET).await?;
            Some(ProviderMatch {
                score: candidate.score,
                resolution: resolve_detail(&body, candidate.id, request.parse_options())?,
            })
        })
    }
}

#[cfg(test)]
mod tests;
