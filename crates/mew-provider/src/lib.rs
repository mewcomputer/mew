pub mod auth;

use std::pin::Pin;
use std::time::Duration;

use async_trait::async_trait;
use futures::Stream;
use mew_message::{ErrorKind, Finish, Message, Part, PartId, Tokens};

pub type EventStream = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;

/// Basic info about a model returned by a provider.
#[derive(Debug, Clone)]
pub struct ModelInfo {
    pub id: String,
    pub owned_by: String,
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn name(&self) -> &str;
    async fn stream(&self, req: Request) -> Result<EventStream, ProviderError>;
    /// Return the encoded size and hard limit for a replay-based request, if
    /// the provider has one. A live continuation may not require a replay.
    async fn replay_budget(&self, _req: &Request) -> Result<Option<(usize, usize)>, ProviderError> {
        Ok(None)
    }
    /// Whether a user message can be appended to this request before it is sent.
    async fn can_accept_guidance(&self, _req: &Request) -> Result<bool, ProviderError> {
        Ok(true)
    }
    /// Release any open in-turn continuation state (for example a live
    /// tool-handoff subprocess) when an agent turn ends without resuming it.
    async fn abandon_pending(&self, _session_id: mew_message::SessionId) {}
    /// Whether `path` is a provider-managed spill file (for example, an
    /// external CLI's truncated tool-output file) that read-only tools in
    /// `session_id` may inspect without triggering an out-of-workspace prompt.
    async fn allows_readonly_spill_path(
        &self,
        _session_id: mew_message::SessionId,
        _path: &std::path::Path,
    ) -> bool {
        false
    }
    /// Run an internal, tool-free helper request. Temperature, max tokens and
    /// disabled reasoning are advisory here: a provider without those controls
    /// may use its defaults. Ordinary turns must use `stream` instead.
    async fn stream_auxiliary(&self, req: Request) -> Result<EventStream, ProviderError> {
        self.stream(req).await
    }
    /// List available models from the provider API.
    /// Default implementation returns an empty list.
    async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(Vec::new())
    }
}

/// Provider-side sampling parameters. Mirrors `mew_hooks::ChatParams` —
/// they live in separate crates to avoid a circular dep (mew-hooks depends
/// on mew-provider). The agent converts between them at the boundary.
#[derive(Debug, Clone, Default)]
pub struct ChatParams {
    /// Sampling temperature. `None` = provider default.
    pub temperature: Option<f64>,
    /// Top-p (nucleus) sampling. `None` = provider default.
    pub top_p: Option<f64>,
    /// Max tokens for the response. `None` = provider default.
    pub max_tokens: Option<i32>,
    /// Force / forbid / allow tool use on the next call. `None` = Auto
    /// (model decides). Providers that don't support this field ignore it.
    pub tool_choice: Option<ToolChoice>,
}

/// Mirrors `mew_hooks::ToolChoice` so the provider crate doesn't depend
/// on mew-hooks. Values map to OpenAI / Anthropic's `tool_choice` JSON.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ToolChoice {
    #[default]
    Auto,
    Required,
    None_,
}

#[derive(Debug, Clone)]
pub struct Request {
    /// Conversation owning this request. Auxiliary one-off requests have no session.
    pub session_id: Option<mew_message::SessionId>,
    /// Shared cancellation for this request's owning turn.
    pub cancel_token: tokio_util::sync::CancellationToken,
    pub model: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub system: String,
    /// Reasoning/thinking configuration. The `params` are merged into the
    /// request body by the adapter, so each provider gets the fields it needs.
    pub reasoning: Option<ReasoningConfig>,
    /// Sampling parameters. Providers that support them (OpenAI, Anthropic)
    /// read these and merge into the request body. `None` = use provider
    /// defaults. Set by the `on_chat_params` hook in the host.
    pub params: Option<ChatParams>,
    /// HTTP headers to add to the request. Set by the `on_chat_headers`
    /// hook in the host. Providers that don't use them can ignore.
    pub headers: http::HeaderMap,
    /// Whether the active model supports image input. When false, wire
    /// builders demote any image data in tool results / file attachments to
    /// plain-text annotations so the model sees a coherent, non-broken
    /// request. Defaults to true so callers that don't opt in keep current
    /// behavior.
    pub supports_vision: bool,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            session_id: None,
            cancel_token: tokio_util::sync::CancellationToken::new(),
            model: String::new(),
            messages: Vec::new(),
            tools: Vec::new(),
            system: String::new(),
            reasoning: None,
            params: None,
            headers: http::HeaderMap::new(),
            supports_vision: true,
        }
    }
}

/// Per-provider reasoning/thinking configuration.
///
/// Carried on [`Request`]. The `params` map is shallow-merged into the
/// top-level request body JSON by each adapter.
///
/// Examples:
/// - OpenAI: `{"reasoning_effort": "high"}`
/// - Anthropic: `{"thinking": {"type": "enabled", "budget_tokens": 16000}}`
/// - z-ai GLM: `{"thinking": {"type": "enabled"}}`
/// - Qwen3.8-max (token budget): `{"enable_thinking": true, "thinking_budget": 8192}`
/// - Qwen3.8-max (off): `{"enable_thinking": false}`
#[derive(Debug, Clone, Default)]
pub struct ReasoningConfig {
    /// Provider-specific fields to merge into the request body.
    pub params: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,
}

/// Serialize is needed for the `on_provider_event` hook (host → plugin).
/// Deserialize is derived for symmetry but note: `PartDelta::field` is
/// `&'static str`, so deserialization only works from `'static` input
/// (e.g. `include_str!()`). Plugins in Rust should define their own
/// types with `field: String` and convert.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum ProviderEvent {
    PartStart {
        part: Part,
    },
    PartDelta {
        part_id: PartId,
        field: &'static str,
        delta: String,
    },
    PartEnd {
        part_id: PartId,
    },
    MessageEnd {
        finish: Finish,
        usage: Tokens,
        cost: f64,
    },
    /// The provider is waiting before retrying (rate limit / server error).
    RetryWait {
        attempt: u32,
        max_attempts: u32,
        delay_secs: u64,
        reason: String,
    },
    Error(mew_message::MessageError),
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("http request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("provider error: {0}")]
    Message(String),
    #[error("{kind:?}: {message}")]
    Classified { kind: ErrorKind, message: String },
}

#[derive(Debug, Clone)]
pub struct RetryPolicy {
    pub max_retries: usize,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    pub retry_5xx: bool,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 4,
            initial_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
            retry_5xx: true,
        }
    }
}

impl RetryPolicy {
    pub fn should_retry(&self, status_code: u16, attempt: usize) -> (Duration, bool) {
        match status_code {
            429 => {
                if attempt >= self.max_retries {
                    return (Duration::ZERO, false);
                }
                let backoff = self.initial_backoff * 2_u32.pow(attempt as u32);
                let backoff = backoff.min(self.max_backoff);
                (backoff, true)
            }
            500..=599 => {
                if !self.retry_5xx || attempt >= 1 {
                    return (Duration::ZERO, false);
                }
                (self.initial_backoff, true)
            }
            _ => (Duration::ZERO, false),
        }
    }
}

fn is_context_overflow_body(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    [
        "context length",
        "context_length",
        "context window",
        "maximum context",
        "prompt is too long",
        "prompt too long",
        "too many tokens",
        "input is too long",
        "exceeds the maximum number of tokens",
        "request too large",
        "token limit",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

pub fn classify_error(status_code: u16, body: &str) -> (ErrorKind, String) {
    match status_code {
        401 | 403 => (
            ErrorKind::ProviderAuth,
            format!("authentication failed: {body}"),
        ),
        413 => (
            ErrorKind::ContextOverflow,
            format!("context overflow ({status_code}): {body}"),
        ),
        400 if is_context_overflow_body(body) => (
            ErrorKind::ContextOverflow,
            format!("context overflow ({status_code}): {body}"),
        ),
        429 => (
            ErrorKind::ProviderRateLimit,
            format!("rate limited: {body}"),
        ),
        500..=599 => (
            ErrorKind::ProviderOverload,
            format!("server error ({status_code}): {body}"),
        ),
        400..=499 => (
            ErrorKind::ProviderApi,
            format!("client error ({status_code}): {body}"),
        ),
        _ => (ErrorKind::Unknown, format!("http {status_code}: {body}")),
    }
}

/// Map an HTTP status code to a human-readable retry reason.
pub fn classify_reason(status_code: u16) -> String {
    match status_code {
        429 => "rate limited".into(),
        500..=599 => "server overloaded".into(),
        _ => format!("http {status_code}"),
    }
}

pub mod imageutil {
    use base64::Engine;
    use std::path::Path;

    pub async fn resolve(url: &str) -> anyhow::Result<(String, String)> {
        if let Some(rest) = url.strip_prefix("data:") {
            parse_data_url(rest)
        } else if let Some(path) = url.strip_prefix("file://") {
            let bytes = tokio::fs::read(path).await?;
            let mime = guess_mime(path);
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            Ok((mime, b64))
        } else if url.starts_with("http://") || url.starts_with("https://") {
            let client = reqwest::Client::new();
            let resp = client.get(url).send().await?;
            let mime = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.split(';').next().unwrap_or(s).to_string())
                .unwrap_or_else(|| "application/octet-stream".to_string());
            let bytes = resp.bytes().await?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            Ok((mime, b64))
        } else {
            anyhow::bail!("unsupported image url scheme: {}", url)
        }
    }

    fn parse_data_url(rest: &str) -> anyhow::Result<(String, String)> {
        let rest = rest.trim_start_matches("data:");
        let Some((meta, data)) = rest.split_once(',') else {
            anyhow::bail!("invalid data url");
        };
        let mime = if let Some((m, _)) = meta.split_once(";base64") {
            if m.is_empty() {
                "text/plain".to_string()
            } else {
                m.to_string()
            }
        } else {
            "text/plain".to_string()
        };
        Ok((mime, data.to_string()))
    }

    fn guess_mime(path: &str) -> String {
        let ext = Path::new(path)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        match ext.to_lowercase().as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            _ => "application/octet-stream",
        }
        .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_retry_policy_429_backoff() {
        let policy = RetryPolicy::default();

        // 429: exponential backoff starting at 1s
        let (backoff, retry) = policy.should_retry(429, 0);
        assert!(retry);
        assert_eq!(backoff, Duration::from_secs(1));

        let (backoff, retry) = policy.should_retry(429, 1);
        assert!(retry);
        assert_eq!(backoff, Duration::from_secs(2));

        let (backoff, retry) = policy.should_retry(429, 2);
        assert!(retry);
        assert_eq!(backoff, Duration::from_secs(4));

        let (backoff, retry) = policy.should_retry(429, 3);
        assert!(retry);
        assert_eq!(backoff, Duration::from_secs(8));

        // 4th retry (attempt 4) exceeds max_retries=4
        let (backoff, retry) = policy.should_retry(429, 4);
        assert!(!retry);
        assert_eq!(backoff, Duration::ZERO);
    }

    #[test]
    fn test_retry_policy_429_capped() {
        let policy = RetryPolicy {
            initial_backoff: Duration::from_secs(10),
            max_backoff: Duration::from_secs(30),
            max_retries: 10,
            retry_5xx: true,
        };

        // 10s * 2^2 = 40s, but capped at 30s
        let (backoff, retry) = policy.should_retry(429, 2);
        assert!(retry);
        assert_eq!(backoff, Duration::from_secs(30));
    }

    #[test]
    fn test_retry_policy_5xx_single_retry() {
        let policy = RetryPolicy::default();

        // First 5xx gets one retry
        let (backoff, retry) = policy.should_retry(500, 0);
        assert!(retry);
        assert_eq!(backoff, Duration::from_secs(1));

        // Second 5xx attempt fails
        let (backoff, retry) = policy.should_retry(500, 1);
        assert!(!retry);
        assert_eq!(backoff, Duration::ZERO);
    }

    #[test]
    fn test_retry_policy_5xx_disabled() {
        let policy = RetryPolicy {
            retry_5xx: false,
            ..Default::default()
        };

        let (_, retry) = policy.should_retry(500, 0);
        assert!(!retry);
    }

    #[test]
    fn test_retry_policy_4xx_no_retry() {
        let policy = RetryPolicy::default();

        let (_, retry) = policy.should_retry(400, 0);
        assert!(!retry);

        let (_, retry) = policy.should_retry(404, 0);
        assert!(!retry);
    }

    #[test]
    fn test_classify_error() {
        assert_eq!(
            classify_error(401, "unauthorized"),
            (
                ErrorKind::ProviderAuth,
                "authentication failed: unauthorized".to_string()
            )
        );
        assert_eq!(
            classify_error(429, "too many requests"),
            (
                ErrorKind::ProviderRateLimit,
                "rate limited: too many requests".to_string()
            )
        );
        assert_eq!(
            classify_error(500, "internal error"),
            (
                ErrorKind::ProviderOverload,
                "server error (500): internal error".to_string()
            )
        );
        assert_eq!(
            classify_error(400, "bad request"),
            (
                ErrorKind::ProviderApi,
                "client error (400): bad request".to_string()
            )
        );
        assert_eq!(
            classify_error(400, "prompt is too long: 210000 tokens > 200000 maximum"),
            (
                ErrorKind::ContextOverflow,
                "context overflow (400): prompt is too long: 210000 tokens > 200000 maximum"
                    .to_string()
            )
        );
        assert_eq!(
            classify_error(413, "payload too large"),
            (
                ErrorKind::ContextOverflow,
                "context overflow (413): payload too large".to_string()
            )
        );
    }
    #[test]
    fn default_requests_have_independent_cancellation_and_clones_share_it() {
        let first = Request::default();
        let clone = first.clone();
        let independent = Request::default();
        clone.cancel_token.cancel();
        assert!(first.cancel_token.is_cancelled());
        assert!(!independent.cancel_token.is_cancelled());
    }
}
