use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use af_contract::lyrics::SourceTestResult;
use tokio::time::Instant;

#[cfg(test)]
pub(super) use crate::http::USER_AGENT;
pub(super) use crate::http::{Client, client_builder, client_builder_direct};
use crate::http::{HttpError, Response, Url};

/// 连通性探测等待上限：须低于命名管道 3 秒 `IO_TIMEOUT`，避免前端先于结构化失败报超时。
const PROBE_TIMEOUT: Duration = Duration::from_millis(2_300);
/// 共享客户端默认超时上限（各来源通过请求级 `.timeout(...)` 覆盖自身预算）。
const SHARED_CLIENT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct SharedProxyState {
    overrides: RwLock<BTreeMap<String, bool>>,
    clients: Mutex<Option<(Client, Client)>>,
}

/// 共享的歌词逐源代理开关与连接池；仅作用于歌词 HTTP 客户端，不影响更新/首页等非歌词请求。
#[derive(Clone, Default)]
pub(crate) struct SourceProxyPolicy(Arc<SharedProxyState>);

impl SourceProxyPolicy {
    pub(crate) fn update(&self, overrides: &BTreeMap<String, bool>) {
        let mut guard = self
            .0
            .overrides
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.clone_from(overrides);
    }

    pub(crate) fn uses_proxy(&self, source_id: &str) -> bool {
        let guard = self
            .0
            .overrides
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        resolve_use_proxy(&guard, source_id)
    }

    fn shared_clients(&self, timeout: Duration) -> Result<(Client, Client), HttpError> {
        let mut guard = self
            .0
            .clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pair) = guard.as_ref() {
            return Ok(pair.clone());
        }
        let direct = client_builder_direct(timeout).https_only(true).build()?;
        let proxied = client_builder(timeout).https_only(true).build()?;
        *guard = Some((direct.clone(), proxied.clone()));
        Ok((direct, proxied))
    }
}

pub(super) fn resolve_use_proxy(overrides: &BTreeMap<String, bool>, source_id: &str) -> bool {
    if let Some(&explicit) = overrides.get(source_id) {
        return explicit;
    }
    if source_id == "NeteaseSearch"
        && let Some(&explicit) = overrides.get("Netease")
    {
        return explicit;
    }
    default_use_proxy(source_id)
}

pub(super) fn default_use_proxy(source_id: &str) -> bool {
    matches!(source_id, "LRCLIB" | "AppleMusic")
}

/// 隔离的直连/代理双客户端：按来源组策略动态挑选 `no_proxy` 或系统代理客户端。
#[derive(Clone)]
pub(super) struct ProxyClients {
    direct: Client,
    proxied: Client,
    policy: SourceProxyPolicy,
}

impl ProxyClients {
    pub(super) fn new(timeout: Duration, policy: SourceProxyPolicy) -> Result<Self, HttpError> {
        let (direct, proxied) = policy.shared_clients(timeout.max(SHARED_CLIENT_TIMEOUT))?;
        Ok(Self {
            direct,
            proxied,
            policy,
        })
    }

    pub(super) fn client_for(&self, source_id: &str) -> &Client {
        self.client_with_proxy(self.uses_proxy(source_id))
    }

    pub(super) fn client_with_proxy(&self, use_proxy: bool) -> &Client {
        if use_proxy {
            &self.proxied
        } else {
            &self.direct
        }
    }

    pub(super) fn uses_proxy(&self, source_id: &str) -> bool {
        self.policy.uses_proxy(source_id)
    }

    #[cfg(test)]
    pub(super) fn fixed(client: Client) -> Self {
        Self {
            direct: client.clone(),
            proxied: client,
            policy: SourceProxyPolicy::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn from_clients(direct: Client, proxied: Client, policy: SourceProxyPolicy) -> Self {
        Self {
            direct,
            proxied,
            policy,
        }
    }
}

pub(super) fn test_endpoint_for(source_id: &str) -> Option<&'static str> {
    match source_id {
        "Netease" => Some("https://music.163.com/api/song/lyric"),
        "NeteaseSearch" => Some("https://music.163.com/api/search/get/web"),
        "QQMusic" => Some("https://u.y.qq.com/cgi-bin/musicu.fcg"),
        "Kugou" => Some("https://lyrics.kugou.com/download"),
        "SodaMusic" => Some("https://api.qishui.com/luna/search/track"),
        "LRCLIB" => Some("https://lrclib.net/api/search"),
        "AppleMusic" => Some("https://itunes.apple.com/search"),
        _ => None,
    }
}

/// 逐歌词来源 HTTP 连通性测试器。
#[derive(Clone)]
pub(crate) struct SourceTester {
    clients: ProxyClients,
    timeout: Duration,
    #[cfg(test)]
    endpoint_overrides: BTreeMap<&'static str, Url>,
}

impl SourceTester {
    pub(crate) fn new(policy: SourceProxyPolicy) -> Result<Self, HttpError> {
        Ok(Self {
            clients: ProxyClients::new(PROBE_TIMEOUT, policy)?,
            timeout: PROBE_TIMEOUT,
            #[cfg(test)]
            endpoint_overrides: BTreeMap::new(),
        })
    }

    pub(crate) fn supports(source_id: &str) -> bool {
        test_endpoint_for(source_id).is_some()
    }

    pub(crate) async fn test(
        &self,
        source_id: &str,
        use_proxy: Option<bool>,
    ) -> Option<SourceTestResult> {
        let endpoint = self.endpoint_for(source_id)?;
        let used_proxy = use_proxy.unwrap_or_else(|| self.clients.uses_proxy(source_id));
        let client = self.clients.client_with_proxy(used_proxy);
        let started = Instant::now();
        let deadline = started + self.timeout;
        let result = self
            .probe(source_id, endpoint, client, used_proxy, started, deadline)
            .await;
        if result.reachable {
            tracing::info!(
                event = "AF-LYRICS-002",
                source = result.source_id.as_str(),
                used_proxy = result.used_proxy,
                duration_ms = result.latency_ms,
                result = "reachable"
            );
        } else {
            tracing::warn!(
                event = "AF-LYRICS-002",
                source = result.source_id.as_str(),
                used_proxy = result.used_proxy,
                duration_ms = result.latency_ms,
                result = "unreachable"
            );
        }
        Some(result)
    }

    async fn probe(
        &self,
        source_id: &str,
        endpoint: Url,
        client: &Client,
        used_proxy: bool,
        started: Instant,
        deadline: Instant,
    ) -> SourceTestResult {
        let response = match client.get(endpoint).timeout(self.timeout).send().await {
            Ok(response) => response,
            Err(error) => {
                return SourceTestResult {
                    source_id: source_id.to_owned(),
                    reachable: false,
                    used_proxy,
                    latency_ms: elapsed_ms(started),
                    detail: Some(error_detail(error)),
                };
            }
        };
        let status = response.status();
        if source_id == "SodaMusic" && status.is_success() {
            if response.content_length() == Some(0) {
                return SourceTestResult {
                    source_id: source_id.to_owned(),
                    reachable: false,
                    used_proxy,
                    latency_ms: elapsed_ms(started),
                    detail: Some("empty".to_owned()),
                };
            }
            match tokio::time::timeout_at(deadline, has_nonempty_body(response)).await {
                Ok(Ok(true)) => {}
                Ok(Ok(false)) => {
                    return SourceTestResult {
                        source_id: source_id.to_owned(),
                        reachable: false,
                        used_proxy,
                        latency_ms: elapsed_ms(started),
                        detail: Some("empty".to_owned()),
                    };
                }
                Ok(Err(error)) => {
                    return SourceTestResult {
                        source_id: source_id.to_owned(),
                        reachable: false,
                        used_proxy,
                        latency_ms: elapsed_ms(started),
                        detail: Some(error_detail(error)),
                    };
                }
                Err(_) => {
                    return SourceTestResult {
                        source_id: source_id.to_owned(),
                        reachable: false,
                        used_proxy,
                        latency_ms: elapsed_ms(started),
                        detail: Some("timeout".to_owned()),
                    };
                }
            }
        }
        SourceTestResult {
            source_id: source_id.to_owned(),
            reachable: true,
            used_proxy,
            latency_ms: elapsed_ms(started),
            detail: Some(status.as_u16().to_string()),
        }
    }

    fn endpoint_for(&self, source_id: &str) -> Option<Url> {
        #[cfg(test)]
        if let Some(url) = self.endpoint_overrides.get(source_id) {
            return Some(url.clone());
        }
        test_endpoint_for(source_id).and_then(|raw| Url::parse(raw).ok())
    }
}

async fn has_nonempty_body(mut response: Response) -> Result<bool, HttpError> {
    while let Some(chunk) = response.chunk().await? {
        if !chunk.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn error_detail(error: HttpError) -> String {
    if error.is_timeout() {
        "timeout".to_owned()
    } else {
        error.to_string()
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

pub(super) async fn read_body(response: Response) -> Option<Vec<u8>> {
    crate::http::read_body(response, af_lyrics::MAX_INPUT_BYTES).await
}

#[cfg(test)]
mod tests;
