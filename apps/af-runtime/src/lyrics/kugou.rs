//! 酷狗匿名 HTTPS 曲目搜索、歌词候选查询与 KRC 下载。

use std::time::Duration;

use af_lyrics::arbitration::Source;
use af_lyrics::kugou::{Candidate, SearchMatch, choose_candidate, match_search, resolve_download};
use af_lyrics::online_metadata::search_queries;
use af_lyrics::retrieval::Resolution;
use tokio::time::{Instant, timeout_at};

use crate::http::{HttpError, Url};

use super::coordinator::{Fetch, Provider, ProviderMatch, Request};
use super::http::{self, ProxyClients, SourceProxyPolicy};

const SEARCH: &str = "https://songsearch.kugou.com/song_search_v2";
const CANDIDATES: &str = "https://lyrics.kugou.com/search";
const DOWNLOAD: &str = "https://lyrics.kugou.com/download";
const SEARCH_BUDGET: Duration = Duration::from_secs(2);
const LYRIC_STEP_BUDGET: Duration = Duration::from_millis(1_350);

pub(super) struct Kugou {
    clients: ProxyClients,
    search: Url,
    candidates: Url,
    download: Url,
}

impl Kugou {
    pub fn new(policy: SourceProxyPolicy) -> Result<Self, HttpError> {
        let clients = ProxyClients::new(SEARCH_BUDGET, policy)?;
        Ok(Self {
            clients,
            search: Url::parse(SEARCH).expect("fixed Kugou song search endpoint"),
            candidates: Url::parse(CANDIDATES).expect("fixed Kugou lyric search endpoint"),
            download: Url::parse(DOWNLOAD).expect("fixed Kugou lyric download endpoint"),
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
                ("keyword", term.as_str()),
                ("page", "1"),
                ("pagesize", "20"),
                ("platform", "WebFilter"),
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

    async fn fetch_track(&self, hash: &str, request: &Request) -> Option<Resolution> {
        if request.is_cancelled() {
            return None;
        }
        let keyword = format!("{} {}", request.title.trim(), request.artist.trim());
        let mut endpoint = self.candidates.clone();
        {
            let mut query = endpoint.query_pairs_mut();
            query.extend_pairs([
                ("ver", "1"),
                ("man", "yes"),
                ("client", "pc"),
                ("keyword", keyword.as_str()),
                ("hash", hash),
            ]);
            if let Some(duration) = request.duration_ms.filter(|&ms| ms > 0) {
                query.append_pair("duration", &duration.to_string());
            }
        }
        let body = self.get(endpoint, LYRIC_STEP_BUDGET).await?;
        if request.is_cancelled() {
            return None;
        }
        match choose_candidate(&body, request.duration_ms)? {
            Candidate::ConfirmedNoLyrics => Some(Resolution::ConfirmedNoLyrics),
            Candidate::Download { id, access_key } => {
                let mut endpoint = self.download.clone();
                endpoint.query_pairs_mut().extend_pairs([
                    ("ver", "1"),
                    ("client", "pc"),
                    ("id", id.as_str()),
                    ("accesskey", access_key.as_str()),
                    ("fmt", "krc"),
                    ("charset", "utf8"),
                ]);
                let body = self.get(endpoint, LYRIC_STEP_BUDGET).await?;
                if request.is_cancelled() {
                    return None;
                }
                resolve_download(&body, request.parse_options())
            }
        }
    }

    async fn get(&self, endpoint: Url, budget: Duration) -> Option<Vec<u8>> {
        let response = self
            .clients
            .client_for(Source::Kugou.id())
            .get(endpoint)
            .timeout(budget)
            .send()
            .await
            .ok()?;
        http::read_body(response).await
    }
}

impl Provider for Kugou {
    fn source(&self) -> Source {
        Source::Kugou
    }

    fn fetch<'a>(&'a self, request: &'a Request) -> Fetch<'a> {
        Box::pin(async move {
            let matched = self.find_track(request).await?;
            Some(ProviderMatch {
                score: matched.score,
                resolution: self.fetch_track(&matched.hash, request).await?,
            })
        })
    }
}

#[cfg(test)]
mod tests;
