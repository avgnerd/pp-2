//! 프록시 설정 검사와 URL별 프록시 경로 판정.
//!
//! 설정에 저장한 직접 프록시 주소와 Windows Internet Settings의 수동 프록시
//! 값을 같은 규칙으로 해석해, 전송 클라이언트와 인증 창이 함께 쓸 경로를 정한다.
//! Windows 프록시 표기는 Chromium의 `net/proxy_resolution/proxy_config.cc`와
//! `net/proxy_resolution/win/proxy_config_service_win.cc` 해석을 따른다.

use std::fmt;
use std::net::Ipv6Addr;

use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::error::{EngineError, ErrorCode};

/// 프록시 선택 방식.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    /// 현재 사용자의 Windows 수동 프록시 설정을 따른다.
    #[default]
    System,
    /// 시스템 프록시와 환경 변수를 모두 무시하고 직접 연결한다.
    Direct,
    /// 직접 지정한 HTTP 프록시를 쓴다.
    Http,
    /// 직접 지정한 SOCKS5 프록시를 쓴다. 이름 풀이는 프록시에 맡긴다.
    Socks5,
}

/// 화면과 주고받는 프록시 설정.
///
/// `mode`가 `system` 또는 `direct`이면 `address`는 빈 문자열이다. 직접 지정한
/// 프록시의 `address`는 `호스트:포트` 또는 `[IPv6]:포트`이며 저장한 문자열을
/// 그대로 보존한다.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProxySettings {
    pub mode: ProxyMode,
    pub address: String,
}

impl fmt::Debug for ProxySettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let address = if self.address.contains('@') {
            "<redacted>"
        } else {
            self.address.as_str()
        };
        f.debug_struct("ProxySettings")
            .field("mode", &self.mode)
            .field("address", &address)
            .finish()
    }
}

/// 프록시 서버 연결 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProxyKind {
    /// HTTP 프록시. HTTPS 목적지에도 HTTP 프록시 연결을 쓴다.
    Http,
    /// SOCKS4 프록시. Windows `socks=` 항목의 기본 해석이다.
    Socks4,
    /// SOCKS5 프록시. 이름 풀이를 프록시에 맡긴다.
    Socks5,
}

impl ProxyKind {
    fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Socks4 | Self::Socks5 => 1080,
        }
    }
}

/// 정규화한 프록시 서버 주소.
///
/// `host`는 소문자 도메인·IPv4 주소 또는 대괄호를 포함한 IPv6 주소다.
/// `port`는 생략하지 않으며 사용자가 적은 포트(`1143`, `80`, `443`, `1080`)를
/// 기본 포트로 바꾸지 않는다.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProxyEndpoint {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
}

/// 한 URL에 대해 정한 네트워크 경로.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProxyRoute {
    Direct,
    Proxy(ProxyEndpoint),
}

/// Windows Internet Settings에서 읽은 현재 사용자의 수동 프록시 값.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SystemProxySettings {
    /// `ProxyEnable` 값이 0이 아니면 true다.
    pub enabled: bool,
    /// `ProxyServer` 원문.
    pub proxy_server: String,
    /// `ProxyOverride` 원문.
    pub proxy_override: String,
}

impl fmt::Debug for SystemProxySettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let proxy_server = if self.proxy_server.contains('@') {
            "<redacted>"
        } else {
            self.proxy_server.as_str()
        };
        f.debug_struct("SystemProxySettings")
            .field("enabled", &self.enabled)
            .field("proxy_server", &proxy_server)
            .field("proxy_override", &self.proxy_override)
            .finish()
    }
}

/// 설정과 Windows 프록시 값으로 URL별 경로를 정하는 해석기.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProxyResolver {
    mode: ResolverMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ResolverMode {
    Direct,
    Explicit(ProxyEndpoint),
    System(SystemRules),
}

impl ProxyResolver {
    /// 설정과 Windows 프록시 값을 해석한다.
    ///
    /// 직접 지정한 프록시 주소가 저장 검사와 같은 규칙을 통과하지 못하면 거부
    /// 한다. 오류 문구에는 주소나 계정 정보를 넣지 않는다. Windows 값은 해석할
    /// 수 없는 항목만 건너뛰며 거부하지 않는다.
    pub(crate) fn new(
        settings: &ProxySettings,
        system: &SystemProxySettings,
    ) -> Result<Self, EngineError> {
        let mode = match settings.mode {
            ProxyMode::System => {
                validate_proxy_settings(settings)?;
                let rules = SystemRules::parse(system);
                if rules.has_proxy() {
                    ResolverMode::System(rules)
                } else {
                    ResolverMode::Direct
                }
            }
            ProxyMode::Direct => {
                validate_proxy_settings(settings)?;
                ResolverMode::Direct
            }
            ProxyMode::Http => ResolverMode::Explicit(parse_user_proxy_endpoint(
                &settings.address,
                ProxyKind::Http,
            )?),
            ProxyMode::Socks5 => ResolverMode::Explicit(parse_user_proxy_endpoint(
                &settings.address,
                ProxyKind::Socks5,
            )?),
        };
        Ok(Self { mode })
    }

    /// 주어진 URL에 적용할 경로를 돌려준다.
    pub(crate) fn route_for(&self, url: &Url) -> ProxyRoute {
        match &self.mode {
            ResolverMode::Direct => ProxyRoute::Direct,
            ResolverMode::Explicit(endpoint) => ProxyRoute::Proxy(endpoint.clone()),
            ResolverMode::System(rules) => rules.route_for(url),
        }
    }

    /// 이 해석기가 고를 수 있는 프록시 호스트. SOCKS4 로컬 풀이에서 프록시
    /// 주소 자체의 이름은 기본 해석 결과를 그대로 써야 한다.
    pub(crate) fn proxy_hosts(&self) -> Vec<String> {
        self.endpoints()
            .map(|endpoint| endpoint.host.trim_matches(['[', ']']).to_ascii_lowercase())
            .collect()
    }

    /// 이 해석기가 SOCKS4 프록시를 고를 수 있는지.
    pub(crate) fn uses_socks4(&self) -> bool {
        self.endpoints()
            .any(|endpoint| endpoint.kind == ProxyKind::Socks4)
    }

    fn endpoints(&self) -> impl Iterator<Item = &ProxyEndpoint> + '_ {
        let endpoints: [Option<&ProxyEndpoint>; 4] = match &self.mode {
            ResolverMode::Direct => [None; 4],
            ResolverMode::Explicit(endpoint) => [Some(endpoint), None, None, None],
            ResolverMode::System(rules) => [
                rules.single.as_ref(),
                rules.http.as_ref(),
                rules.https.as_ref(),
                rules.socks.as_ref(),
            ],
        };
        endpoints.into_iter().flatten()
    }
}

/// 저장할 프록시 설정을 검사한다.
pub(crate) fn validate_proxy_settings(settings: &ProxySettings) -> Result<(), EngineError> {
    match settings.mode {
        ProxyMode::System | ProxyMode::Direct => {
            if settings.address.is_empty() {
                Ok(())
            } else {
                Err(proxy_address_invalid())
            }
        }
        ProxyMode::Http => {
            parse_user_proxy_endpoint(&settings.address, ProxyKind::Http).map(|_| ())
        }
        ProxyMode::Socks5 => {
            parse_user_proxy_endpoint(&settings.address, ProxyKind::Socks5).map(|_| ())
        }
    }
}

/// 현재 사용자의 Windows Internet Settings에서 수동 프록시 값을 읽는다.
///
/// 값이 없거나 프록시가 꺼져 있으면 수동 프록시가 꺼진 기본값을 돌려준다.
/// 레지스트리를 읽지 못하면 오류를 돌려준다. PAC과 자동 검색은 해석하지
/// 않으므로 이 값만 비어 있으면 직접 연결이다.
pub(crate) fn read_system_proxy_settings() -> Result<SystemProxySettings, String> {
    #[cfg(windows)]
    {
        read_windows_proxy_settings().map_err(|error| error.to_string())
    }
    #[cfg(not(windows))]
    {
        Ok(SystemProxySettings::default())
    }
}

/// 레지스트리 값 하나를 읽는 최소 경계. 시험은 가짜 구현으로 길이 변경과
/// 읽기 실패를 결정적으로 만든다.
#[cfg_attr(not(windows), allow(dead_code))]
trait RegistryValueReader {
    fn read_dword(&mut self, name: &str) -> Result<Option<u32>, RegistryReadFailure>;
    fn read_string_once(&mut self, name: &str) -> Result<Option<String>, RegistryReadFailure>;
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RegistryReadFailure {
    MoreData,
    Other,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl fmt::Display for RegistryReadFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MoreData => write!(f, "the registry value kept changing while it was read"),
            Self::Other => write!(f, "the registry value could not be read"),
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn read_string_value<R: RegistryValueReader>(
    reader: &mut R,
    name: &str,
) -> Result<Option<String>, RegistryReadFailure> {
    for _ in 0..8 {
        match reader.read_string_once(name) {
            Ok(value) => return Ok(value),
            Err(RegistryReadFailure::MoreData) => continue,
            Err(error) => return Err(error),
        }
    }
    Err(RegistryReadFailure::MoreData)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn read_proxy_settings_with<R: RegistryValueReader>(
    reader: &mut R,
) -> Result<SystemProxySettings, RegistryReadFailure> {
    let enabled = reader
        .read_dword("ProxyEnable")?
        .is_some_and(|value| value != 0);
    if !enabled {
        return Ok(SystemProxySettings::default());
    }
    let proxy_server = read_string_value(reader, "ProxyServer")?.unwrap_or_default();
    let proxy_override = read_string_value(reader, "ProxyOverride")?.unwrap_or_default();
    Ok(SystemProxySettings {
        enabled: true,
        proxy_server,
        proxy_override,
    })
}

#[cfg(windows)]
struct WindowsRegistryReader {
    key: windows_sys::Win32::System::Registry::HKEY,
    subkey: Vec<u16>,
}

#[cfg(windows)]
impl RegistryValueReader for WindowsRegistryReader {
    fn read_dword(&mut self, name: &str) -> Result<Option<u32>, RegistryReadFailure> {
        read_reg_dword(self.key, &self.subkey, name)
    }

    fn read_string_once(&mut self, name: &str) -> Result<Option<String>, RegistryReadFailure> {
        read_reg_string(self.key, &self.subkey, name)
    }
}

#[cfg(windows)]
fn read_windows_proxy_settings() -> Result<SystemProxySettings, RegistryReadFailure> {
    use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;

    let mut reader = WindowsRegistryReader {
        key: HKEY_CURRENT_USER,
        subkey: wide_string(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings"),
    };
    read_proxy_settings_with(&mut reader)
}

#[cfg(windows)]
fn wide_string(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn read_reg_dword(
    key: windows_sys::Win32::System::Registry::HKEY,
    subkey: &[u16],
    value_name: &str,
) -> Result<Option<u32>, RegistryReadFailure> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_DWORD};

    let name = wide_string(value_name);
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: `subkey`와 `name`은 NUL로 끝나는 UTF-16 배열이고, `value`는
    // `size` 바이트만큼의 쓰기 가능한 DWORD 자리다.
    let status = unsafe {
        RegGetValueW(
            key,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast::<c_void>(),
            &mut size,
        )
    };
    if status == 0 {
        if size == std::mem::size_of::<u32>() as u32 {
            Ok(Some(value))
        } else {
            Err(RegistryReadFailure::Other)
        }
    } else if status == ERROR_FILE_NOT_FOUND {
        Ok(None)
    } else {
        Err(RegistryReadFailure::Other)
    }
}

#[cfg(windows)]
fn read_reg_string(
    key: windows_sys::Win32::System::Registry::HKEY,
    subkey: &[u16],
    value_name: &str,
) -> Result<Option<String>, RegistryReadFailure> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA};
    use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};

    let name = wide_string(value_name);
    let mut size: u32 = 0;
    // SAFETY: 크기 조회는 `name`과 `subkey`가 살아 있는 동안 null 버퍼로
    // 호출한다.
    let status = unsafe {
        RegGetValueW(
            key,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != 0 {
        return Err(RegistryReadFailure::Other);
    }
    if size == 0 {
        return Ok(None);
    }
    let mut buffer = vec![0u8; size as usize];
    // SAFETY: `buffer`는 `size` 바이트 이상이고, 두 번째 호출은 같은 이름의
    // 문자열을 `buffer`에 UTF-16LE 바이트로 쓴다.
    let mut actual = size;
    let status = unsafe {
        RegGetValueW(
            key,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast::<c_void>(),
            &mut actual,
        )
    };
    if status == ERROR_MORE_DATA {
        return Err(RegistryReadFailure::MoreData);
    }
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if status != 0 {
        return Err(RegistryReadFailure::Other);
    }
    let bytes = &buffer[..(actual as usize).min(buffer.len())];
    let words: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|word| *word != 0)
        .collect();
    Ok(Some(String::from_utf16_lossy(&words)))
}

fn proxy_address_invalid() -> EngineError {
    EngineError::new(
        ErrorCode::ProxyAddressInvalid,
        "The proxy address must be host:port or [IPv6]:port without spaces, quotes, separators, or a path.",
    )
}

fn proxy_port_invalid() -> EngineError {
    EngineError::new(
        ErrorCode::ProxyPortInvalid,
        "The proxy port must be a number between 1 and 65535.",
    )
}

fn proxy_credentials_unsupported() -> EngineError {
    EngineError::new(
        ErrorCode::ProxyCredentialsUnsupported,
        "Proxy addresses with credentials are not supported; enter only the host and port.",
    )
}

fn parse_user_proxy_endpoint(address: &str, kind: ProxyKind) -> Result<ProxyEndpoint, EngineError> {
    if address.contains('@') {
        return Err(proxy_credentials_unsupported());
    }
    if address.is_empty() || has_forbidden_address_character(address) {
        return Err(proxy_address_invalid());
    }
    if let Some(rest) = address.strip_prefix('[') {
        let (inside, after) = rest.split_once(']').ok_or_else(proxy_address_invalid)?;
        let ip: Ipv6Addr = inside.parse().map_err(|_| proxy_address_invalid())?;
        if after.is_empty() {
            return Err(proxy_port_invalid());
        }
        let port_text = after.strip_prefix(':').ok_or_else(proxy_address_invalid)?;
        let port = parse_required_port(port_text)?;
        return Ok(ProxyEndpoint {
            kind,
            host: format!("[{ip}]"),
            port,
        });
    }
    let colon_count = address.matches(':').count();
    if colon_count == 0 {
        return Err(proxy_port_invalid());
    }
    if colon_count > 1 {
        return Err(proxy_address_invalid());
    }
    let (host, port_text) = address.split_once(':').expect("one colon was counted");
    if host.contains('[') || host.contains(']') {
        return Err(proxy_address_invalid());
    }
    let host = canonical_host(host).ok_or_else(proxy_address_invalid)?;
    let port = parse_required_port(port_text)?;
    Ok(ProxyEndpoint { kind, host, port })
}

fn has_forbidden_address_character(address: &str) -> bool {
    !address.chars().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | ':' | '[' | ']')
    })
}

fn parse_port(text: &str) -> Option<u16> {
    if text.is_empty() || text.len() > 5 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let port: u32 = text.parse().ok()?;
    (1..=65535).contains(&port).then_some(port as u16)
}

fn parse_required_port(text: &str) -> Result<u16, EngineError> {
    parse_port(text).ok_or_else(proxy_port_invalid)
}

fn canonical_host(host: &str) -> Option<String> {
    if host.is_empty() || host.len() > 253 || !host.is_ascii() {
        return None;
    }
    for label in host.split('.') {
        if label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return None;
        }
    }
    let lowered = host.to_ascii_lowercase();
    let parsed = Url::parse(&format!("http://{lowered}:80")).ok()?;
    match parsed.host()? {
        Host::Domain(domain) => Some(domain.to_string()),
        Host::Ipv4(address) => Some(address.to_string()),
        Host::Ipv6(_) => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct SystemRules {
    single: Option<ProxyEndpoint>,
    http: Option<ProxyEndpoint>,
    https: Option<ProxyEndpoint>,
    socks: Option<ProxyEndpoint>,
    bypass: Vec<BypassRule>,
}

impl SystemRules {
    fn parse(system: &SystemProxySettings) -> Self {
        if !system.enabled {
            return Self::default();
        }
        let mut rules = Self {
            bypass: parse_bypass_rules(&system.proxy_override),
            ..Self::default()
        };
        let mut per_scheme = false;
        for raw_entry in system.proxy_server.split(';') {
            let entry = raw_entry.trim();
            if entry.is_empty() {
                continue;
            }
            if let Some((raw_scheme, value)) = entry.split_once('=') {
                per_scheme = true;
                let scheme = raw_scheme.trim().to_ascii_lowercase();
                match scheme.as_str() {
                    "http" => {
                        set_if_empty(&mut rules.http, parse_proxy_list(value, ProxyKind::Http))
                    }
                    "https" => {
                        set_if_empty(&mut rules.https, parse_proxy_list(value, ProxyKind::Http))
                    }
                    "socks" => {
                        set_if_empty(&mut rules.socks, parse_proxy_list(value, ProxyKind::Socks4))
                    }
                    _ => {}
                }
            } else {
                if per_scheme {
                    continue;
                }
                // Chromium: 첫 항목에 종류가 없으면 모든 URL에 적용하고 뒤를 무시한다.
                rules.single = parse_proxy_list(entry, ProxyKind::Http);
                break;
            }
        }
        rules
    }

    fn route_for(&self, url: &Url) -> ProxyRoute {
        if self.bypass_matches(url) {
            return ProxyRoute::Direct;
        }
        let selected = self.single.as_ref().or_else(|| match url.scheme() {
            "http" => self.http.as_ref().or(self.socks.as_ref()),
            "https" => self.https.as_ref().or(self.socks.as_ref()),
            _ => self.socks.as_ref(),
        });
        match selected {
            Some(endpoint) => ProxyRoute::Proxy(endpoint.clone()),
            None => ProxyRoute::Direct,
        }
    }

    fn has_proxy(&self) -> bool {
        self.single.is_some() || self.http.is_some() || self.https.is_some() || self.socks.is_some()
    }

    fn bypass_matches(&self, url: &Url) -> bool {
        let host = url_host(url);
        for rule in &self.bypass {
            match rule {
                BypassRule::Local => {
                    if matches!(url.host(), Some(Host::Domain(domain)) if !domain.contains('.')) {
                        return true;
                    }
                }
                BypassRule::Pattern {
                    scheme,
                    host_pattern,
                    port,
                } => {
                    if let Some(scheme) = scheme {
                        if !scheme.eq_ignore_ascii_case(url.scheme()) {
                            continue;
                        }
                    }
                    if let Some(port) = port {
                        if url.port_or_known_default() != Some(*port) {
                            continue;
                        }
                    }
                    if wildcard_match(host_pattern, &host) {
                        return true;
                    }
                }
            }
        }
        implicit_bypass(url)
    }
}

fn set_if_empty(slot: &mut Option<ProxyEndpoint>, value: Option<ProxyEndpoint>) {
    if slot.is_none() {
        *slot = value;
    }
}

fn parse_proxy_list(value: &str, default_kind: ProxyKind) -> Option<ProxyEndpoint> {
    value
        .split(',')
        .find_map(|raw| parse_system_proxy_token(raw.trim(), default_kind))
}

fn parse_system_proxy_token(token: &str, default_kind: ProxyKind) -> Option<ProxyEndpoint> {
    let token = token.trim();
    if token.is_empty() || token.contains('@') {
        return None;
    }
    let (kind, authority) = if let Some(index) = token.find("://") {
        let scheme = token[..index].trim().to_ascii_lowercase();
        // Chromium: URI에 적은 `socks://`는 SOCKS5이고, `socks=` 항목의 기본
        // 종류만 SOCKS4다. 여기서는 명시한 URI 종류만 받는다(`https://` 프록시
        // 표기는 지원 범위 밖이라 건너뛴다).
        let kind = match scheme.as_str() {
            "http" => ProxyKind::Http,
            "socks4" => ProxyKind::Socks4,
            "socks5" | "socks" => ProxyKind::Socks5,
            _ => return None,
        };
        (kind, &token[index + 3..])
    } else {
        (default_kind, token)
    };
    let authority = authority.trim();
    if authority.is_empty() || has_forbidden_address_character(authority) {
        return None;
    }
    let default_port = kind.default_port();
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        let ip: Ipv6Addr = inside.parse().ok()?;
        let port = if after.is_empty() {
            default_port
        } else {
            let port_text = after.strip_prefix(':')?;
            if port_text.is_empty() {
                default_port
            } else {
                parse_port(port_text)?
            }
        };
        (format!("[{ip}]"), port)
    } else {
        let colon_count = authority.matches(':').count();
        if colon_count == 0 {
            (canonical_host(authority)?, default_port)
        } else if colon_count == 1 {
            let (host, port_text) = authority.split_once(':').expect("one colon was counted");
            let host = canonical_host(host)?;
            let port = if port_text.is_empty() {
                default_port
            } else {
                parse_port(port_text)?
            };
            (host, port)
        } else {
            let ip: Ipv6Addr = authority.parse().ok()?;
            (format!("[{ip}]"), default_port)
        }
    };
    Some(ProxyEndpoint { kind, host, port })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BypassRule {
    Local,
    Pattern {
        scheme: Option<String>,
        host_pattern: String,
        port: Option<u16>,
    },
}

fn parse_bypass_rules(raw: &str) -> Vec<BypassRule> {
    raw.split(|character: char| {
        character == ';' || character == ',' || character.is_ascii_whitespace()
    })
    .filter_map(parse_bypass_rule)
    .collect()
}

fn parse_bypass_rule(raw: &str) -> Option<BypassRule> {
    let token = raw.trim();
    if token.is_empty() {
        return None;
    }
    if token.eq_ignore_ascii_case("<local>") {
        return Some(BypassRule::Local);
    }
    if token.starts_with('<') {
        return None;
    }
    let (scheme, rest) = match token.find("://") {
        Some(index) => {
            let scheme = &token[..index];
            if scheme.is_empty() {
                return None;
            }
            (Some(scheme.to_ascii_lowercase()), &token[index + 3..])
        }
        None => (None, token),
    };
    if rest.is_empty() || rest.contains('/') {
        return None;
    }
    let (host_pattern, port) = if let Some(after_bracket) = rest.strip_prefix('[') {
        let (inside, after) = after_bracket.split_once(']')?;
        let ip: Ipv6Addr = inside.parse().ok()?;
        let port = if after.is_empty() {
            None
        } else {
            let port_text = after.strip_prefix(':')?;
            Some(parse_port(port_text)?)
        };
        (format!("[{ip}]"), port)
    } else {
        let colon_count = rest.matches(':').count();
        if colon_count > 1 {
            let ip: Ipv6Addr = rest.parse().ok()?;
            (format!("[{ip}]"), None)
        } else if colon_count == 1 {
            let (host, port_text) = rest.split_once(':').expect("one colon was counted");
            let host_pattern = normalize_bypass_host_pattern(host)?;
            (host_pattern, Some(parse_port(port_text)?))
        } else {
            (normalize_bypass_host_pattern(rest)?, None)
        }
    };
    Some(BypassRule::Pattern {
        scheme,
        host_pattern,
        port,
    })
}

fn normalize_bypass_host_pattern(host: &str) -> Option<String> {
    if host.is_empty() {
        return None;
    }
    if !host.chars().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '*' | '?' | '.' | '-' | '_')
    }) {
        return None;
    }
    let lowered = host.to_ascii_lowercase();
    // Chromium은 점으로 시작하는 항목을 `*.` 패턴으로 바꾼다.
    if lowered.starts_with('.') {
        Some(format!("*{lowered}"))
    } else {
        Some(lowered)
    }
}

fn url_host(url: &Url) -> String {
    match url.host() {
        Some(Host::Domain(domain)) => domain.to_ascii_lowercase(),
        Some(Host::Ipv4(address)) => address.to_string(),
        Some(Host::Ipv6(address)) => format!("[{address}]"),
        None => String::new(),
    }
}

fn implicit_bypass(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            domain == "localhost" || domain.ends_with(".localhost") || domain == "loopback"
        }
        Some(Host::Ipv4(address)) => {
            address.is_loopback() || address.is_link_local() || address.is_unspecified()
        }
        Some(Host::Ipv6(address)) => {
            address.is_loopback()
                || address.is_unspecified()
                || (address.segments()[0] & 0xffc0) == 0xfe80
                || address.to_ipv4_mapped().is_some_and(|mapped| {
                    mapped.is_loopback() || mapped.is_link_local() || mapped.is_unspecified()
                })
        }
        None => false,
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern = pattern.as_bytes();
    let text = text.as_bytes();
    let (mut pattern_index, mut text_index) = (0, 0);
    let mut star_index = None;
    let mut star_text_index = 0;
    while text_index < text.len() {
        if pattern_index < pattern.len()
            && (pattern[pattern_index] == b'?'
                || pattern[pattern_index].eq_ignore_ascii_case(&text[text_index]))
        {
            pattern_index += 1;
            text_index += 1;
        } else if pattern_index < pattern.len() && pattern[pattern_index] == b'*' {
            star_index = Some(pattern_index);
            pattern_index += 1;
            star_text_index = text_index;
        } else if let Some(star) = star_index {
            pattern_index = star + 1;
            star_text_index += 1;
            text_index = star_text_index;
        } else {
            return false;
        }
    }
    while pattern_index < pattern.len() && pattern[pattern_index] == b'*' {
        pattern_index += 1;
    }
    pattern_index == pattern.len()
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};

    use super::*;

    fn settings(mode: ProxyMode, address: &str) -> ProxySettings {
        ProxySettings {
            mode,
            address: address.to_string(),
        }
    }

    fn system(proxy_server: &str, proxy_override: &str) -> SystemProxySettings {
        SystemProxySettings {
            enabled: true,
            proxy_server: proxy_server.to_string(),
            proxy_override: proxy_override.to_string(),
        }
    }

    fn route(settings: &ProxySettings, system: &SystemProxySettings, url: &str) -> ProxyRoute {
        ProxyResolver::new(settings, system)
            .expect("valid resolver settings")
            .route_for(&Url::parse(url).expect("valid URL"))
    }

    fn endpoint(kind: ProxyKind, host: &str, port: u16) -> ProxyRoute {
        ProxyRoute::Proxy(ProxyEndpoint {
            kind,
            host: host.to_string(),
            port,
        })
    }

    struct ScriptedRegistry {
        dwords: VecDeque<Result<Option<u32>, RegistryReadFailure>>,
        strings: HashMap<&'static str, VecDeque<Result<Option<String>, RegistryReadFailure>>>,
    }

    impl ScriptedRegistry {
        fn new() -> Self {
            Self {
                dwords: VecDeque::new(),
                strings: HashMap::new(),
            }
        }
    }

    impl RegistryValueReader for ScriptedRegistry {
        fn read_dword(&mut self, _name: &str) -> Result<Option<u32>, RegistryReadFailure> {
            self.dwords.pop_front().unwrap_or(Ok(None))
        }

        fn read_string_once(&mut self, name: &str) -> Result<Option<String>, RegistryReadFailure> {
            self.strings
                .get_mut(name)
                .and_then(VecDeque::pop_front)
                .unwrap_or(Ok(None))
        }
    }

    #[test]
    fn registry_string_length_change_is_retried_until_the_value_is_read() {
        let mut registry = ScriptedRegistry::new();
        registry.dwords.push_back(Ok(Some(1)));
        registry.strings.insert(
            "ProxyServer",
            VecDeque::from([
                Err(RegistryReadFailure::MoreData),
                Ok(Some("proxy.example:8080".to_string())),
            ]),
        );
        registry
            .strings
            .insert("ProxyOverride", VecDeque::from([Ok(Some(String::new()))]));
        let settings = read_proxy_settings_with(&mut registry)
            .expect("길이가 바뀐 문자열은 다시 읽어 성공해야 한다");
        assert!(settings.enabled);
        assert_eq!(settings.proxy_server, "proxy.example:8080");
        assert!(
            registry
                .strings
                .get("ProxyServer")
                .is_some_and(VecDeque::is_empty),
            "두 번째 읽기에서 값을 얻어야 한다"
        );
    }

    #[test]
    fn registry_read_failure_is_reported_instead_of_disabled() {
        let mut registry = ScriptedRegistry::new();
        registry.dwords.push_back(Err(RegistryReadFailure::Other));
        assert!(
            read_proxy_settings_with(&mut registry).is_err(),
            "읽기 실패를 프록시 꺼짐으로 바꾸면 안 된다"
        );
    }

    #[test]
    fn missing_or_disabled_registry_values_keep_the_direct_default() {
        for dword in [Ok(None), Ok(Some(0))] {
            let mut registry = ScriptedRegistry::new();
            registry.dwords.push_back(dword);
            let settings =
                read_proxy_settings_with(&mut registry).expect("없거나 꺼진 값은 기본값이다");
            assert_eq!(settings, SystemProxySettings::default());
        }
    }

    #[test]
    fn default_proxy_settings_choose_the_system_proxy() {
        assert_eq!(ProxySettings::default().mode, ProxyMode::System);
        assert_eq!(ProxySettings::default().address, "");
        assert_eq!(
            serde_json::to_value(ProxySettings::default()).expect("serialize proxy settings"),
            serde_json::json!({"mode": "system", "address": ""})
        );
    }

    #[test]
    fn explicit_proxy_modes_route_every_url_and_preserve_the_port() {
        let disabled = SystemProxySettings::default();
        assert_eq!(
            route(
                &settings(ProxyMode::Direct, ""),
                &system("system.proxy:8080", ""),
                "https://example.com/article"
            ),
            ProxyRoute::Direct
        );
        assert_eq!(
            route(
                &settings(ProxyMode::Http, "proxy.example:80"),
                &disabled,
                "https://example.com/article"
            ),
            endpoint(ProxyKind::Http, "proxy.example", 80)
        );
        assert_eq!(
            route(
                &settings(ProxyMode::Http, "proxy.example:443"),
                &disabled,
                "http://example.com/article"
            ),
            endpoint(ProxyKind::Http, "proxy.example", 443)
        );
        assert_eq!(
            route(
                &settings(ProxyMode::Socks5, "[2001:db8::1]:1080"),
                &disabled,
                "http://localhost/article"
            ),
            endpoint(ProxyKind::Socks5, "[2001:db8::1]", 1080),
            "직접 지정한 SOCKS5는 이름 풀이를 프록시에 맡기고 예외 목록 없이 모든 URL에 쓴다"
        );
        assert_eq!(
            ProxySettings {
                mode: ProxyMode::Http,
                address: "Proxy.Example:80".to_string()
            }
            .address,
            "Proxy.Example:80",
            "저장한 주소 문자열은 바꾸지 않는다"
        );
    }

    #[test]
    fn system_single_and_per_scheme_values_follow_chromium_rules() {
        let disabled = SystemProxySettings::default();
        // Chromium `proxy_config_service_win_unittest.cc`: 포트가 없는 단일 값은
        // HTTP 프록시 기본 포트 80을 쓴다.
        for url in ["http://example.com/article", "https://example.com/article"] {
            assert_eq!(
                route(
                    &settings(ProxyMode::System, ""),
                    &system("proxy.example", ""),
                    url
                ),
                endpoint(ProxyKind::Http, "proxy.example", 80)
            );
        }
        // Chromium `proxy_config.h`: `https=`는 HTTPS 목적지에 쓸 프록시이고,
        // 프록시 자체의 기본 종류는 HTTP다(`https://` 프록시가 아니다).
        let per_scheme = system("http=http.proxy:80;https=https.proxy:443", "");
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &per_scheme,
                "http://example.com/article"
            ),
            endpoint(ProxyKind::Http, "http.proxy", 80)
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &per_scheme,
                "https://example.com/article"
            ),
            endpoint(ProxyKind::Http, "https.proxy", 443)
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &system("http=only-http:3128", ""),
                "https://example.com/article"
            ),
            ProxyRoute::Direct,
            "종류별 값에 HTTPS 항목이 없고 socks 대체 항목도 없으면 직접 연결한다"
        );
        // Chromium `proxy_config.h`와 `proxy_config_service_win_unittest.cc`:
        // `socks=`의 기본 종류는 SOCKS4이고, 명시한 `socks5://`만 SOCKS5다.
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &system("socks=127.0.0.1:1080", ""),
                "https://example.com/article"
            ),
            endpoint(ProxyKind::Socks4, "127.0.0.1", 1080)
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &system("socks=socks5://127.0.0.1:1080", ""),
                "https://example.com/article"
            ),
            endpoint(ProxyKind::Socks5, "127.0.0.1", 1080)
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &system("socks5://127.0.0.1:1080", ""),
                "http://example.com/article"
            ),
            endpoint(ProxyKind::Socks5, "127.0.0.1", 1080)
        );
        // `socks=`는 명시하지 않은 URL 종류의 대체 프록시다.
        let fallback = system("socks=127.0.0.1:1080;http=http.proxy:8080", "");
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &fallback,
                "http://example.com/article"
            ),
            endpoint(ProxyKind::Http, "http.proxy", 8080)
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &fallback,
                "https://example.com/article"
            ),
            endpoint(ProxyKind::Socks4, "127.0.0.1", 1080)
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &disabled,
                "https://example.com/article"
            ),
            ProxyRoute::Direct
        );
    }

    #[test]
    fn system_parser_skips_unknown_or_malformed_entries_without_dropping_the_rest() {
        let disabled = SystemProxySettings::default();
        let mixed = system(
            "ftp=ignored:21;http=bad host:80;https=good.proxy:443;socks=bad:99999",
            "",
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &mixed,
                "http://example.com/article"
            ),
            ProxyRoute::Direct
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &mixed,
                "https://example.com/article"
            ),
            endpoint(ProxyKind::Http, "good.proxy", 443)
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &system(";http=good.proxy:80;", ""),
                "http://example.com/article"
            ),
            endpoint(ProxyKind::Http, "good.proxy", 80)
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &system("http=good.proxy:80;https=good.proxy:443;garbage", ""),
                "https://example.com/article"
            ),
            endpoint(ProxyKind::Http, "good.proxy", 443),
            "종류가 붙은 항목 뒤의 종류 없는 항목은 Chromium처럼 무시한다"
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &SystemProxySettings {
                    enabled: false,
                    proxy_server: "proxy.example:8080".to_string(),
                    proxy_override: String::new(),
                },
                "https://example.com/article"
            ),
            ProxyRoute::Direct
        );
        let bad_numeric = system("http=999.999.999.999:8080;https=good.proxy:443", "");
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &bad_numeric,
                "http://example.com/article"
            ),
            ProxyRoute::Direct,
            "전송 URL을 만들 수 없는 Windows 프록시 항목은 건너뛴다"
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &bad_numeric,
                "https://example.com/article"
            ),
            endpoint(ProxyKind::Http, "good.proxy", 443),
            "잘못된 항목 하나가 같은 값의 다른 항목을 버리지 않는다"
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &disabled,
                "https://example.com/article"
            ),
            ProxyRoute::Direct
        );
    }

    #[test]
    fn proxy_override_matches_chromium_bypass_rules() {
        let configured = system(
            "proxy.example:8080",
            "*.internal.example;<local>;198.51.100.*;example.org:8443",
        );
        for url in [
            "https://api.internal.example/article",
            "http://intranet/article",
            "http://198.51.100.7/article",
            "https://example.org:8443/article",
            "http://localhost:8080/article",
            "http://127.0.0.1/article",
            "http://[::1]/article",
        ] {
            assert_eq!(
                route(&settings(ProxyMode::System, ""), &configured, url),
                ProxyRoute::Direct,
                "{url}는 Chromium 예외 규칙 또는 기본 loopback 규칙으로 직접 연결한다"
            );
        }
        assert!(
            matches!(
                route(
                    &settings(ProxyMode::System, ""),
                    &configured,
                    "http://10.0.0.1/article"
                ),
                ProxyRoute::Proxy(_)
            ),
            "<local>은 점이 없는 이름만 예외로 두고 IP 주소는 예외로 두지 않는다"
        );
        assert!(matches!(
            route(
                &settings(ProxyMode::System, ""),
                &configured,
                "https://example.com/article"
            ),
            ProxyRoute::Proxy(_)
        ));
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &system("proxy.example:8080", "*"),
                "https://example.com/article"
            ),
            ProxyRoute::Direct
        );
        assert_eq!(
            route(
                &settings(ProxyMode::System, ""),
                &system("proxy.example:8080", "example.com; other.example"),
                "https://example.com/article"
            ),
            ProxyRoute::Direct
        );
    }

    #[test]
    fn resolver_validation_rejects_unsafe_invalid_and_credentialed_addresses_without_echoing_them()
    {
        let disabled = SystemProxySettings::default();
        for (address, code) in [
            ("", ErrorCode::ProxyAddressInvalid),
            (" proxy.example:8080", ErrorCode::ProxyAddressInvalid),
            ("proxy.example:8080 ", ErrorCode::ProxyAddressInvalid),
            ("\"proxy.example\":8080", ErrorCode::ProxyAddressInvalid),
            ("'proxy.example':8080", ErrorCode::ProxyAddressInvalid),
            (
                "proxy.example:8080;--no-proxy-server",
                ErrorCode::ProxyAddressInvalid,
            ),
            (
                "proxy.example:8080;http=other.example:80",
                ErrorCode::ProxyAddressInvalid,
            ),
            (
                "proxy.example:8080,other.example:80",
                ErrorCode::ProxyAddressInvalid,
            ),
            ("proxy.example:8080/path", ErrorCode::ProxyAddressInvalid),
            ("http://proxy.example:8080", ErrorCode::ProxyAddressInvalid),
            (":8080", ErrorCode::ProxyAddressInvalid),
            ("[::1", ErrorCode::ProxyAddressInvalid),
            ("proxy.example", ErrorCode::ProxyPortInvalid),
            ("proxy.example:", ErrorCode::ProxyPortInvalid),
            ("proxy.example:0", ErrorCode::ProxyPortInvalid),
            ("proxy.example:65536", ErrorCode::ProxyPortInvalid),
            ("proxy.example:notaport", ErrorCode::ProxyPortInvalid),
            ("[::1]", ErrorCode::ProxyPortInvalid),
            ("999.999.999.999:8080", ErrorCode::ProxyAddressInvalid),
            ("256.0.0.1:8080", ErrorCode::ProxyAddressInvalid),
            ("1.2.3.4.5:8080", ErrorCode::ProxyAddressInvalid),
            (
                "user:secret@proxy.example:8080",
                ErrorCode::ProxyCredentialsUnsupported,
            ),
            (
                "user@proxy.example:8080",
                ErrorCode::ProxyCredentialsUnsupported,
            ),
            (
                "http://user:secret@proxy.example:8080",
                ErrorCode::ProxyCredentialsUnsupported,
            ),
        ] {
            for mode in [ProxyMode::Http, ProxyMode::Socks5] {
                let invalid = settings(mode, address);
                let error = ProxyResolver::new(&invalid, &disabled)
                    .expect_err("invalid proxy address must be rejected");
                assert_eq!(error.code, code, "{address:?}: {error:?}");
                let rendered = format!("{error} {error:?}");
                assert!(
                    (address.is_empty() || !rendered.contains(address))
                        && !rendered.contains("secret"),
                    "error must not echo the proxy address or credentials: {rendered}"
                );
            }
        }
        let error = ProxyResolver::new(&settings(ProxyMode::System, "proxy.example:80"), &disabled)
            .expect_err("system mode requires an empty address");
        assert_eq!(error.code, ErrorCode::ProxyAddressInvalid);
        let error = ProxyResolver::new(&settings(ProxyMode::Direct, "proxy.example:80"), &disabled)
            .expect_err("direct mode requires an empty address");
        assert_eq!(error.code, ErrorCode::ProxyAddressInvalid);
    }

    #[test]
    fn equal_routes_compare_endpoints_after_host_normalization() {
        let system_single = SystemProxySettings {
            enabled: true,
            proxy_server: "Proxy.Example:80".to_string(),
            proxy_override: String::new(),
        };
        let explicit = settings(ProxyMode::Http, "proxy.example:80");
        let resolver = ProxyResolver::new(&explicit, &SystemProxySettings::default())
            .expect("valid explicit resolver");
        let system_resolver = ProxyResolver::new(&settings(ProxyMode::System, ""), &system_single)
            .expect("valid system resolver");
        let url = Url::parse("https://example.com/article").expect("valid URL");
        assert_eq!(resolver.route_for(&url), system_resolver.route_for(&url));
        let other = settings(ProxyMode::Http, "proxy.example:8080");
        let other_resolver =
            ProxyResolver::new(&other, &SystemProxySettings::default()).expect("valid resolver");
        assert_ne!(resolver.route_for(&url), other_resolver.route_for(&url));
        assert_eq!(
            ProxyRoute::Direct,
            ProxyResolver::new(
                &settings(ProxyMode::Direct, ""),
                &SystemProxySettings::default()
            )
            .expect("valid direct resolver")
            .route_for(&url)
        );
    }

    #[test]
    fn numeric_host_forms_canonicalize_to_the_same_proxy_address() {
        let disabled = SystemProxySettings::default();
        for address in [
            "0x7f.1:8080",
            "127.1:8080",
            "2130706433:8080",
            "127.0.0.1:8080",
        ] {
            assert_eq!(
                route(
                    &settings(ProxyMode::Http, address),
                    &disabled,
                    "https://example.com/article"
                ),
                endpoint(ProxyKind::Http, "127.0.0.1", 8080),
                "직접 지정한 숫자 호스트 {address}는 전송과 브라우저 인자에서 같은 주소여야 한다"
            );
        }
        for token in ["0x7f.1:8080", "127.1:8080", "2130706433:8080"] {
            assert_eq!(
                route(
                    &settings(ProxyMode::System, ""),
                    &system(token, ""),
                    "https://example.com/article"
                ),
                endpoint(ProxyKind::Http, "127.0.0.1", 8080),
                "Windows 숫자 호스트 {token}도 같은 주소로 정규화해야 한다"
            );
        }
    }
}
