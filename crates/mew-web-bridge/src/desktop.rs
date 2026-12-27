use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, TcpListener as StdListener};
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio_tungstenite::{accept_hdr_async_with_config, connect_async_with_config, WebSocketStream};
use tungstenite::{
    handshake::server::{ErrorResponse, Request, Response},
    http::{header::ORIGIN, StatusCode, Uri},
    protocol::WebSocketConfig,
};

const MAX_WS_FRAME_BYTES: usize = 64 * 1024 * 1024;

fn bridge_ws_config() -> WebSocketConfig {
    WebSocketConfig {
        max_message_size: Some(MAX_WS_FRAME_BYTES),
        max_frame_size: Some(MAX_WS_FRAME_BYTES),
        ..WebSocketConfig::default()
    }
}

/// Re-exported WebSocket stream type so callers do not need a direct `tokio-tungstenite` dep.
pub type DesktopRelayStream<S> = WebSocketStream<S>;

/// Callback invoked with an authenticated browser WebSocket to bridge to a non-loopback upstream.
pub type UpstreamHandler = Arc<
    dyn Fn(WebSocketStream<TcpStream>) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync,
>;

/// Send a protocol error frame to the browser socket and close it cleanly.
pub async fn send_error_and_close<S>(mut browser: WebSocketStream<S>, message: impl Into<String>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let payload = serde_json::json!({
        "type": "error",
        "message": message.into(),
    })
    .to_string();
    let _ = browser.send(tungstenite::Message::text(payload)).await;
    let _ = browser.close(None).await;
}

/// Resolves the bearer token sent on each upstream loopback daemon connect.
pub type TokenProvider = Arc<dyn Fn() -> Option<String> + Send + Sync>;

#[derive(Clone)]
enum RelayTarget {
    Loopback {
        url: String,
        token: Option<TokenProvider>,
    },
    Upstream(UpstreamHandler),
}

/// Handle for adding/removing per-node routes on a running `DesktopRelay`.
#[derive(Clone)]
pub struct DesktopRelayRoutes {
    base_url: String,
    prefix: String,
    targets: Arc<RwLock<HashMap<String, RelayTarget>>>,
}

impl DesktopRelayRoutes {
    /// Register a loopback daemon WebSocket target under `key` and return its relay URL.
    pub fn register_loopback(&self, key: &str, daemon_url: String) -> Result<String> {
        self.register_loopback_with_token(key, daemon_url, None)
    }

    /// Register a loopback daemon WebSocket target with an optional static bearer token.
    pub fn register_loopback_with_token(
        &self,
        key: &str,
        daemon_url: String,
        token: Option<String>,
    ) -> Result<String> {
        let provider: Option<TokenProvider> =
            token.map(|value| Arc::new(move || Some(value.clone())) as TokenProvider);
        self.register_loopback_with_token_provider(key, daemon_url, provider)
    }

    /// Register a loopback daemon WebSocket target whose bearer token is
    /// resolved fresh on every upstream connection.
    pub fn register_loopback_with_token_provider(
        &self,
        key: &str,
        daemon_url: String,
        token: Option<TokenProvider>,
    ) -> Result<String> {
        validate_loopback_ws(&daemon_url)?;
        let route = self.route_for(key);
        self.targets.write().expect("relay routes lock").insert(
            route.clone(),
            RelayTarget::Loopback {
                url: daemon_url,
                token,
            },
        );
        Ok(format!("{}{route}", self.base_url))
    }

    /// Register a custom upstream handler (for example an iroh QUIC WebSocket bridge).
    pub fn register_upstream(&self, key: &str, handler: UpstreamHandler) -> String {
        let route = self.route_for(key);
        self.targets
            .write()
            .expect("relay routes lock")
            .insert(route.clone(), RelayTarget::Upstream(handler));
        format!("{}{route}", self.base_url)
    }

    /// Remove a previously registered route.
    pub fn unregister(&self, key: &str) {
        let route = self.route_for(key);
        self.targets
            .write()
            .expect("relay routes lock")
            .remove(&route);
    }

    /// Base prefix (`/<ulid>/<ulid>`) shared by every route on this relay instance.
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// Return the WebSocket URL for `key` without modifying route state.
    pub fn url_for(&self, key: &str) -> String {
        format!("{}{}", self.base_url, self.route_for(key))
    }

    fn route_for(&self, key: &str) -> String {
        format!("{}/{}", self.prefix, key)
    }
}

fn validate_loopback_ws(daemon_url: &str) -> Result<()> {
    let endpoint: Uri = daemon_url
        .parse()
        .context("invalid desktop daemon endpoint")?;
    ensure!(
        endpoint.scheme_str() == Some("ws")
            && endpoint.host().is_some_and(|host| {
                host.eq_ignore_ascii_case("localhost")
                    || host
                        .trim_matches(['[', ']'])
                        .parse::<IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            }),
        "the desktop UI requires a loopback daemon endpoint"
    );
    Ok(())
}

/// A loopback relay for a desktop host's embedded, privileged UI.
pub struct DesktopRelay {
    listener: StdListener,
    origin: String,
    default_url: String,
    routes: DesktopRelayRoutes,
}

impl DesktopRelay {
    pub fn bind(daemon_url: String, origin: &str) -> Result<Self> {
        Self::bind_with_token(daemon_url, origin, None)
    }

    pub fn bind_with_token(
        daemon_url: String,
        origin: &str,
        token: Option<String>,
    ) -> Result<Self> {
        let provider: Option<TokenProvider> =
            token.map(|value| Arc::new(move || Some(value.clone())) as TokenProvider);
        Self::bind_with_token_provider(daemon_url, origin, provider)
    }

    pub fn bind_with_token_provider(
        daemon_url: String,
        origin: &str,
        token: Option<TokenProvider>,
    ) -> Result<Self> {
        validate_loopback_ws(&daemon_url)?;

        let listener = StdListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let prefix = format!("/{}/{}", ulid::Ulid::new(), ulid::Ulid::new());
        let base_url = format!("ws://{}", listener.local_addr()?);
        let targets = Arc::new(RwLock::new(HashMap::new()));
        targets.write().expect("relay routes lock").insert(
            prefix.clone(),
            RelayTarget::Loopback {
                url: daemon_url,
                token,
            },
        );
        let default_url = format!("{base_url}{prefix}");
        let routes = DesktopRelayRoutes {
            base_url,
            prefix,
            targets,
        };
        Ok(Self {
            listener,
            origin: origin.to_owned(),
            default_url,
            routes,
        })
    }

    pub fn url(&self) -> &str {
        &self.default_url
    }

    pub fn routes(&self) -> DesktopRelayRoutes {
        self.routes.clone()
    }

    pub async fn run(self) -> Result<()> {
        let listener = TcpListener::from_std(self.listener)?;
        let mut peers = JoinSet::new();
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let (stream, _) = accepted?;
                    let origin = self.origin.clone();
                    let targets = self.routes.targets.clone();
                    peers.spawn(async move {
                        relay(stream, &origin, targets).await;
                    });
                }
                _ = peers.join_next(), if !peers.is_empty() => {}
            }
        }
    }
}

#[allow(clippy::result_large_err)] // The WebSocket handshake fixes the callback error type.
async fn relay(
    stream: TcpStream,
    origin: &str,
    targets: Arc<RwLock<HashMap<String, RelayTarget>>>,
) {
    let mut matched_target: Option<RelayTarget> = None;
    let authorize = |request: &Request, response: Response| {
        let mut origins = request.headers().get_all(ORIGIN).iter();
        let origin_ok =
            origins.next().is_some_and(|value| value == origin) && origins.next().is_none();
        let target = request.uri().path_and_query().and_then(|value| {
            targets
                .read()
                .expect("relay routes lock")
                .get(value.as_str())
                .cloned()
        });
        if origin_ok && target.is_some() {
            matched_target = target;
            Ok(response)
        } else {
            let mut denied = ErrorResponse::new(None);
            *denied.status_mut() = StatusCode::FORBIDDEN;
            Err(denied)
        }
    };
    let Ok(Ok(browser)) = tokio::time::timeout(
        Duration::from_secs(5),
        accept_hdr_async_with_config(stream, authorize, Some(bridge_ws_config())),
    )
    .await
    else {
        return;
    };
    let Some(target) = matched_target else {
        return;
    };

    match target {
        RelayTarget::Loopback {
            url: daemon_url,
            token,
        } => {
            let config = bridge_ws_config();
            let Ok(mut request) =
                tungstenite::client::IntoClientRequest::into_client_request(daemon_url)
            else {
                return;
            };
            if let Some(token) = token.as_ref().and_then(|provider| provider()) {
                if let Ok(header) =
                    tungstenite::http::HeaderValue::from_str(&format!("Bearer {token}"))
                {
                    request
                        .headers_mut()
                        .insert(tungstenite::http::header::AUTHORIZATION, header);
                }
            }
            let Ok(Ok((daemon, _))) = tokio::time::timeout(
                Duration::from_secs(5),
                connect_async_with_config(request, Some(config), false),
            )
            .await
            else {
                return;
            };
            pump_ws(browser, daemon).await;
        }
        RelayTarget::Upstream(handler) => {
            handler(browser).await;
        }
    }
}

/// Forward WebSocket frames bidirectionally until either side closes or errors.
pub async fn pump_ws<A, B>(browser: WebSocketStream<A>, daemon: WebSocketStream<B>)
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let (mut browser_tx, mut browser_rx) = browser.split();
    let (mut daemon_tx, mut daemon_rx) = daemon.split();
    // Drive both directions concurrently so a slow renderer cannot prevent
    // client commands from making progress toward the daemon.
    tokio::select! {
        _ = async {
            while let Some(Ok(frame)) = browser_rx.next().await {
                if daemon_tx.send(frame).await.is_err() { break; }
            }
        } => {}
        _ = async {
            while let Some(Ok(frame)) = daemon_rx.next().await {
                if browser_tx.send(frame).await.is_err() { break; }
            }
        } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::connect_async;
    use tungstenite::{client::IntoClientRequest, Message};

    #[tokio::test]
    async fn only_the_configured_origin_with_the_bootstrap_route_can_relay() {
        let upstream = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let origin = "mew://app";
        let relay =
            DesktopRelay::bind(format!("ws://{}", upstream.local_addr().unwrap()), origin).unwrap();
        let url = relay.url().to_owned();
        let base = url.trim_end_matches(relay.routes().prefix());
        let _relay = tokio::spawn(relay.run());

        for (address, header) in [(base, origin), (url.as_str(), "http://localhost")] {
            let mut request = address.into_client_request().unwrap();
            request
                .headers_mut()
                .insert(ORIGIN, header.parse().unwrap());
            assert!(matches!(
                connect_async(request).await,
                Err(tungstenite::Error::Http(response)) if response.status() == StatusCode::FORBIDDEN
            ));
        }
        let echo = tokio::spawn(async move {
            let (stream, _) = upstream.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let received = socket.next().await.unwrap().unwrap();
            socket.send(received).await.unwrap();
        });
        let mut request = url.as_str().into_client_request().unwrap();
        request
            .headers_mut()
            .insert(ORIGIN, origin.parse().unwrap());
        let (mut browser, _) = connect_async(request).await.unwrap();
        browser.send(Message::text("hello")).await.unwrap();
        assert_eq!(
            browser.next().await.unwrap().unwrap(),
            Message::text("hello")
        );
        echo.await.unwrap();
    }

    #[tokio::test]
    async fn registered_node_routes_can_be_added_and_removed() {
        let upstream = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let other = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let origin = "mew://app";
        let relay =
            DesktopRelay::bind(format!("ws://{}", upstream.local_addr().unwrap()), origin).unwrap();
        let routes = relay.routes();
        let node_url = routes
            .register_loopback("node/abc", format!("ws://{}", other.local_addr().unwrap()))
            .unwrap();
        let _relay = tokio::spawn(relay.run());

        let echo = tokio::spawn(async move {
            let (stream, _) = other.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let received = socket.next().await.unwrap().unwrap();
            socket.send(received).await.unwrap();
        });
        let mut request = node_url.as_str().into_client_request().unwrap();
        request
            .headers_mut()
            .insert(ORIGIN, origin.parse().unwrap());
        let (mut browser, _) = connect_async(request).await.unwrap();
        browser.send(Message::text("node-ping")).await.unwrap();
        assert_eq!(
            browser.next().await.unwrap().unwrap(),
            Message::text("node-ping")
        );
        echo.await.unwrap();

        routes.unregister("node/abc");
        let mut request = node_url.as_str().into_client_request().unwrap();
        request
            .headers_mut()
            .insert(ORIGIN, origin.parse().unwrap());
        assert!(matches!(
            connect_async(request).await,
            Err(tungstenite::Error::Http(response)) if response.status() == StatusCode::FORBIDDEN
        ));
    }

    #[tokio::test]
    async fn token_provider_reloads_rotated_token_on_reconnect() {
        let upstream = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let origin = "mew://app";
        let current = Arc::new(RwLock::new("token-v1".to_owned()));
        let provider_state = current.clone();
        let provider: TokenProvider =
            Arc::new(move || Some(provider_state.read().unwrap().clone()));
        let relay = DesktopRelay::bind_with_token_provider(
            format!("ws://{}", upstream.local_addr().unwrap()),
            origin,
            Some(provider),
        )
        .unwrap();
        let url = relay.url().to_owned();
        let _relay = tokio::spawn(relay.run());

        let (seen_tx, mut seen_rx) = tokio::sync::mpsc::unbounded_channel();
        let capture = tokio::spawn(async move {
            for _ in 0..2 {
                let (stream, _) = upstream.accept().await.unwrap();
                let seen_tx = seen_tx.clone();
                let _ = tokio_tungstenite::accept_hdr_async(
                    stream,
                    move |req: &Request, resp: Response| {
                        let auth = req
                            .headers()
                            .get(tungstenite::http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned);
                        let _ = seen_tx.send(auth);
                        Ok(resp)
                    },
                )
                .await;
            }
        });

        for expected in ["Bearer token-v1", "Bearer token-v2"] {
            let mut request = url.as_str().into_client_request().unwrap();
            request
                .headers_mut()
                .insert(ORIGIN, origin.parse().unwrap());
            let (mut browser, _) = connect_async(request).await.unwrap();
            assert_eq!(seen_rx.recv().await.unwrap().as_deref(), Some(expected));
            let _ = browser.close(None).await;
            *current.write().unwrap() = "token-v2".to_owned();
        }
        capture.await.unwrap();
    }
}
