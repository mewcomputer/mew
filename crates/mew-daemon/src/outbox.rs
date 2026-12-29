use std::{sync::Arc, time::Duration};

use anyhow::{ensure, Result};
use mew_protocol::ServerMessage;
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

const MAX_QUEUED_FRAMES: usize = 1024;
const MAX_QUEUED_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct ClientSender {
    sender: mpsc::Sender<ClientFrame>,
    bytes: Arc<Semaphore>,
    history_slot: Arc<Semaphore>,
    lifetime: CancellationToken,
}

pub struct ClientFrames(pub(crate) mpsc::Receiver<ClientFrame>);

pub(crate) struct ClientFrame {
    pub(crate) json: Arc<str>,
    // Keep bytes charged until the socket finishes writing this frame.
    pub(crate) budget: OwnedSemaphorePermit,
}

impl ClientSender {
    pub fn channel(lifetime: CancellationToken) -> (Self, ClientFrames) {
        let (sender, receiver) = mpsc::channel(MAX_QUEUED_FRAMES);
        (
            Self {
                sender,
                bytes: Arc::new(Semaphore::new(MAX_QUEUED_BYTES)),
                history_slot: Arc::new(Semaphore::new(1)),
                lifetime,
            },
            ClientFrames(receiver),
        )
    }

    pub(crate) fn send(&self, message: ServerMessage) -> Result<()> {
        self.send_ref(&message)
    }

    pub(crate) fn send_ref(&self, message: &ServerMessage) -> Result<()> {
        let result = (|| {
            ensure!(!self.lifetime.is_cancelled(), "connection closed");
            let json: Arc<str> = Arc::from(mew_protocol::encode_json(message)?);
            self.send_encoded(json)
        })();
        if result.is_err() {
            self.lifetime.cancel();
        }
        result
    }

    pub(crate) fn send_encoded(&self, json: Arc<str>) -> Result<()> {
        let result = (|| {
            ensure!(!self.lifetime.is_cancelled(), "connection closed");
            let bytes = u32::try_from(json.len())?;
            let budget = self.bytes.clone().try_acquire_many_owned(bytes)?;
            self.sender
                .try_send(ClientFrame { json, budget })
                .map_err(|_| anyhow::anyhow!("client queue full or closed"))
        })();
        if result.is_err() {
            self.lifetime.cancel();
        }
        result
    }

    /// Best-effort send for high-frequency child preview streams.
    /// Drops the frame on queue/byte-budget pressure without cancelling the
    /// connection lifetime. Returns `false` only when the receiver is gone.
    pub(crate) fn try_send_encoded_droppable(&self, json: Arc<str>) -> bool {
        if self.lifetime.is_cancelled() || self.sender.is_closed() {
            return false;
        }
        let Ok(bytes) = u32::try_from(json.len()) else {
            return true;
        };
        let Ok(budget) = self.bytes.clone().try_acquire_many_owned(bytes) else {
            return true;
        };
        match self.sender.try_send(ClientFrame { json, budget }) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => true,
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    pub(crate) async fn send_history_page(&self, message: ServerMessage) -> Result<()> {
        // Bulk history can be larger than the entire queue. Feed one page at a
        // time so a healthy client can drain it without an arbitrary page limit.
        let result = tokio::select! {
            _ = self.lifetime.cancelled() => Err(anyhow::anyhow!("connection closed")),
            result = tokio::time::timeout(WRITE_TIMEOUT, async {
                let budget = self.history_slot.clone().acquire_owned().await?;
                let json: Arc<str> = Arc::from(mew_protocol::encode_json(&message)?);
                ensure!(json.len() <= MAX_QUEUED_BYTES, "history frame exceeds client queue");
                self.sender.send(ClientFrame { json, budget }).await
                    .map_err(|_| anyhow::anyhow!("connection closed"))
            }) => result.unwrap_or_else(|error| Err(error.into())),
        };
        if result.is_err() {
            self.lifetime.cancel();
        }
        result
    }
}

#[cfg(test)]
impl ClientFrames {
    pub(crate) async fn recv(&mut self) -> Option<ServerMessage> {
        let frame = self.0.recv().await?;
        Some(mew_protocol::decode_json(&frame.json).unwrap())
    }

    pub(crate) fn try_recv(&mut self) -> Result<ServerMessage> {
        let frame = self.0.try_recv()?;
        Ok(mew_protocol::decode_json(&frame.json)?)
    }
}

#[cfg(test)]
#[tokio::test]
async fn live_events_queue_while_the_next_history_page_waits_for_its_slot() {
    let lifetime = CancellationToken::new();
    let (sender, mut receiver) = ClientSender::channel(lifetime.clone());
    let page = |cursor| ServerMessage::SessionHistoryPage {
        session_id: "test".into(),
        messages: Vec::new(),
        next_cursor: Some(cursor),
        replace: false,
    };
    sender.send_history_page(page(2)).await.unwrap();
    let next = sender.send_history_page(page(1));
    tokio::pin!(next);
    assert!(futures::poll!(&mut next).is_pending());

    sender
        .send(ServerMessage::ErrorEvent {
            message: "live".into(),
        })
        .unwrap();
    assert!(matches!(
        receiver.recv().await.unwrap(),
        ServerMessage::SessionHistoryPage {
            next_cursor: Some(2),
            ..
        }
    ));
    next.await.unwrap();
    assert!(
        matches!(receiver.recv().await.unwrap(), ServerMessage::ErrorEvent { message } if message == "live")
    );
    assert!(matches!(
        receiver.recv().await.unwrap(),
        ServerMessage::SessionHistoryPage {
            next_cursor: Some(1),
            ..
        }
    ));
    assert!(!lifetime.is_cancelled());
}

#[cfg(test)]
#[tokio::test]
async fn send_encoded_shares_arc_and_charges_len() {
    let lifetime = CancellationToken::new();
    let (sender, mut receiver) = ClientSender::channel(lifetime);
    let mut padded = String::with_capacity(4096);
    padded.push_str(r#"{"type":"ping"}"#);
    let shared: Arc<str> = Arc::from(padded);
    let expected_len = shared.len();
    sender.send_encoded(Arc::clone(&shared)).unwrap();
    let frame = receiver.0.recv().await.unwrap();
    assert!(Arc::ptr_eq(&frame.json, &shared));
    assert_eq!(frame.json.len(), expected_len);
}
