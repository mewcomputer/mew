//! Shared iroh pairing parser and WebSocket-over-QUIC client dialer.
//!
//! Used by both `mew-mobile-core` (iOS/Android) and `mew desktop-host` so
//! pairing formats, ALPN negotiation, and stream framing have one source of truth.

use std::pin::Pin;
use std::str::FromStr;
use std::task::{Context, Poll};

use anyhow::{Context as _, Result};
use iroh::{Endpoint, EndpointAddr, PublicKey};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_tungstenite::client_async_with_config;
use tokio_tungstenite::tungstenite::{client::ClientRequestBuilder, protocol::WebSocketConfig};

/// The ALPN used by the mew daemon's iroh listener.
pub const MEW_ALPN: &[u8] = b"mew/wire/0";

/// Result of parsing a pairing payload (`computer.mew.mew://`, `mew001:`, or raw NodeId).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialInfo {
    pub node_id: String,
    pub name: Option<String>,
    pub pairing_token: Option<String>,
}

/// Parse a pairing payload into a validated dialable NodeId and optional invite metadata.
pub fn parse_dial_info(payload: &str) -> Result<DialInfo> {
    let payload = payload.trim();

    // URL-scheme format emitted by `mew pair` and Desktop's QR invite.
    if let Some(rest) = payload.strip_prefix("computer.mew.mew://") {
        if rest.is_empty() {
            return Err(anyhow::anyhow!("computer.mew.mew:// payload is empty"));
        }
        let (node_id, pairing_token) = rest
            .split_once("?token=")
            .map(|(node_id, token)| (node_id, Some(token.to_string())))
            .unwrap_or((rest, None));
        PublicKey::from_str(node_id)
            .map_err(|e| anyhow::anyhow!("invalid NodeId in URL scheme: {e}"))?;
        return Ok(DialInfo {
            node_id: node_id.to_string(),
            name: None,
            pairing_token,
        });
    }

    // Legacy versioned format: mew001:<node_id> or mew001:{json}.
    if let Some(rest) = payload.strip_prefix("mew001:") {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(rest) {
            let node_id = json
                .get("node_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("mew001 payload missing node_id field"))?;
            let name = json.get("name").and_then(|v| v.as_str()).map(String::from);
            let pairing_token = json.get("token").and_then(|v| v.as_str()).map(String::from);
            return Ok(DialInfo {
                node_id: node_id.to_string(),
                name,
                pairing_token,
            });
        }
        if rest.is_empty() {
            return Err(anyhow::anyhow!("mew001 payload is empty"));
        }
        return Ok(DialInfo {
            node_id: rest.to_string(),
            name: None,
            pairing_token: None,
        });
    }

    // Raw NodeId — validate it parses as a PublicKey.
    PublicKey::from_str(payload).map_err(|e| anyhow::anyhow!("invalid NodeId '{payload}': {e}"))?;
    Ok(DialInfo {
        node_id: payload.to_string(),
        name: None,
        pairing_token: None,
    })
}

/// Adapts iroh's bidirectional QUIC stream pair into `AsyncRead + AsyncWrite`.
pub struct IrohStream {
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
}

impl IrohStream {
    pub fn new(send: iroh::endpoint::SendStream, recv: iroh::endpoint::RecvStream) -> Self {
        Self { send, recv }
    }
}

impl AsyncRead for IrohStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        AsyncRead::poll_read(Pin::new(&mut this.recv), cx, buf)
    }
}

impl AsyncWrite for IrohStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        AsyncWrite::poll_write(Pin::new(&mut this.send), cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        AsyncWrite::poll_flush(Pin::new(&mut this.send), cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        AsyncWrite::poll_shutdown(Pin::new(&mut this.send), cx)
    }
}

/// Connect to a remote mew daemon over iroh and upgrade the stream to WebSocket.
pub async fn dial_iroh_ws(
    endpoint: &Endpoint,
    node_id: &str,
) -> Result<tokio_tungstenite::WebSocketStream<IrohStream>> {
    let public_key: PublicKey = node_id
        .parse()
        .context("parse daemon NodeId as PublicKey")?;
    let endpoint_addr = EndpointAddr::new(public_key);

    let conn = endpoint
        .connect(endpoint_addr, MEW_ALPN)
        .await
        .context("connect to daemon over iroh")?;

    let (send_stream, recv_stream) = conn.open_bi().await.context("open bi stream")?;
    let iroh_stream = IrohStream::new(send_stream, recv_stream);

    let req = ClientRequestBuilder::new("ws://daemon.mew/".parse().unwrap())
        .with_header("Host", "daemon.mew")
        .with_header("Connection", "Upgrade")
        .with_header("Upgrade", "websocket")
        .with_header("Sec-WebSocket-Version", "13")
        .with_header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==");
    let config = WebSocketConfig {
        max_frame_size: None,
        ..WebSocketConfig::default()
    };
    let (ws, _resp) = client_async_with_config(req, iroh_stream, Some(config))
        .await
        .context("websocket handshake over iroh")?;
    Ok(ws)
}

/// Dial a remote daemon over iroh and complete the `RemoteHello` handshake.
pub async fn dial_iroh_remote(
    endpoint: &Endpoint,
    node_id: &str,
    pairing_token: Option<String>,
    device_name: &str,
) -> Result<tokio_tungstenite::WebSocketStream<IrohStream>> {
    use futures::{SinkExt, StreamExt};
    use mew_protocol::{ClientMessage, ServerMessage};
    use tokio_tungstenite::tungstenite::Message;

    let mut ws = dial_iroh_ws(endpoint, node_id).await?;
    let hello = mew_protocol::encode_json(&ClientMessage::RemoteHello {
        token: pairing_token,
        device_name: device_name.to_owned(),
    })?;
    ws.send(Message::Text(hello)).await?;

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(text))) => {
                    let msg = mew_protocol::decode_json::<ServerMessage>(&text)
                        .context("invalid remote handshake reply")?;
                    match msg {
                        ServerMessage::RemoteReady { .. } => return Ok(()),
                        ServerMessage::Error { message } => anyhow::bail!("{message}"),
                        _ => {}
                    }
                }
                Some(Ok(Message::Close(_))) | None => {
                    anyhow::bail!("remote daemon closed during handshake");
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => return Err(error.into()),
            }
        }
    })
    .await
    .context("remote handshake timed out")??;

    Ok(ws)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_url_scheme_with_and_without_token() {
        let key = iroh::SecretKey::generate().public().to_string();
        let plain = parse_dial_info(&format!("computer.mew.mew://{key}")).unwrap();
        assert_eq!(plain.node_id, key);
        assert_eq!(plain.pairing_token, None);

        let with_token =
            parse_dial_info(&format!("computer.mew.mew://{key}?token=abc123")).unwrap();
        assert_eq!(with_token.node_id, key);
        assert_eq!(with_token.pairing_token.as_deref(), Some("abc123"));
    }

    #[test]
    fn parses_legacy_mew001_and_raw_node_id() {
        let key = iroh::SecretKey::generate().public().to_string();
        let legacy = parse_dial_info(&format!(
            r#"mew001:{{"node_id":"{key}","name":"Mac","token":"t1"}}"#
        ))
        .unwrap();
        assert_eq!(legacy.node_id, key);
        assert_eq!(legacy.name.as_deref(), Some("Mac"));
        assert_eq!(legacy.pairing_token.as_deref(), Some("t1"));

        let raw = parse_dial_info(&key).unwrap();
        assert_eq!(raw.node_id, key);
        assert_eq!(raw.pairing_token, None);
    }

    #[test]
    fn rejects_invalid_payloads() {
        assert!(parse_dial_info("computer.mew.mew://").is_err());
        assert!(parse_dial_info("mew001:").is_err());
        assert!(parse_dial_info("not-a-node-id").is_err());
    }
}
