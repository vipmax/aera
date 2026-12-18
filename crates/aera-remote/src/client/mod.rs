//! Client-side transport, SSH config & `ControlMaster`, daemon bootstrap, profile sync, and host pool.

pub mod bootstrap;
pub mod connection;
pub mod profile_sync;
pub mod ssh_config;
pub mod ssh_transport;

use std::collections::HashMap;
use std::sync::Arc;

pub use bootstrap::{
    BootstrapOptions, DEFAULT_RELEASE_REPO_URL, DaemonBootstrap, RemoteDaemonInfo,
    default_release_base_url,
};
pub use connection::{
    ClientOptions, ConnectionState, IncomingStreamMsg, LocalProxyTransport, ProxySpawnMode,
    ProxyTransportFactory, ProxyTransportProcess, RemoteFsStat, RemoteHostClient, RemotePtyHandle,
    RemoteReadFileResult, RemoteSessionHandle, RemoteWatchHandle,
};
pub use profile_sync::{ProfileSyncClient, ProfileSyncReport};
pub use ssh_config::{SshConfigHostEntry, SshConfigParser};
pub use ssh_transport::{SshControlMaster, SshProxyTransport, build_terminal_ssh_args_for};

use crate::protocol::rpc::{RemoteHostId, RpcRequest, RpcResponse};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RemoteHostConfig {
    pub id: RemoteHostId,
    pub name: String,
    /// Either an alias from `~/.ssh/config` or `user@host` / IP.
    pub ssh_target: String,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub extra_ssh_args: Vec<String>,
    pub default_cwd: Option<String>,
    pub auto_sync_profiles: bool,
    pub upload_binary_over_ssh: bool,
}

impl RemoteHostConfig {
    #[must_use]
    pub fn local_test(id: impl Into<String>) -> Self {
        let id_str = id.into();
        Self {
            id: RemoteHostId(id_str.clone()),
            name: id_str,
            ssh_target: "localhost".to_string(),
            port: None,
            identity_file: None,
            extra_ssh_args: Vec::new(),
            default_cwd: None,
            auto_sync_profiles: false,
            upload_binary_over_ssh: false,
        }
    }
}

/// Application-level pool of connected remote hosts.
#[derive(Debug, Default)]
pub struct RemoteHostManager {
    hosts: HashMap<RemoteHostId, Arc<RemoteHostClient>>,
}

impl RemoteHostManager {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, host_id: RemoteHostId, client: Arc<RemoteHostClient>) {
        self.hosts.insert(host_id, client);
    }

    #[must_use]
    pub fn get(&self, host_id: &RemoteHostId) -> Option<&Arc<RemoteHostClient>> {
        self.hosts.get(host_id)
    }

    pub fn remove(&mut self, host_id: &RemoteHostId) -> Option<Arc<RemoteHostClient>> {
        self.hosts.remove(host_id)
    }

    pub async fn shutdown_all(&mut self) {
        for (_, client) in self.hosts.drain() {
            let _ = client.call(RpcRequest::ShutdownDaemon).await;
            client.shutdown().await;
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.hosts.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hosts.is_empty()
    }
}

pub fn ensure_ok_ack(resp: RpcResponse) -> Result<(), crate::protocol::rpc::RemoteError> {
    match resp {
        RpcResponse::Ack => Ok(()),
        other => Err(crate::protocol::rpc::RemoteError::new(
            crate::protocol::rpc::RemoteErrorCode::Internal,
            format!("unexpected RPC response (expected Ack): {other:?}"),
        )),
    }
}
