//! HTTP/HTTPS URL 解析、拼接与 `application/x-www-form-urlencoded` 编解码。
//!
//! Windows 下借助 `WinHttpCrackUrl` 校验并拆解组件，同时显式识别 authority 中的 `:port`
//! 与 `#fragment` 边界，避免默认端口被隐式补全导致策略判断失真。

#[cfg(any(windows, test))]
use std::borrow::Borrow;
#[cfg(test)]
use std::borrow::Cow;
use std::fmt;
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct UrlParseError;

impl fmt::Display for UrlParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("invalid URL")
    }
}

impl std::error::Error for UrlParseError {}

#[derive(Clone)]
pub(crate) struct Url {
    raw: String,
    scheme_end: usize,
    username_start: usize,
    username_end: usize,
    password_start: Option<usize>,
    password_end: Option<usize>,
    host_start: usize,
    host_end: usize,
    port: Option<u16>,
    path_start: usize,
    query_start: Option<usize>,
    fragment_start: Option<usize>,
}

impl PartialEq for Url {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl Eq for Url {}

impl Hash for Url {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.raw.hash(state);
    }
}

impl fmt::Debug for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Url").field(&self.raw).finish()
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

impl Url {
    pub(crate) fn parse(input: &str) -> Result<Self, UrlParseError> {
        let trimmed = input.trim();
        if trimmed.is_empty() || trimmed.bytes().any(|byte| byte <= 0x1F || byte == 0x7F) {
            return Err(UrlParseError);
        }

        let (scheme_raw, rest) = split_scheme(trimmed)?;
        let scheme = match scheme_raw {
            s if s.eq_ignore_ascii_case("http") => "http",
            s if s.eq_ignore_ascii_case("https") => "https",
            _ => return Err(UrlParseError),
        };
        let rest = rest.strip_prefix("//").ok_or(UrlParseError)?;
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let (explicit_port, has_password_delim) = parse_authority_meta(authority)?;

        #[cfg(windows)]
        let cracked = crack_with_winhttp(trimmed, explicit_port, has_password_delim)?;

        #[cfg(not(windows))]
        let cracked = crack_pure(
            scheme,
            authority,
            &rest[authority_end..],
            explicit_port,
            has_password_delim,
        )?;

        if !cracked.scheme.eq_ignore_ascii_case(scheme) {
            return Err(UrlParseError);
        }
        build_url(cracked)
    }

    #[cfg(test)]
    pub(crate) fn as_str(&self) -> &str {
        &self.raw
    }

    pub(crate) fn scheme(&self) -> &str {
        &self.raw[..self.scheme_end]
    }

    pub(crate) fn username(&self) -> &str {
        &self.raw[self.username_start..self.username_end]
    }

    pub(crate) fn password(&self) -> Option<&str> {
        Some(&self.raw[self.password_start?..self.password_end?])
    }

    pub(crate) fn host_str(&self) -> Option<&str> {
        let host = &self.raw[self.host_start..self.host_end];
        (!host.is_empty()).then_some(host)
    }

    /// 仅返回 URL 中显式写出的端口号；未显式指定 `:port` 时返回 `None`。
    pub(crate) fn port(&self) -> Option<u16> {
        self.port
    }

    #[cfg(windows)]
    pub(crate) fn effective_port(&self) -> u16 {
        self.port.unwrap_or_else(|| default_port(self.scheme()))
    }

    pub(crate) fn path(&self) -> &str {
        let end = self
            .query_start
            .map(|idx| idx - 1)
            .or_else(|| self.fragment_start.map(|idx| idx - 1))
            .unwrap_or(self.raw.len());
        &self.raw[self.path_start..end]
    }

    pub(crate) fn path_segments(&self) -> Option<impl Iterator<Item = &str>> {
        let path = self.path();
        path.strip_prefix('/').map(|stripped| stripped.split('/'))
    }

    pub(crate) fn query(&self) -> Option<&str> {
        let start = self.query_start?;
        let end = self
            .fragment_start
            .map(|idx| idx - 1)
            .unwrap_or(self.raw.len());
        Some(&self.raw[start..end])
    }

    pub(crate) fn fragment(&self) -> Option<&str> {
        self.fragment_start.map(|start| &self.raw[start..])
    }

    /// HTTP 请求目标（`path` 或 `path?query`，不含 `#fragment`）。
    #[cfg(windows)]
    pub(crate) fn target(&self) -> &str {
        let end = self
            .fragment_start
            .map(|idx| idx - 1)
            .unwrap_or(self.raw.len());
        &self.raw[self.path_start..end]
    }

    #[cfg(test)]
    pub(crate) fn query_pairs(&self) -> impl Iterator<Item = (Cow<'_, str>, Cow<'_, str>)> {
        parse_query_pairs(self.query().unwrap_or("").as_bytes())
    }

    #[cfg(any(windows, test))]
    pub(crate) fn query_pairs_mut(&mut self) -> QueryPairsMut<'_> {
        let existing = self.query().map(str::to_owned).unwrap_or_default();
        QueryPairsMut {
            url: self,
            buffer: existing,
        }
    }

    #[cfg(any(windows, test))]
    pub(crate) fn join(&self, input: &str) -> Result<Self, UrlParseError> {
        let trimmed = input.trim();
        if trimmed.bytes().any(|byte| byte <= 0x1F || byte == 0x7F) {
            return Err(UrlParseError);
        }
        if trimmed.is_empty() {
            return Ok(self.clone());
        }
        if let Some((candidate_scheme, _)) = split_scheme_optional(trimmed) {
            if candidate_scheme.eq_ignore_ascii_case("http")
                || candidate_scheme.eq_ignore_ascii_case("https")
            {
                return Self::parse(trimmed);
            }
            return Err(UrlParseError);
        }
        if trimmed.starts_with("//") {
            return Self::parse(&format!("{}:{trimmed}", self.scheme()));
        }

        let origin = &self.raw[..self.path_start];
        if let Some(frag) = trimmed.strip_prefix('#') {
            let without_frag = self
                .fragment_start
                .map(|idx| &self.raw[..idx - 1])
                .unwrap_or(&self.raw);
            return Self::parse(&format!("{without_frag}#{frag}"));
        }
        if trimmed.starts_with('?') {
            return Self::parse(&format!("{origin}{}{trimmed}", self.path()));
        }

        let (raw_path, extra) = split_extra(trimmed);
        let merged = if raw_path.starts_with('/') {
            remove_dot_segments(raw_path)
        } else {
            let base_path = self.path();
            let prefix = match base_path.rfind('/') {
                Some(idx) => &base_path[..=idx],
                None => "/",
            };
            remove_dot_segments(&format!("{prefix}{raw_path}"))
        };
        Self::parse(&format!("{origin}{merged}{extra}"))
    }

    #[cfg(any(windows, test))]
    fn set_query(&mut self, query: &str) {
        let path_end = self
            .query_start
            .map(|idx| idx - 1)
            .or_else(|| self.fragment_start.map(|idx| idx - 1))
            .unwrap_or(self.raw.len());
        let fragment = self.fragment().map(str::to_owned);
        self.raw.truncate(path_end);
        self.query_start = Some(self.raw.len() + 1);
        self.raw.push('?');
        self.raw.push_str(query);
        self.fragment_start = fragment.map(|frag| {
            let start = self.raw.len() + 1;
            self.raw.push('#');
            self.raw.push_str(&frag);
            start
        });
    }
}

#[cfg(any(windows, test))]
pub(crate) struct QueryPairsMut<'a> {
    url: &'a mut Url,
    buffer: String,
}

#[cfg(any(windows, test))]
impl QueryPairsMut<'_> {
    pub(crate) fn append_pair(&mut self, name: &str, value: &str) -> &mut Self {
        if !self.buffer.is_empty() {
            self.buffer.push('&');
        }
        append_form_urlencoded(&mut self.buffer, name);
        self.buffer.push('=');
        append_form_urlencoded(&mut self.buffer, value);
        self
    }

    pub(crate) fn extend_pairs<I, K, V>(&mut self, iter: I) -> &mut Self
    where
        I: IntoIterator,
        I::Item: Borrow<(K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        for item in iter {
            let (name, value) = item.borrow();
            self.append_pair(name.as_ref(), value.as_ref());
        }
        self
    }
}

#[cfg(any(windows, test))]
impl Drop for QueryPairsMut<'_> {
    fn drop(&mut self) {
        if self.buffer.is_empty() && self.url.query_start.is_none() {
            return;
        }
        self.url.set_query(&self.buffer);
    }
}

#[cfg(test)]
pub(crate) fn parse_query_pairs(
    query: &[u8],
) -> impl Iterator<Item = (Cow<'_, str>, Cow<'_, str>)> {
    query
        .split(|&byte| byte == b'&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (key, value) = match part.iter().position(|&byte| byte == b'=') {
                Some(idx) => (&part[..idx], &part[idx + 1..]),
                None => (part, &[][..]),
            };
            (form_urlencoded_decode(key), form_urlencoded_decode(value))
        })
}

#[cfg(test)]
fn form_urlencoded_decode(input: &[u8]) -> Cow<'_, str> {
    if !input.iter().any(|&b| b == b'+' || b == b'%')
        && let Ok(text) = std::str::from_utf8(input)
    {
        return Cow::Borrowed(text);
    }
    let mut out = Vec::with_capacity(input.len());
    let mut idx = 0;
    while idx < input.len() {
        match input[idx] {
            b'+' => {
                out.push(b' ');
                idx += 1;
            }
            b'%' if idx + 2 < input.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(input[idx + 1]), hex_val(input[idx + 2])) {
                    out.push((hi << 4) | lo);
                    idx += 3;
                } else {
                    out.push(b'%');
                    idx += 1;
                }
            }
            byte => {
                out.push(byte);
                idx += 1;
            }
        }
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(any(windows, test))]
fn append_form_urlencoded(out: &mut String, input: &str) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &byte in input.as_bytes() {
        match byte {
            b' ' => out.push('+'),
            b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'*' | b'-' | b'.' | b'_' => {
                out.push(byte as char);
            }
            other => {
                out.push('%');
                out.push(HEX[(other >> 4) as usize] as char);
                out.push(HEX[(other & 0x0F) as usize] as char);
            }
        }
    }
}

#[cfg(test)]
fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

struct CrackedUrl {
    scheme: String,
    username: String,
    password: Option<String>,
    host: String,
    port: Option<u16>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

fn build_url(mut parts: CrackedUrl) -> Result<Url, UrlParseError> {
    parts.scheme.make_ascii_lowercase();
    if !matches!(parts.scheme.as_str(), "http" | "https") {
        return Err(UrlParseError);
    }
    parts.host.make_ascii_lowercase();
    if parts.host.is_empty()
        || parts.host.bytes().any(|b| {
            b <= b' ' || b == 0x7F || matches!(b, b'/' | b'\\' | b'@' | b'%' | b'?' | b'#')
        })
    {
        return Err(UrlParseError);
    }
    if parts.path.is_empty() {
        parts.path.push('/');
    } else if !parts.path.starts_with('/') {
        parts.path.insert(0, '/');
    }

    let mut raw = String::with_capacity(
        parts.scheme.len()
            + 3
            + parts.username.len()
            + parts.password.as_deref().map_or(0, |p| p.len() + 1)
            + 1
            + parts.host.len()
            + 6
            + parts.path.len()
            + parts.query.as_deref().map_or(0, |q| q.len() + 1)
            + parts.fragment.as_deref().map_or(0, |f| f.len() + 1),
    );
    raw.push_str(&parts.scheme);
    let scheme_end = raw.len();
    raw.push_str("://");

    let username_start = raw.len();
    raw.push_str(&parts.username);
    let username_end = raw.len();
    let (password_start, password_end) = match parts.password.as_deref() {
        Some(password) => {
            raw.push(':');
            let start = raw.len();
            raw.push_str(password);
            (Some(start), Some(raw.len()))
        }
        None => (None, None),
    };
    if !parts.username.is_empty() || parts.password.is_some() {
        raw.push('@');
    }

    let host_start = raw.len();
    raw.push_str(&parts.host);
    let host_end = raw.len();

    if let Some(port) = parts.port {
        raw.push(':');
        raw.push_str(&port.to_string());
    }

    let path_start = raw.len();
    raw.push_str(&parts.path);

    let query_start = parts.query.as_deref().map(|query| {
        let start = raw.len() + 1;
        raw.push('?');
        raw.push_str(query);
        start
    });
    let fragment_start = parts.fragment.as_deref().map(|fragment| {
        let start = raw.len() + 1;
        raw.push('#');
        raw.push_str(fragment);
        start
    });

    Ok(Url {
        raw,
        scheme_end,
        username_start,
        username_end,
        password_start,
        password_end,
        host_start,
        host_end,
        port: parts.port,
        path_start,
        query_start,
        fragment_start,
    })
}

#[cfg(windows)]
fn default_port(scheme: &str) -> u16 {
    if scheme == "https" { 443 } else { 80 }
}

fn split_scheme(input: &str) -> Result<(&str, &str), UrlParseError> {
    split_scheme_optional(input).ok_or(UrlParseError)
}

fn split_scheme_optional(input: &str) -> Option<(&str, &str)> {
    let colon = input.find(':')?;
    let scheme = &input[..colon];
    let mut bytes = scheme.bytes();
    let first = bytes.next()?;
    if !first.is_ascii_alphabetic()
        || !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }
    Some((scheme, &input[colon + 1..]))
}

/// 从原始 authority 中识别显式 `:port` 以及 userinfo 中是否出现密码分隔符 `:`。
fn parse_authority_meta(authority: &str) -> Result<(Option<u16>, bool), UrlParseError> {
    if authority.is_empty() || authority.contains('\\') {
        return Err(UrlParseError);
    }
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(idx) => (Some(&authority[..idx]), &authority[idx + 1..]),
        None => (None, authority),
    };
    let has_password_delim = userinfo.is_some_and(|info| info.contains(':'));
    let port_str = if let Some(rest) = hostport.strip_prefix('[') {
        let close = rest.find(']').ok_or(UrlParseError)?;
        if close == 0 {
            return Err(UrlParseError);
        }
        let after = &rest[close + 1..];
        if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':').ok_or(UrlParseError)?)
        }
    } else if let Some((_, after)) = hostport.split_once(':') {
        if after.contains(':') {
            return Err(UrlParseError);
        }
        Some(after)
    } else {
        None
    };

    let port = match port_str {
        None | Some("") => None,
        Some(digits) if digits.bytes().all(|b| b.is_ascii_digit()) => {
            let parsed = digits.parse::<u16>().map_err(|_| UrlParseError)?;
            if parsed == 0 {
                return Err(UrlParseError);
            }
            Some(parsed)
        }
        Some(_) => return Err(UrlParseError),
    };
    Ok((port, has_password_delim))
}

fn split_extra(input: &str) -> (&str, &str) {
    match input.find(['?', '#']) {
        Some(idx) => (&input[..idx], &input[idx..]),
        None => (input, ""),
    }
}

fn split_query_fragment(extra: &str) -> (Option<String>, Option<String>) {
    let (before_frag, fragment) = match extra.split_once('#') {
        Some((before, frag)) => (before, Some(frag.to_owned())),
        None => (extra, None),
    };
    let query = before_frag.strip_prefix('?').map(str::to_owned);
    (query, fragment)
}

#[cfg(windows)]
fn crack_with_winhttp(
    input: &str,
    explicit_port: Option<u16>,
    has_password_delim: bool,
) -> Result<CrackedUrl, UrlParseError> {
    use windows::Win32::Networking::WinHttp::{
        URL_COMPONENTS, WINHTTP_INTERNET_SCHEME_HTTP, WINHTTP_INTERNET_SCHEME_HTTPS,
        WinHttpCrackUrl,
    };
    use windows_core::PWSTR;

    let wide: Vec<u16> = input.encode_utf16().collect();
    if wide.is_empty() || wide.len() > u32::MAX as usize {
        return Err(UrlParseError);
    }

    let mut components = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszScheme: PWSTR::null(),
        dwSchemeLength: u32::MAX,
        lpszHostName: PWSTR::null(),
        dwHostNameLength: u32::MAX,
        lpszUserName: PWSTR::null(),
        dwUserNameLength: u32::MAX,
        lpszPassword: PWSTR::null(),
        dwPasswordLength: u32::MAX,
        lpszUrlPath: PWSTR::null(),
        dwUrlPathLength: u32::MAX,
        lpszExtraInfo: PWSTR::null(),
        dwExtraInfoLength: u32::MAX,
        ..Default::default()
    };

    // SAFETY: wide 切片在本次调用及后续 slice_component 提取期间保持不可变且存活；
    // 各 lpsz* 均为空且 dw*Length 非零，WinHttpCrackUrl 只回填指向 wide 内部的偏移指针和长度。
    unsafe { WinHttpCrackUrl(&wide, 0, &mut components) }.map_err(|_| UrlParseError)?;

    if components.nScheme != WINHTTP_INTERNET_SCHEME_HTTP
        && components.nScheme != WINHTTP_INTERNET_SCHEME_HTTPS
    {
        return Err(UrlParseError);
    }

    let scheme = slice_component(&wide, components.lpszScheme, components.dwSchemeLength)?;
    let host = slice_component(&wide, components.lpszHostName, components.dwHostNameLength)?;
    let username = slice_component(&wide, components.lpszUserName, components.dwUserNameLength)?;
    let password_raw =
        slice_component(&wide, components.lpszPassword, components.dwPasswordLength)?;
    let path = slice_component(&wide, components.lpszUrlPath, components.dwUrlPathLength)?;
    let extra = slice_component(
        &wide,
        components.lpszExtraInfo,
        components.dwExtraInfoLength,
    )?;

    let password = if has_password_delim || !password_raw.is_empty() {
        Some(password_raw)
    } else {
        None
    };
    let (query, fragment) = split_query_fragment(&extra);

    Ok(CrackedUrl {
        scheme,
        username,
        password,
        host,
        port: explicit_port,
        path,
        query,
        fragment,
    })
}

#[cfg(windows)]
fn slice_component(
    wide: &[u16],
    ptr: windows_core::PWSTR,
    len: u32,
) -> Result<String, UrlParseError> {
    if len == 0 || ptr.is_null() {
        return Ok(String::new());
    }
    let base = wide.as_ptr() as usize;
    let addr = ptr.0 as usize;
    let unit_size = std::mem::size_of::<u16>();
    if addr < base || !(addr - base).is_multiple_of(unit_size) {
        return Err(UrlParseError);
    }
    let offset = (addr - base) / unit_size;
    let len = len as usize;
    let end = offset.checked_add(len).ok_or(UrlParseError)?;
    let slice = wide.get(offset..end).ok_or(UrlParseError)?;
    String::from_utf16(slice).map_err(|_| UrlParseError)
}

#[cfg(not(windows))]
fn crack_pure(
    scheme: &str,
    authority: &str,
    tail: &str,
    explicit_port: Option<u16>,
    has_password_delim: bool,
) -> Result<CrackedUrl, UrlParseError> {
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(idx) => (Some(&authority[..idx]), &authority[idx + 1..]),
        None => (None, authority),
    };
    let (username, password) = match userinfo {
        Some(info) => match info.split_once(':') {
            Some((u, p)) => (u.to_owned(), Some(p.to_owned())),
            None => (info.to_owned(), has_password_delim.then(String::new)),
        },
        None => (String::new(), None),
    };
    let host = if let Some(rest) = hostport.strip_prefix('[') {
        let close = rest.find(']').ok_or(UrlParseError)?;
        &hostport[..=close + 1]
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    let (path, extra) = split_extra(tail);
    let (query, fragment) = split_query_fragment(extra);
    Ok(CrackedUrl {
        scheme: scheme.to_owned(),
        username,
        password,
        host: host.to_owned(),
        port: explicit_port,
        path: path.to_owned(),
        query,
        fragment,
    })
}

/// RFC 3986 §5.2.4 remove_dot_segments（保留路径中的双斜杠，兼容代理镜像路径）。
#[cfg(any(windows, test))]
fn remove_dot_segments(input: &str) -> String {
    let mut rest = input;
    let mut output = String::with_capacity(input.len());
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("../") {
            rest = after;
        } else if let Some(after) = rest.strip_prefix("./") {
            rest = after;
        } else if rest.starts_with("/./") {
            rest = &rest[2..];
        } else if rest == "/." {
            rest = "/";
        } else if rest.starts_with("/../") {
            rest = &rest[3..];
            pop_segment(&mut output);
        } else if rest == "/.." {
            rest = "/";
            pop_segment(&mut output);
        } else if rest == "." || rest == ".." {
            break;
        } else {
            let start = usize::from(rest.starts_with('/'));
            let end = rest[start..]
                .find('/')
                .map(|idx| start + idx)
                .unwrap_or(rest.len());
            output.push_str(&rest[..end]);
            rest = &rest[end..];
        }
    }
    if output.is_empty() {
        output.push('/');
    }
    output
}

#[cfg(any(windows, test))]
fn pop_segment(output: &mut String) {
    if let Some(idx) = output.rfind('/') {
        output.truncate(idx);
    } else {
        output.clear();
    }
}
