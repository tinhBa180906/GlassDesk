//! Native Windows WinHTTP HTTPS-only client (`ADR-006`, `ADR-002`).
//!
//! Zero external async/HTTP/TLS crates (`tokio`, `reqwest`, `rustls`); uses built-in
//! `Win32_Networking_WinHttp` with automatic system proxy support, strict `https://`
//! enforcement, explicit timeouts, RAII `OwnedHinternet` cleanup, and a `512 KB` cap.

use std::ffi::c_void;
use std::mem::size_of;

use glassdesk_core::DomainError;
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::{PCWSTR, w};

/// Maximum permitted HTTP response body size (`512 KB`).
pub const MAX_HTTP_RESPONSE_BYTES: usize = 512 * 1024;

/// Default WinHTTP connect/send/receive timeout in milliseconds (`8 seconds`).
pub const DEFAULT_HTTP_TIMEOUT_MS: u32 = 8_000;

/// Parsed components of a validated `https://` URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHttpsUrl {
    /// Target hostname (never empty).
    pub host: String,
    /// Target TCP port (`443` by default).
    pub port: u16,
    /// Request path and optional query string (starts with `'/'`).
    pub path_and_query: String,
}

/// Raw HTTPS response returned by [`http_get_https`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpsResponse {
    /// HTTP status code (e.g., `200`).
    pub status_code: u16,
    /// Raw response body bytes (`<= MAX_HTTP_RESPONSE_BYTES`).
    pub body: Vec<u8>,
}

/// Validates and parses an `https://` URL into host, port, and path/query.
///
/// Rejects non-HTTPS schemes (`http://`, `file://`, etc.), empty hosts, whitespace/control
/// characters, and invalid port numbers.
///
/// # Errors
/// Returns [`DomainError::Validation`] if `url` is not a valid `https://` URL.
pub fn parse_https_url(url: &str) -> Result<ParsedHttpsUrl, DomainError> {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(DomainError::Validation(
            "HTTPS URL must not contain whitespace or control characters".into(),
        ));
    }

    let rest = url.strip_prefix("https://").ok_or_else(|| {
        DomainError::Validation("only https:// URLs are permitted by ADR-006".into())
    })?;

    if rest.is_empty() {
        return Err(DomainError::Validation("HTTPS URL host is empty".into()));
    }

    let (authority, path_and_query) = match rest.find('/') {
        Some(slash_idx) => (&rest[..slash_idx], &rest[slash_idx..]),
        None => (rest, "/"),
    };

    if authority.contains('@') {
        return Err(DomainError::Validation(
            "HTTPS URL must not contain embedded credentials".into(),
        ));
    }

    let (host, port) = if let Some((h, p_str)) = authority.rsplit_once(':') {
        if h.is_empty() || p_str.is_empty() {
            return Err(DomainError::Validation(
                "HTTPS URL has empty host or port".into(),
            ));
        }
        let port = p_str
            .parse::<u16>()
            .map_err(|_| DomainError::Validation(format!("invalid port '{p_str}' in HTTPS URL")))?;
        if port == 0 {
            return Err(DomainError::Validation(
                "HTTPS URL port must be non-zero".into(),
            ));
        }
        (h.to_string(), port)
    } else {
        (authority.to_string(), 443)
    };

    if host.is_empty() {
        return Err(DomainError::Validation("HTTPS URL host is empty".into()));
    }

    Ok(ParsedHttpsUrl {
        host,
        port,
        path_and_query: path_and_query.to_string(),
    })
}

struct OwnedHinternet(*mut c_void);

impl OwnedHinternet {
    fn from_raw(handle: *mut c_void, context: &str) -> Result<Self, DomainError> {
        if handle.is_null() {
            Err(DomainError::Platform(format!(
                "{context} failed: WinHTTP returned null handle"
            )))
        } else {
            Ok(Self(handle))
        }
    }

    const fn as_raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for OwnedHinternet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` is a valid WinHTTP `HINTERNET` handle owned exclusively by this guard.
            let _ = unsafe { WinHttpCloseHandle(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

/// Performs a synchronous HTTPS-only `GET` request via native Windows WinHTTP (`ADR-006`).
///
/// Enforces `https://`, system automatic proxy resolution, explicit timeouts, and
/// [`MAX_HTTP_RESPONSE_BYTES`] (`512 KB`).
///
/// # Errors
/// Returns [`DomainError::Validation`] for invalid/non-HTTPS URLs, or [`DomainError::Platform`]
/// on WinHTTP transport or size-limit errors.
pub fn http_get_https(url: &str, timeout_ms: u32) -> Result<HttpsResponse, DomainError> {
    let parsed = parse_https_url(url)?;
    let timeout_i32 = i32::try_from(timeout_ms.max(500)).unwrap_or(i32::MAX);

    // SAFETY: Null-terminated static user-agent string with `WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY`
    // and no proxy override/bypass strings.
    let session = OwnedHinternet::from_raw(
        unsafe {
            WinHttpOpen(
                w!("GlassDesk/1.0"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        },
        "WinHttpOpen",
    )?;

    // SAFETY: `session` is a valid WinHTTP session handle; timeouts are non-negative i32 values.
    unsafe {
        WinHttpSetTimeouts(
            session.as_raw(),
            timeout_i32,
            timeout_i32,
            timeout_i32,
            timeout_i32,
        )
    }
    .map_err(|err| DomainError::Platform(format!("WinHttpSetTimeouts failed: {err}")))?;

    let host_wide = to_wide_nul(&parsed.host);
    // SAFETY: `session` is valid and `host_wide` is NUL-terminated UTF-16.
    let connection = OwnedHinternet::from_raw(
        unsafe { WinHttpConnect(session.as_raw(), PCWSTR(host_wide.as_ptr()), parsed.port, 0) },
        "WinHttpConnect",
    )?;

    let path_wide = to_wide_nul(&parsed.path_and_query);
    // SAFETY: `connection` is valid, verb `"GET"` is NUL-terminated, `path_wide` is NUL-terminated,
    // and `WINHTTP_FLAG_SECURE` enforces TLS.
    let request = OwnedHinternet::from_raw(
        unsafe {
            WinHttpOpenRequest(
                connection.as_raw(),
                w!("GET"),
                PCWSTR(path_wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        },
        "WinHttpOpenRequest",
    )?;

    // SAFETY: `request` is a valid request handle; no extra headers or request body are sent.
    unsafe { WinHttpSendRequest(request.as_raw(), None, None, 0, 0, 0) }
        .map_err(|err| DomainError::Platform(format!("WinHttpSendRequest failed: {err}")))?;

    // SAFETY: `request` was just sent successfully.
    unsafe { WinHttpReceiveResponse(request.as_raw(), std::ptr::null_mut()) }
        .map_err(|err| DomainError::Platform(format!("WinHttpReceiveResponse failed: {err}")))?;

    let mut status_code_u32: u32 = 0;
    let mut header_len: u32 = size_of::<u32>() as u32;
    // SAFETY: `status_code_u32` is a stack `u32` matching `WINHTTP_QUERY_FLAG_NUMBER` and `header_len`.
    unsafe {
        WinHttpQueryHeaders(
            request.as_raw(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status_code_u32).cast()),
            &raw mut header_len,
            std::ptr::null_mut(),
        )
    }
    .map_err(|err| DomainError::Platform(format!("WinHttpQueryHeaders failed: {err}")))?;

    let mut body: Vec<u8> = Vec::new();
    loop {
        let mut available: u32 = 0;
        // SAFETY: `request` has a received response and `available` is a valid stack `u32`.
        unsafe { WinHttpQueryDataAvailable(request.as_raw(), &raw mut available) }.map_err(
            |err| DomainError::Platform(format!("WinHttpQueryDataAvailable failed: {err}")),
        )?;

        if available == 0 {
            break;
        }

        let chunk_len = available as usize;
        if body.len().saturating_add(chunk_len) > MAX_HTTP_RESPONSE_BYTES {
            return Err(DomainError::Validation(format!(
                "HTTPS response exceeded {} byte limit",
                MAX_HTTP_RESPONSE_BYTES
            )));
        }

        let mut chunk = vec![0u8; chunk_len];
        let mut bytes_read: u32 = 0;
        // SAFETY: `chunk` has exact writable capacity `available`, and `bytes_read` is a stack `u32`.
        unsafe {
            WinHttpReadData(
                request.as_raw(),
                chunk.as_mut_ptr().cast(),
                available,
                &raw mut bytes_read,
            )
        }
        .map_err(|err| DomainError::Platform(format!("WinHttpReadData failed: {err}")))?;

        let read_usize = (bytes_read as usize).min(chunk.len());
        body.extend_from_slice(&chunk[..read_usize]);
    }

    Ok(HttpsResponse {
        status_code: u16::try_from(status_code_u32).unwrap_or(0),
        body,
    })
}

/// Performs an HTTPS-only `GET` request, verifies HTTP `200`, and decodes the body as UTF-8.
///
/// # Errors
/// Returns [`DomainError`] on URL validation failure, WinHTTP error, non-200 status, or invalid UTF-8.
pub fn http_get_https_utf8(url: &str, timeout_ms: u32) -> Result<String, DomainError> {
    let resp = http_get_https(url, timeout_ms)?;
    if resp.status_code != 200 {
        return Err(DomainError::Platform(format!(
            "HTTPS GET returned unexpected status {}",
            resp.status_code
        )));
    }
    String::from_utf8(resp.body)
        .map_err(|err| DomainError::Validation(format!("HTTPS response body is not UTF-8: {err}")))
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
