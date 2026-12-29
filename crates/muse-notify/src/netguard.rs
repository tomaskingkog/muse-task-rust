//! 出站 URL 防护（对齐 coordinator/netguard.py v0.8.6）：
//! - 除 loopback 外强制 HTTPS；
//! - allow_http=false 时拒绝 https 直连私网/链路本地/回环/保留/组播/未指定字面量 IP（SSRF 防御）；
//! - 构建无重定向 HTTP 客户端，避免 Authorization 头跟随跳转泄露。

use std::net::IpAddr;
use std::time::Duration;

use thiserror::Error;
use url::Url;

#[derive(Debug, Error)]
pub enum NetGuardError {
    #[error("invalid url: {0}")]
    InvalidUrl(String),

    #[error("blocked url: {0}")]
    BlockedUrl(String),

    #[error("http client build error: {0}")]
    ClientBuild(#[from] reqwest::Error),
}

fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                || v4.is_link_local()
                || v4.is_loopback()
                || v4.is_multicast()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                // CGNAT 100.64.0.0/10
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_multicast()
                || v6.is_unspecified()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
        }
    }
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]")
}

pub fn check_url(raw: &str, allow_http: bool) -> Result<Url, NetGuardError> {
    let parsed = Url::parse(raw).map_err(|e| NetGuardError::InvalidUrl(e.to_string()))?;
    let Some(host) = parsed.host_str() else {
        return Err(NetGuardError::BlockedUrl("missing hostname".into()));
    };

    match parsed.scheme() {
        "https" => {
            if !allow_http {
                let bare = host.trim_start_matches('[').trim_end_matches(']');
                if let Ok(ip) = bare.parse::<IpAddr>() {
                    if is_disallowed_ip(ip) {
                        return Err(NetGuardError::BlockedUrl(format!(
                            "refusing private/link-local/loopback/reserved IP URL {raw:?}"
                        )));
                    }
                }
            }
            Ok(parsed)
        }
        "http" => {
            if allow_http || is_loopback_host(host) {
                Ok(parsed)
            } else {
                Err(NetGuardError::BlockedUrl(format!(
                    "refusing plaintext/non-https URL {raw:?}: use https://"
                )))
            }
        }
        _ => Err(NetGuardError::BlockedUrl(format!(
            "unsupported scheme in URL {raw:?}"
        ))),
    }
}

pub fn build_safe_client(timeout_secs: u64) -> Result<reqwest::Client, NetGuardError> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(timeout_secs))
        .build()?;
    Ok(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_https_public_and_loopback_http() {
        assert!(check_url("https://hub.example.com/muse", false).is_ok());
        assert!(check_url("http://127.0.0.1:9529/health", false).is_ok());
        assert!(check_url("http://localhost:9529/health", false).is_ok());
    }

    #[test]
    fn blocks_ssrf_literal_ips_and_plaintext() {
        assert!(check_url("http://hub.example.com/muse", false).is_err());
        assert!(check_url("https://169.254.169.254/latest", false).is_err());
        assert!(check_url("https://10.0.0.1/internal", false).is_err());
        assert!(check_url("https://127.0.0.1/admin", false).is_err());
    }
}
