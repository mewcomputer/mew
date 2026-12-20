//! Framework-independent client state and transport contracts.
//!
//! This crate is deliberately unaware of GPUI, UniFFI, and platform services.
//! Desktop, mobile, and headless clients use it to decode daemon messages,
//! assemble conversation state, and issue typed protocol commands.

mod codec;
mod engine;
#[cfg(feature = "iroh")]
pub mod iroh_client;
mod reducer;
pub mod registry;
mod transport;

pub use codec::{decode_server_message_lenient, encode_client_message};
pub use engine::ClientEngine;
#[cfg(feature = "iroh")]
pub use iroh_client::{
    dial_iroh_remote, dial_iroh_ws, parse_dial_info, DialInfo, IrohStream, MEW_ALPN,
};
pub use reducer::{
    ActionKind, BrowserState, ClientEvent, ClientSession, ClientState, ConnectionStatus, JobEntry,
    PendingAction, PresenceEntry, ProviderRetry, SessionEvent, SubagentEntry, TurnOutcome,
};
pub use registry::{DaemonEntry, DaemonId, DaemonRegistry};
pub use transport::{
    ClientConnection, ClientTransport, InMemoryConnection, InMemoryTransport, TransportError,
};
