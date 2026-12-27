//! Web fetch tool: download a URL and return its content as markdown.

use crate::{Sensitivity, Tool, ToolCtx, ToolError, ToolOutput};
use async_trait::async_trait;
use serde_json::Value;

/// Maximum content length to return (128 KB). Prevents flooding the
/// context window with a huge page.
const MAX_CONTENT_CHARS: usize = 128_000;

/// Maximum raw response body size (2 MiB) read before markdown conversion.
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

fn is_disallowed_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]))
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_ip(std::net::IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00 // ULA fc00::/7
                || (seg0 & 0xffc0) == 0xfe80 // link-local fe80::/10
        }
    }
}

struct PublicDnsResolver;

impl reqwest::dns::Resolve for PublicDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "url host resolves to a restricted local address",
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            if addrs.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "DNS lookup returned no addresses",
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            for addr in &addrs {
                if is_disallowed_ip(addr.ip()) {
                    return Err(Box::new(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "url host resolves to a private or local IP address",
                    ))
                        as Box<dyn std::error::Error + Send + Sync>);
                }
            }
            let iter: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

fn web_fetch_client() -> Result<&'static reqwest::Client, ToolError> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let built = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(std::sync::Arc::new(PublicDnsResolver))
        .build()
        .map_err(|e| ToolError::Execution(format!("failed to build HTTP client: {e}")))?;
    Ok(CLIENT.get_or_init(|| built))
}

fn validate_public_url(raw: &str) -> Result<reqwest::Url, ToolError> {
    let parsed = reqwest::Url::parse(raw)
        .map_err(|e| ToolError::InvalidInput(format!("invalid url: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(ToolError::InvalidInput(
            "url must start with http:// or https://".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ToolError::InvalidInput("url is missing a host".into()))?;
    if host.eq_ignore_ascii_case("localhost") || host.ends_with(".localhost") {
        return Err(ToolError::InvalidInput(
            "url host resolves to a restricted local address".into(),
        ));
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        if is_disallowed_ip(ip) {
            return Err(ToolError::InvalidInput(
                "url host is a private or local IP address".into(),
            ));
        }
    }
    Ok(parsed)
}

pub struct WebFetch;

#[async_trait]
impl Tool for WebFetch {
    fn name(&self) -> &str {
        "web_fetch"
    }

    fn description(&self) -> &str {
        "Fetch a URL and return its content as markdown. \
         Useful for reading documentation pages, API references, and articles. \
         HTML pages are converted to readable markdown."
    }

    fn schema(&self) -> &Value {
        static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        SCHEMA.get_or_init(|| {
            serde_json::json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "The HTTP or HTTPS URL to fetch."
                    },
                    "description": {
                        "type": "string",
                        "description": "Short (3-8 word) user-facing summary of why this URL is being fetched."
                    }
                },
                "required": ["url"]
            })
        })
    }

    fn sensitivity(&self) -> Sensitivity {
        Sensitivity::ReadOnly
    }

    async fn execute(&self, _ctx: ToolCtx, input: Value) -> Result<ToolOutput, ToolError> {
        let mut current_url = input
            .get("url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::InvalidInput("missing 'url' field".into()))?
            .to_owned();

        let client = web_fetch_client()?;

        let response = {
            let mut hops = 0u8;
            loop {
                let parsed = validate_public_url(&current_url)?;
                let resp = client
                    .get(parsed.clone())
                    .header(
                        "User-Agent",
                        "mew/0.1 (terminal coding assistant; +https://github.com/natalie/mew)",
                    )
                    .header(
                        "Accept",
                        "text/html,application/xhtml+xml,application/json,text/plain,*/*;q=0.8",
                    )
                    .send()
                    .await
                    .map_err(|e| ToolError::Execution(format!("request failed: {e}")))?;
                if resp.status().is_redirection() {
                    if hops >= 5 {
                        return Err(ToolError::Execution("too many redirects".into()));
                    }
                    let location = resp
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                        .ok_or_else(|| {
                            ToolError::Execution("redirect missing Location header".into())
                        })?;
                    let next = parsed
                        .join(location)
                        .map_err(|e| ToolError::Execution(format!("invalid redirect URL: {e}")))?;
                    current_url = next.to_string();
                    hops += 1;
                    continue;
                }
                break resp;
            }
        };

        let status = response.status();
        if !status.is_success() {
            return Err(ToolError::Execution(format!(
                "HTTP {} {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            )));
        }

        let final_url = response.url().to_string();
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|ct| ct.to_str().ok())
            .unwrap_or("")
            .to_string();

        if response
            .content_length()
            .is_some_and(|len| len > MAX_RESPONSE_BYTES as u64)
        {
            return Err(ToolError::Execution(format!(
                "response body exceeds {} byte limit",
                MAX_RESPONSE_BYTES
            )));
        }
        let mut resp = response;
        let mut buf = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| ToolError::Execution(format!("failed to read response body: {e}")))?
        {
            if buf.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(ToolError::Execution(format!(
                    "response body exceeds {} byte limit",
                    MAX_RESPONSE_BYTES
                )));
            }
            buf.extend_from_slice(&chunk);
        }
        let body = String::from_utf8_lossy(&buf).into_owned();

        // Convert based on content type. HTML gets markdown conversion;
        // everything else (JSON, plain text) is returned as-is.
        let content = if content_type.contains("text/html") || content_type.contains("xhtml") {
            match htmd::convert(&body) {
                Ok(md) => md,
                Err(_) => body,
            }
        } else {
            body
        };

        // Truncate to prevent flooding the context window.
        let (content, truncated) = if content.chars().count() > MAX_CONTENT_CHARS {
            let truncated: String = content.chars().take(MAX_CONTENT_CHARS).collect();
            (
                format!(
                    "{}\n\n[... content truncated at {} chars ...]",
                    truncated, MAX_CONTENT_CHARS
                ),
                true,
            )
        } else {
            (content, false)
        };

        let _ = truncated; // available for future metadata

        Ok(ToolOutput {
            output: format!(
                "URL: {}\nContent-Type: {}\n\n{}",
                final_url, content_type, content
            ),
            error: String::new(),
            diff: None,
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_web_fetch_schema_includes_optional_description() {
        let schema = WebFetch.schema();
        assert_eq!(schema["properties"]["description"]["type"], "string");
        let required = schema["required"].as_array().unwrap();
        assert_eq!(required, &vec![serde_json::json!("url")]);
    }

    #[tokio::test]
    async fn validate_public_url_blocks_loopback_private_and_link_local() {
        for blocked in [
            "http://127.0.0.1/",
            "http://localhost:8080/secret",
            "http://10.0.0.1/",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://[::1]/",
            "http://[fd00::1]/",
            "http://[fe80::1]/",
            "http://0.0.0.0/",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_public_url(blocked).is_err(),
                "expected blocked URL: {blocked}"
            );
        }
    }
}
