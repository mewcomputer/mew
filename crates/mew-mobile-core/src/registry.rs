//! On-device daemon registry (UniFFI adapter over `mew_client_core::DaemonRegistry`).

use std::path::PathBuf;

/// Opaque ID for a daemon in the registry. This is the daemon's NodeId string.
#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct DaemonId {
    pub node_id: String,
}

impl From<mew_client_core::DaemonId> for DaemonId {
    fn from(id: mew_client_core::DaemonId) -> Self {
        Self {
            node_id: id.node_id,
        }
    }
}

impl From<&DaemonId> for mew_client_core::DaemonId {
    fn from(id: &DaemonId) -> Self {
        Self {
            node_id: id.node_id.clone(),
        }
    }
}

/// A daemon entry in the registry.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, uniffi::Record)]
pub struct DaemonEntry {
    /// The daemon's iroh NodeId (public key string).
    pub node_id: String,
    /// User-assigned name.
    pub name: String,
    /// When the daemon was added (unix timestamp ms).
    pub added_at: u64,
    /// Last successful connection time (unix timestamp ms).
    pub last_connected_at: Option<u64>,
    /// Daemon version from last Pong.
    pub last_known_version: Option<String>,
    /// Whether to keep the connection alive while foregrounded.
    pub keep_connected: bool,
    /// Pairing credential supplied by an invite, when present.
    #[serde(default)]
    pub pairing_token: Option<String>,
}

impl From<mew_client_core::DaemonEntry> for DaemonEntry {
    fn from(entry: mew_client_core::DaemonEntry) -> Self {
        Self {
            node_id: entry.node_id,
            name: entry.name,
            added_at: entry.added_at,
            last_connected_at: entry.last_connected_at,
            last_known_version: entry.last_known_version,
            keep_connected: entry.keep_connected,
            pairing_token: entry.pairing_token,
        }
    }
}

/// The registry store. JSON file, loaded at startup, saved on change.
pub struct DaemonRegistry {
    inner: mew_client_core::DaemonRegistry,
}

impl DaemonRegistry {
    pub fn load(path: PathBuf) -> anyhow::Result<Self> {
        Ok(Self {
            inner: mew_client_core::DaemonRegistry::load(path)?,
        })
    }

    pub fn add(&mut self, node_id: String, name: String) -> DaemonId {
        self.inner.add(node_id, name).into()
    }

    pub fn add_with_token(&mut self, node_id: String, name: String, token: String) -> DaemonId {
        self.inner.add_with_token(node_id, name, token).into()
    }

    pub fn remove(&mut self, id: &DaemonId) {
        self.inner.remove(&id.into());
    }

    pub fn rename(&mut self, id: &DaemonId, name: String) -> anyhow::Result<()> {
        self.inner.rename(&id.into(), name)
    }

    pub fn clear_pairing_token(&mut self, id: &DaemonId) -> anyhow::Result<()> {
        self.inner.clear_pairing_token(&id.into())
    }

    pub fn get(&self, id: &DaemonId) -> Option<&mew_client_core::DaemonEntry> {
        self.inner.get(&id.into())
    }

    pub fn get_mut(&mut self, id: &DaemonId) -> Option<&mut mew_client_core::DaemonEntry> {
        self.inner.get_mut(&id.into())
    }

    pub fn list(&self) -> Vec<DaemonEntry> {
        self.inner.list().into_iter().map(Into::into).collect()
    }

    pub fn touch(&mut self, id: &DaemonId, version: Option<String>) {
        self.inner.touch(&id.into(), version);
    }
}
