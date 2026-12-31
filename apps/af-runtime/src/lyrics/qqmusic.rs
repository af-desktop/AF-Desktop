//! QQ 音乐匿名搜索与取词。新接口失败后按 songmid 请求旧接口，并按剩余预算补取罗马音。

use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

use af_lyrics::arbitration::{PREFERRED_MINIMUM_SCORE, Source};
use af_lyrics::online_metadata::search_queries;
use af_lyrics::qqmusic::{
    SearchMatch, attach_romanization, extract_romanization, match_search, resolve_legacy,
    resolve_word_level,
};
use af_lyrics::retrieval::Resolution;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout, timeout_at};

use crate::http::{HttpError, RequestBuilder, Url};

use super::coordinator::{Fetch, Provider, ProviderMatch, Request};
use super::http::{self, ProxyClients, SourceProxyPolicy};

const SEARCH: &str = "https://u6.y.qq.com/cgi-bin/musicu.fcg";
const MUSICU: &str = "https://u.y.qq.com/cgi-bin/musicu.fcg";
const WORD_LEVEL: &str = "https://c.y.qq.com/qqmusic/fcgi-bin/lyric_download.fcg";
const LEGACY: &str = "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg";
const SEARCH_BUDGET: Duration = Duration::from_secs(2);
const WORD_LEVEL_BUDGET: Duration = Duration::from_millis(2_500);
const LEGACY_BUDGET: Duration = Duration::from_millis(1_250);
const ROMA_MAX_WAIT: Duration = Duration::from_secs(6);
const ROMA_MIN_USEFUL_WAIT: Duration = Duration::from_millis(800);
const ROMA_RETURN_RESERVE: Duration = Duration::from_millis(250);
const ROMA_SESSION_TTL: Duration = Duration::from_secs(20 * 60);
const ROMA_USER_AGENT: &str = "okhttp/3.14.9";
const ROMA_COOKIE: &str = "tmeLoginType=-1;";

#[derive(Clone)]
struct CachedSession {
    uid: String,
    sid: String,
    user_ip: String,
    fetched_at: Instant,
}

pub(super) struct QqMusic {
    clients: ProxyClients,
    search: Url,
    musicu: Url,
    word_level: Url,
    legacy: Url,
    session: Mutex<Option<CachedSession>>,
}

impl QqMusic {
    pub fn new(policy: SourceProxyPolicy) -> Result<Self, HttpError> {
        let clients = ProxyClients::new(SEARCH_BUDGET, policy)?;
        Ok(Self {
            clients,
            search: Url::parse(SEARCH).expect("fixed QQ Music search endpoint"),
            musicu: Url::parse(MUSICU).expect("fixed QQ Music musicu endpoint"),
            word_level: Url::parse(WORD_LEVEL).expect("fixed QQ Music word-level endpoint"),
            legacy: Url::parse(LEGACY).expect("fixed QQ Music legacy endpoint"),
            session: Mutex::new(None),
        })
    }

    async fn find_track(&self, request: &Request) -> Option<SearchMatch> {
        let deadline = Instant::now() + SEARCH_BUDGET;
        let mut best: Option<SearchMatch> = None;
        let client = self.clients.client_for(Source::QqMusic.id());
        for term in search_queries(&request.title, &request.artist) {
            if request.is_cancelled() {
                return None;
            }
            let payload = json!({
                "req_1": {
                    "module": "music.search.SearchCgiService",
                    "method": "DoSearchForQQMusicDesktop",
                    "param": { "num_per_page": 20, "page_num": 1, "query": term, "search_type": 0 }
                }
            });
            let query = client
                .post(self.search.clone())
                .header("Referer", "https://c.y.qq.com/")
                .header("Content-Type", "application/json")
                .timeout(SEARCH_BUDGET)
                .body(payload.to_string());
            let Ok(body) = timeout_at(deadline, read(query)).await else {
                break;
            };
            let Some(candidate) = body
                .as_deref()
                .and_then(|body| match_search(body, &request.album, request.parse_options()))
            else {
                continue;
            };
            if candidate.score >= PREFERRED_MINIMUM_SCORE {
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

    async fn fetch_track(&self, candidate: &SearchMatch, request: &Request) -> Option<Resolution> {
        if request.is_cancelled() {
            return None;
        }
        let options = request.parse_options();
        let client = self.clients.client_for(Source::QqMusic.id());
        let mut resolution = None;
        if let Some(id) = candidate.id {
            let query = client
                .post(self.word_level.clone())
                .header("Referer", "https://c.y.qq.com/")
                .header("Content-Type", "application/x-www-form-urlencoded")
                .timeout(WORD_LEVEL_BUDGET)
                .body(format!("version=15&miniversion=82&lrctype=4&musicid={id}"));
            resolution = read(query)
                .await
                .as_deref()
                .and_then(|body| resolve_word_level(body, options));
        }
        if resolution.is_none()
            && let Some(mid) = candidate.mid.as_deref()
        {
            if request.is_cancelled() {
                return None;
            }
            let mut endpoint = self.legacy.clone();
            endpoint.query_pairs_mut().extend_pairs([
                ("songmid", mid),
                ("g_tk", "5381"),
                ("format", "json"),
                ("loginUin", "0"),
                ("hostUin", "0"),
                ("inCharset", "utf8"),
                ("outCharset", "utf8"),
                ("notice", "0"),
                ("platform", "yqq"),
                ("needNewCode", "0"),
            ]);
            let query = client
                .get(endpoint)
                .header("Referer", "https://c.y.qq.com/")
                .timeout(LEGACY_BUDGET);
            resolution = read(query)
                .await
                .as_deref()
                .and_then(|body| resolve_legacy(body, options));
        }

        let resolution = resolution?;
        let Resolution::Available(document) = resolution else {
            return Some(resolution);
        };
        let Some(id) = candidate.id else {
            return Some(Resolution::Available(document));
        };
        if request.is_cancelled() {
            return None;
        }
        // 罗马音是附加信息：只用本轮剩余预算，不够或超时则保留已解析的正文与译文。
        let wait = remaining_romanization_wait(request.deadline);
        if wait < ROMA_MIN_USEFUL_WAIT {
            return Some(Resolution::Available(document));
        }
        match timeout(wait, self.fetch_romanization(id, request, wait)).await {
            Ok(Some(romanization)) => {
                if request.is_cancelled() {
                    return None;
                }
                let merged = attach_romanization(&document, romanization.as_bytes());
                Some(Resolution::Available(Arc::new(merged)))
            }
            _ => {
                if request.is_cancelled() {
                    None
                } else {
                    Some(Resolution::Available(document))
                }
            }
        }
    }

    async fn fetch_romanization(
        &self,
        song_id: NonZeroU64,
        request: &Request,
        wait: Duration,
    ) -> Option<String> {
        let session = self.get_session(request, wait).await?;
        if request.is_cancelled() {
            return None;
        }
        let interval = request.duration_ms.map_or(0, |ms| ms / 1_000);
        let payload = json!({
            "comm": build_comm(Some(&session)),
            "request": {
                "method": "GetPlayLyricInfo",
                "module": "music.musichallSong.PlayLyricInfo",
                "param": {
                    "albumName": af_contract::base64::encode(request.album.as_bytes()),
                    "singerName": af_contract::base64::encode(request.artist.as_bytes()),
                    "songName": af_contract::base64::encode(request.title.as_bytes()),
                    "songID": song_id.get(),
                    "interval": interval,
                    "crypt": 1,
                    "ct": 19,
                    "cv": 2111,
                    "qrc": 1,
                    "qrc_t": 0,
                    "roma": 1,
                    "roma_t": 0,
                    "trans": 1,
                    "trans_t": 0,
                    "lrc_t": 0,
                    "type": 0,
                }
            }
        });
        let body = self.post_musicu(&payload, wait).await?;
        extract_romanization(&body)
    }

    async fn get_session(&self, request: &Request, wait: Duration) -> Option<CachedSession> {
        let mut guard = self.session.lock().await;
        if let Some(cached) = guard.as_ref()
            && cached.fetched_at.elapsed() < ROMA_SESSION_TTL
        {
            return Some(cached.clone());
        }
        if request.is_cancelled() {
            return None;
        }
        let payload = json!({
            "comm": build_comm(None),
            "request": {
                "method": "GetSession",
                "module": "music.getSession.session",
                "param": { "caller": 0, "uid": "0", "vkey": 0 }
            }
        });
        let body = self.post_musicu(&payload, wait).await?;
        let root: Value = serde_json::from_slice(&body).ok()?;
        if root
            .get("code")
            .and_then(Value::as_i64)
            .is_some_and(|code| code != 0)
            || root
                .pointer("/request/code")
                .and_then(Value::as_i64)
                .is_some_and(|code| code != 0)
        {
            return None;
        }
        let session = root.pointer("/request/data/session")?;
        let fresh = CachedSession {
            uid: scalar_to_string(session.get("uid")?)?,
            sid: scalar_to_string(session.get("sid")?)?,
            user_ip: scalar_to_string(session.get("userip")?)?,
            fetched_at: Instant::now(),
        };
        *guard = Some(fresh.clone());
        Some(fresh)
    }

    async fn post_musicu(&self, payload: &Value, wait: Duration) -> Option<Vec<u8>> {
        let query = self
            .clients
            .client_for(Source::QqMusic.id())
            .post(self.musicu.clone())
            .header("Cookie", ROMA_COOKIE)
            .header("User-Agent", ROMA_USER_AGENT)
            .header("Content-Type", "application/json")
            .timeout(wait)
            .body(payload.to_string());
        read(query).await
    }
}

pub(super) fn remaining_romanization_wait(deadline: Option<Instant>) -> Duration {
    let mut budget = ROMA_MAX_WAIT;
    if let Some(deadline) = deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining < budget {
            budget = remaining;
        }
    }
    budget.saturating_sub(ROMA_RETURN_RESERVE)
}

fn build_comm(session: Option<&CachedSession>) -> Value {
    let mut map = serde_json::Map::from_iter([
        ("ct".into(), json!(11)),
        ("cv".into(), json!("1003006")),
        ("v".into(), json!("1003006")),
        ("os_ver".into(), json!("15")),
        ("phonetype".into(), json!("24122RKC7C")),
        ("tmeAppID".into(), json!("qqmusiclight")),
        ("nettype".into(), json!("NETWORK_WIFI")),
        ("udid".into(), json!("0")),
    ]);
    if let Some(session) = session {
        map.insert("uid".into(), json!(session.uid));
        map.insert("sid".into(), json!(session.sid));
        map.insert("userip".into(), json!(session.user_ip));
    }
    Value::Object(map)
}

fn scalar_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(num) => Some(num.to_string()),
        _ => None,
    }
}

async fn read(request: RequestBuilder) -> Option<Vec<u8>> {
    http::read_body(request.send().await.ok()?).await
}

impl Provider for QqMusic {
    fn source(&self) -> Source {
        Source::QqMusic
    }

    fn fetch<'a>(&'a self, request: &'a Request) -> Fetch<'a> {
        Box::pin(async move {
            let candidate = self.find_track(request).await?;
            Some(ProviderMatch {
                score: candidate.score,
                resolution: self.fetch_track(&candidate, request).await?,
            })
        })
    }
}

#[cfg(test)]
mod tests;
