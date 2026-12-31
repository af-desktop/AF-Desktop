//! 更新清单只接纳独立 Rust 渠道的发行资产。

use crate::http::Url;
use af_contract::update::{Manifest, Package, Version};
use serde_json::Value;

#[cfg(windows)]
pub(crate) mod service;
#[cfg(windows)]
pub(crate) mod store;

pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
pub const RELEASE_PAGE: &str = af_contract::identity::RELEASES_URL;
const MIRRORS: &[&str] = &["v4.gh-proxy.org", "cdn.gh-proxy.org", "gh-proxy.com"];
const MAX_MIRRORS: usize = 8;

/// 读取兼容清单。无法验证的单个资产不影响清单的手动入口。
pub fn parse(bytes: &[u8]) -> Result<Manifest, &'static str> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        return Err("Update manifest exceeds size limit");
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid update manifest JSON")?;
    parse_value(&root)
}

/// 从离线夹具或已经解码的 JSON 读取相同清单契约。
pub fn parse_value(root: &Value) -> Result<Manifest, &'static str> {
    if !root.is_object() {
        return Err("Update manifest must be an object");
    }
    if root
        .get("schemaVersion")
        .is_some_and(|schema| schema.as_u64() != Some(1))
    {
        return Err("Unsupported update manifest schema");
    }
    let version: Version = field(root, "version", 128)
        .ok_or("Missing update version")?
        .parse()?;
    let minimum_supported_version = field(root, "minimumSupportedVersion", 128)
        .and_then(|value| value.parse::<Version>().ok())
        .map(|value| value.to_string());
    let changelog = root
        .get("changelog")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|value| bounded_text(value, 1_024).map(str::to_owned))
        .take(20)
        .collect();
    Ok(Manifest {
        version: version.to_string(),
        title: field(root, "title", 256).map(str::to_owned),
        changelog,
        minimum_supported_version,
        mandatory: root
            .get("mandatory")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        release_page: field(root, "releasePageUrl", 1_024)
            .and_then(https)
            .filter(|url| {
                url.host_str() == Some("github.com")
                    && url
                        .path()
                        .strip_prefix(af_contract::identity::RELEASES_PATH_PREFIX)
                        .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('/'))
            })
            .map_or_else(|| RELEASE_PAGE.to_owned(), |url| url.to_string()),
        portable_url: root
            .get("downloads")
            .and_then(|downloads| field(downloads, "github", 2_048))
            .and_then(https)
            .filter(|url| direct_asset(url, version, ".zip").is_some())
            .map(|url| url.to_string()),
        packages: packages(root, version),
    })
}

fn packages(root: &Value, version: Version) -> Vec<Package> {
    let Some(entries) = root.get("packages").and_then(Value::as_array) else {
        return Vec::new();
    };
    let candidates = || entries.iter().filter_map(|entry| package(entry, version));
    let Some((primary, primary_asset)) =
        candidates().find(|(package, asset)| package.url == *asset)
    else {
        return Vec::new();
    };
    let mut result = vec![primary];
    let mut known_size = result[0].size;
    for (candidate, asset) in candidates() {
        if asset != primary_asset
            || candidate.sha256 != result[0].sha256
            || known_size
                .zip(candidate.size)
                .is_some_and(|(primary, mirror)| primary != mirror)
            || result.iter().any(|previous| previous.url == candidate.url)
        {
            continue;
        }
        known_size = known_size.or(candidate.size);
        result.push(candidate);
        if result.len() == MAX_MIRRORS + 1 {
            break;
        }
    }
    result
}

fn package(entry: &Value, version: Version) -> Option<(Package, String)> {
    let url = https(field(entry, "url", 2_048)?)?;
    let asset = if url.host_str() == Some("github.com") {
        direct_asset(&url, version, ".exe")?;
        url.to_string()
    } else {
        if !MIRRORS.contains(&url.host_str()?) || url.query().is_some() || url.fragment().is_some()
        {
            return None;
        }
        let direct = https(url.path().strip_prefix('/')?)?;
        direct_asset(&direct, version, ".exe")?;
        direct.to_string()
    };
    let digest = field(entry, "sha256", 64)?;
    if !valid_sha256(digest) {
        return None;
    }
    let size = entry
        .get("size")
        .and_then(Value::as_u64)
        .filter(|&size| size > 0);
    Some((
        Package {
            url: url.to_string(),
            sha256: digest.to_ascii_lowercase(),
            size,
        },
        asset,
    ))
}

pub(crate) fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn direct_asset(url: &Url, version: Version, suffix: &str) -> Option<()> {
    if url.host_str() != Some("github.com") || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    let mut parts = url.path_segments()?;
    if !parts
        .next()?
        .eq_ignore_ascii_case(af_contract::identity::REPOSITORY_OWNER)
        || !parts
            .next()?
            .eq_ignore_ascii_case(af_contract::identity::REPOSITORY_NAME)
        || parts.next()? != "releases"
        || parts.next()? != "download"
        || parts
            .next()?
            .parse::<Version>()
            .ok()
            .is_none_or(|tag| tag != version && tag.to_string() != version.to_string())
    {
        return None;
    }
    let file = parts.next()?;
    (parts.next().is_none()
        && file.len() <= 128
        && file.ends_with(suffix)
        && file
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte)))
    .then_some(())
}

fn https(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

fn field<'a>(root: &'a Value, key: &str, limit: usize) -> Option<&'a str> {
    bounded_text(root.get(key)?, limit)
}

fn bounded_text(value: &Value, limit: usize) -> Option<&str> {
    let value = value.as_str()?.trim();
    (!value.is_empty() && value.len() <= limit && !value.contains('\0')).then_some(value)
}
