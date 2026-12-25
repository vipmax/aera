//! Multiplexed host connection, priority writer, heartbeat, and auto-reconnect with `after_seq` replay.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use bytes::Bytes;
use futures::FutureExt as _;
use futures::future::BoxFuture;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, DuplexStream};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{Notify, oneshot, watch};

use crate::client::RemoteHostConfig;
use crate::protocol::rpc::{
    RemoteCommitFileChange, RemoteComparisonTarget, RemoteDirListing, RemoteError, RemoteErrorCode,
    RemoteGitCommit, RemoteHostId, RemotePlatform, RemotePtySummary, RemoteSessionSummary,
    RemoteSystemPrompt, RemoteTurnDiffSummary, RemoteTurnFallbackDiff, RemoteTurnRevertOutcome,
    RemoteWorktree, RpcRequest, RpcResponse,
};
use crate::protocol::stream::{
    RemoteRepoWatchEvent, RemoteSearchStreamEvent, StreamEventTag, decode_stream_event,
};
use crate::protocol::{
    EXIT_CODE_SERVER_NOT_RUNNING, FILE_CHUNK_SIZE, FrameCodec, FrameKind, MAX_FRAME_PAYLOAD,
    PROTOCOL_VERSION, is_compatible_daemon_version,
};

const MAX_EARLY_STREAM_BUFFERS: usize = 64;
const MAX_EARLY_EVENTS_PER_STREAM: usize = 4096;

static SHARED_TOKIO_RT: OnceLock<anyhow::Result<tokio::runtime::Runtime>> = OnceLock::new();

fn resolve_tokio_handle() -> anyhow::Result<tokio::runtime::Handle> {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        return Ok(handle);
    }
    let res = SHARED_TOKIO_RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .context("failed initializing shared tokio runtime for aera-remote")
    });
    match res {
        Ok(rt) => Ok(rt.handle().clone()),
        Err(err) => Err(anyhow::anyhow!("{err}")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Disconnected,
    Connecting {
        step: String,
    },
    Connected {
        daemon_boot_id: u64,
        rtt_ms: u32,
        platform: RemotePlatform,
        remote_home: Arc<str>,
    },
    Degraded {
        missed_heartbeats: u8,
    },
    Reconnecting {
        attempt: u8,
        next_retry_ms: u64,
    },
    ServerRestarted,
    Failed {
        error: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OutboundPriority {
    /// `Ping`, `Pong`, `CancelRequest`, `PermissionReply`, `AcpCommand` (high-priority control ops).
    High = 0,
    /// Normal RPC (`ReadDirs`, `ReadFile`, `GitSnapshot`, `SessionStart`, `SessionAttach`).
    Normal = 1,
    /// File chunks and profile uploads (`64 KiB`).
    Bulk = 2,
}

#[derive(Debug, Clone)]
pub struct OutboundFrame {
    pub priority: OutboundPriority,
    pub kind: FrameKind,
    pub id: u64,
    pub raw_bytes: bool,
    pub payload: Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncomingStreamMsg {
    Event {
        seq: u64,
        tag: StreamEventTag,
        payload: Bytes,
    },
    Chunk(Bytes),
    End,
    EndWithPayload(Bytes),
    ServerRestarted,
    Closed(String),
    Failed(RemoteError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteFsStat {
    pub exists: bool,
    pub is_dir: bool,
    pub size: u64,
    pub sha256: Option<[u8; 32]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteReadFileResult {
    pub bytes: Vec<u8>,
    pub sha256: [u8; 32],
    pub is_binary: bool,
}

/// Handle to a live remote ACP session subscription that tracks stream ID migrations across reconnects.
#[derive(Debug, Clone)]
pub struct RemoteSessionHandle {
    current_stream_id: Arc<AtomicU64>,
}

impl RemoteSessionHandle {
    #[must_use]
    pub fn current_stream_id(&self) -> u64 {
        self.current_stream_id.load(Ordering::Acquire)
    }
}

/// Handle to a live remote filesystem/git watch subscription that tracks stream ID migrations across reconnects.
#[derive(Debug, Clone)]
pub struct RemoteWatchHandle {
    current_stream_id: Arc<AtomicU64>,
}

impl RemoteWatchHandle {
    #[must_use]
    pub fn current_stream_id(&self) -> u64 {
        self.current_stream_id.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone)]
pub struct ClientOptions {
    pub client_id: String,
    pub heartbeat_interval: Duration,
    pub heartbeat_timeout: Duration,
    pub max_missed_heartbeats: u8,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            client_id: format!("aera-client-{}", std::process::id()),
            heartbeat_interval: Duration::from_secs(3),
            heartbeat_timeout: Duration::from_secs(3),
            max_missed_heartbeats: 2,
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(15),
        }
    }
}

#[derive(Debug)]
pub struct ProxyTransportProcess {
    inner: ProxyTransportInner,
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // `Process` is the dominant production variant; avoid extra heap boxing.
enum ProxyTransportInner {
    Process {
        child: Child,
        stdin: ChildStdin,
        stdout: ChildStdout,
    },
    InMemory {
        stream: DuplexStream,
    },
}

impl ProxyTransportProcess {
    #[must_use]
    pub fn from_child(child: Child, stdin: ChildStdin, stdout: ChildStdout) -> Self {
        Self {
            inner: ProxyTransportInner::Process {
                child,
                stdin,
                stdout,
            },
        }
    }

    #[must_use]
    pub fn from_duplex(stream: DuplexStream) -> Self {
        Self {
            inner: ProxyTransportInner::InMemory { stream },
        }
    }

    /// Creates a connected pair of an in-memory [`ProxyTransportProcess`] and the
    /// server-side [`DuplexStream`] with the given per-direction buffer capacity.
    #[must_use]
    pub fn in_memory(max_buf_size: usize) -> (Self, DuplexStream) {
        let (client, server) = tokio::io::duplex(max_buf_size);
        (Self::from_duplex(client), server)
    }
}

enum ProxyLifecycle {
    Process(Box<Child>),
    InMemory,
}

impl ProxyLifecycle {
    fn pid(&self) -> u32 {
        match self {
            Self::Process(child) => child.id().unwrap_or(0),
            Self::InMemory => 0,
        }
    }

    async fn kill(&mut self) {
        if let Self::Process(child) = self {
            let _ = child.kill().await;
        }
    }

    async fn wait_exit_code_or_kill(&mut self, timeout: Duration) -> Option<i32> {
        let Self::Process(child) = self else {
            return None;
        };
        if let Ok(Ok(status)) = tokio::time::timeout(timeout, child.wait()).await {
            status.code()
        } else {
            let _ = child.kill().await;
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxySpawnMode {
    Normal,
    Reconnect,
    ReplaceDaemon,
}

pub trait ProxyTransportFactory: std::fmt::Debug + Send + Sync {
    fn spawn_proxy(
        &self,
        mode: ProxySpawnMode,
    ) -> BoxFuture<'static, anyhow::Result<ProxyTransportProcess>>;
}

/// Spawns a local `aera-remote proxy` process (used for localhost E2E tests and local dev).
#[derive(Debug, Clone)]
pub struct LocalProxyTransport {
    pub binary_path: PathBuf,
    pub identifier: String,
    pub socket_dir: Option<PathBuf>,
    pub env_overrides: BTreeMap<String, String>,
}

impl ProxyTransportFactory for LocalProxyTransport {
    fn spawn_proxy(
        &self,
        mode: ProxySpawnMode,
    ) -> BoxFuture<'static, anyhow::Result<ProxyTransportProcess>> {
        let binary_path = self.binary_path.clone();
        let identifier = self.identifier.clone();
        let socket_dir = self.socket_dir.clone();
        let env_overrides = self.env_overrides.clone();

        Box::pin(async move {
            let mut cmd = Command::new(&binary_path);
            cmd.arg("proxy").arg("--identifier").arg(&identifier);
            if let Some(dir) = &socket_dir {
                cmd.arg("--socket-dir").arg(dir);
            }
            match mode {
                ProxySpawnMode::Normal => {}
                ProxySpawnMode::Reconnect => {
                    cmd.arg("--reconnect");
                }
                ProxySpawnMode::ReplaceDaemon => {
                    cmd.arg("--replace-daemon");
                }
            }
            cmd.envs(&env_overrides)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let mut child = cmd
                .spawn()
                .with_context(|| format!("failed spawning {}", binary_path.display()))?;
            let stdin = child.stdin.take().context("missing proxy child stdin")?;
            let stdout = child.stdout.take().context("missing proxy child stdout")?;
            Ok(ProxyTransportProcess::from_child(child, stdin, stdout))
        })
    }
}

#[derive(Debug, Clone)]
pub struct RemotePtyHandle {
    pub pty_id: String,
    pub cwd: String,
    pub running: bool,
    pub exit_code: Option<i32>,
    pub truncated: bool,
    current_stream_id: Arc<AtomicU64>,
    cols: Arc<AtomicU16>,
    rows: Arc<AtomicU16>,
}

impl RemotePtyHandle {
    #[must_use]
    pub fn stream_id(&self) -> u64 {
        self.current_stream_id.load(Ordering::Acquire)
    }

    pub fn update_size(&self, cols: u16, rows: u16) {
        self.cols.store(cols.max(1), Ordering::Release);
        self.rows.store(rows.max(1), Ordering::Release);
    }
}

#[derive(Debug, Clone)]
enum SubscriptionKind {
    AcpSession {
        session_id: String,
        last_seq: Arc<AtomicU64>,
        current_stream_id: Arc<AtomicU64>,
    },
    PtySession {
        pty_id: String,
        last_seq: Arc<AtomicU64>,
        cols: Arc<AtomicU16>,
        rows: Arc<AtomicU16>,
        current_stream_id: Arc<AtomicU64>,
    },
    RepoWatch {
        root: String,
        current_stream_id: Arc<AtomicU64>,
    },
    BinaryStream,
}

struct ActiveSubscription {
    kind: SubscriptionKind,
    tx: async_channel::Sender<IncomingStreamMsg>,
}

struct OutboundQueues {
    high_tx: async_channel::Sender<OutboundFrame>,
    high_rx: async_channel::Receiver<OutboundFrame>,
    normal_tx: async_channel::Sender<OutboundFrame>,
    normal_rx: async_channel::Receiver<OutboundFrame>,
    bulk_tx: async_channel::Sender<OutboundFrame>,
    bulk_rx: async_channel::Receiver<OutboundFrame>,
}

impl OutboundQueues {
    fn new() -> Self {
        let (high_tx, high_rx) = async_channel::unbounded();
        let (normal_tx, normal_rx) = async_channel::unbounded();
        let (bulk_tx, bulk_rx) = async_channel::unbounded();
        Self {
            high_tx,
            high_rx,
            normal_tx,
            normal_rx,
            bulk_tx,
            bulk_rx,
        }
    }

    fn drain_all(&self) {
        while self.high_rx.try_recv().is_ok() {}
        while self.normal_rx.try_recv().is_ok() {}
        while self.bulk_rx.try_recv().is_ok() {}
    }
}

/// Multiplexed connection manager for a single remote host.
pub struct RemoteHostClient {
    host_id: RemoteHostId,
    config: RemoteHostConfig,
    options: ClientOptions,
    transport: Arc<dyn ProxyTransportFactory>,
    state_tx: watch::Sender<ConnectionState>,
    state_rx: watch::Receiver<ConnectionState>,
    next_req_id: AtomicU64,
    next_idempotency_key: AtomicU64,
    queues: OutboundQueues,
    pending_rpcs: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<RpcResponse, RemoteError>>>>>,
    pending_pongs: Arc<Mutex<HashMap<u64, oneshot::Sender<Instant>>>>,
    subscriptions: Arc<Mutex<HashMap<u64, ActiveSubscription>>>,
    early_stream_events: Arc<Mutex<HashMap<u64, VecDeque<IncomingStreamMsg>>>>,
    last_hello_sessions: Mutex<Vec<RemoteSessionSummary>>,
    last_remote_home: Mutex<Option<Arc<str>>>,
    current_proxy_pid: AtomicU32,
    connection_epoch: AtomicU32,
    server_restarted_count: AtomicU64,
    shutdown_flag: AtomicBool,
    shutdown_notify: Notify,
    force_reconnect_notify: Notify,
    supervisor_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl std::fmt::Debug for RemoteHostClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteHostClient")
            .field("host_id", &self.host_id)
            .field("state", &*self.state_rx.borrow())
            .finish_non_exhaustive()
    }
}

impl Drop for RemoteHostClient {
    fn drop(&mut self) {
        self.shutdown_flag.store(true, Ordering::Release);
        self.shutdown_notify.notify_waiters();
        if let Ok(mut guard) = self.supervisor_handle.lock()
            && let Some(handle) = guard.take()
        {
            handle.abort();
        }
    }
}

fn seed_idempotency_key() -> u64 {
    use std::hash::{BuildHasher as _, Hasher as _};
    static CLIENT_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = CLIENT_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0u64, |d| d.as_nanos() as u64);
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u64(nanos);
    hasher.write_u32(std::process::id());
    hasher.write_u64(seq);
    hasher.finish().max(1)
}

impl RemoteHostClient {
    pub fn connect(
        config: RemoteHostConfig,
        transport: Arc<dyn ProxyTransportFactory>,
        options: ClientOptions,
    ) -> anyhow::Result<Arc<Self>> {
        let rt_handle = resolve_tokio_handle()?;
        let (state_tx, state_rx) = watch::channel(ConnectionState::Connecting {
            step: "Starting proxy".to_string(),
        });

        let client = Arc::new(Self {
            host_id: config.id.clone(),
            config,
            options,
            transport,
            state_tx,
            state_rx,
            next_req_id: AtomicU64::new(1),
            next_idempotency_key: AtomicU64::new(seed_idempotency_key()),
            queues: OutboundQueues::new(),
            pending_rpcs: Arc::new(Mutex::new(HashMap::new())),
            pending_pongs: Arc::new(Mutex::new(HashMap::new())),
            subscriptions: Arc::new(Mutex::new(HashMap::new())),
            early_stream_events: Arc::new(Mutex::new(HashMap::new())),
            last_hello_sessions: Mutex::new(Vec::new()),
            last_remote_home: Mutex::new(None),
            current_proxy_pid: AtomicU32::new(0),
            connection_epoch: AtomicU32::new(0),
            server_restarted_count: AtomicU64::new(0),
            shutdown_flag: AtomicBool::new(false),
            shutdown_notify: Notify::new(),
            force_reconnect_notify: Notify::new(),
            supervisor_handle: Mutex::new(None),
        });

        let client_loop = Arc::clone(&client);
        let handle = rt_handle.spawn(async move {
            client_loop.supervisor_loop().await;
        });
        if let Ok(mut guard) = client.supervisor_handle.lock() {
            *guard = Some(handle);
        }
        Ok(client)
    }

    #[must_use]
    pub fn host_id(&self) -> &RemoteHostId {
        &self.host_id
    }

    #[must_use]
    pub fn config(&self) -> &RemoteHostConfig {
        &self.config
    }

    #[must_use]
    pub fn subscribe_state(&self) -> watch::Receiver<ConnectionState> {
        self.state_rx.clone()
    }

    #[must_use]
    pub fn state(&self) -> ConnectionState {
        self.state_rx.borrow().clone()
    }

    #[must_use]
    pub fn remote_home(&self) -> Option<String> {
        if let Ok(guard) = self.last_remote_home.lock()
            && let Some(ref home) = *guard
        {
            return Some(home.as_ref().to_string());
        }
        match self.state() {
            ConnectionState::Connected { remote_home, .. } => {
                Some(remote_home.as_ref().to_string())
            }
            _ => None,
        }
    }

    #[must_use]
    pub fn next_idempotency_key(&self) -> u64 {
        loop {
            let next = self.next_idempotency_key.fetch_add(1, Ordering::Relaxed);
            if next != 0 {
                return next;
            }
        }
    }

    #[must_use]
    pub fn current_proxy_pid(&self) -> Option<u32> {
        let pid = self.current_proxy_pid.load(Ordering::Acquire);
        (pid != 0).then_some(pid)
    }

    /// Monotonically increasing counter incremented each time a new transport
    /// handshake (`HelloAck`) transitions the client into [`ConnectionState::Connected`].
    /// Heartbeats and `Degraded -> Connected` recoveries on the same transport do not
    /// advance this counter.
    #[must_use]
    pub fn connection_epoch(&self) -> u32 {
        self.connection_epoch.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn server_restarted_count(&self) -> u64 {
        self.server_restarted_count.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn cached_hello_sessions(&self) -> Vec<RemoteSessionSummary> {
        self.last_hello_sessions
            .lock()
            .map_or_default(|g| g.clone())
    }

    pub async fn list_sessions(&self) -> Result<Vec<RemoteSessionSummary>, RemoteError> {
        let resp = self.call(RpcRequest::SessionList).await?;
        let RpcResponse::SessionList { sessions } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to SessionList: {resp:?}"),
            ));
        };
        Ok(sessions)
    }

    pub async fn kill_session(&self, session_id: impl Into<String>) -> Result<(), RemoteError> {
        let resp = self
            .call(RpcRequest::SessionKill {
                session_id: session_id.into(),
            })
            .await?;
        let RpcResponse::Ack = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to SessionKill: {resp:?}"),
            ));
        };
        Ok(())
    }

    pub async fn wait_connected(&self, timeout: Duration) -> Result<(), RemoteError> {
        let mut rx = self.subscribe_state();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match &*rx.borrow() {
                ConnectionState::Connected { .. } => return Ok(()),
                ConnectionState::Failed { error } => {
                    return Err(RemoteError::new(
                        RemoteErrorCode::Disconnected,
                        error.clone(),
                    ));
                }
                _ => {}
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(RemoteError::new(
                    RemoteErrorCode::Disconnected,
                    "timed out waiting for remote connection",
                ));
            }
            if tokio::time::timeout(remaining, rx.changed()).await.is_err() {
                return Err(RemoteError::new(
                    RemoteErrorCode::Disconnected,
                    "timed out waiting for remote connection",
                ));
            }
            if rx.has_changed().is_err() {
                return Err(RemoteError::new(
                    RemoteErrorCode::Disconnected,
                    "connection state channel closed",
                ));
            }
        }
    }

    pub async fn call(&self, req: RpcRequest) -> Result<RpcResponse, RemoteError> {
        let (_req_id, fut) = self.call_cancellable(req).await;
        fut.await
    }

    pub async fn call_cancellable(
        &self,
        req: RpcRequest,
    ) -> (
        u64,
        impl Future<Output = Result<RpcResponse, RemoteError>> + Send + 'static,
    ) {
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let priority = rpc_priority(&req);
        let (tx, rx) = oneshot::channel();

        let serialized = serde_json::to_vec(&req).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed serializing RpcRequest: {err}"),
            )
        });

        let fut: BoxFuture<'static, Result<RpcResponse, RemoteError>> = match serialized {
            Err(err) => Box::pin(async move { Err(err) }),
            Ok(bytes) => {
                if let Ok(mut pending) = self.pending_rpcs.lock() {
                    pending.insert(req_id, tx);
                }
                let frame = OutboundFrame {
                    priority,
                    kind: FrameKind::Request,
                    id: req_id,
                    raw_bytes: false,
                    payload: Bytes::from(bytes),
                };
                let send_ok = self.enqueue_frame(frame).await;
                let pending_map = Arc::clone(&self.pending_rpcs);
                Box::pin(async move {
                    if !send_ok {
                        if let Ok(mut pending) = pending_map.lock() {
                            pending.remove(&req_id);
                        }
                        return Err(RemoteError::new(
                            RemoteErrorCode::Disconnected,
                            "outbound channel closed",
                        ));
                    }
                    match rx.await {
                        Ok(res) => res,
                        Err(_) => Err(RemoteError::new(
                            RemoteErrorCode::Disconnected,
                            "connection dropped before RPC response arrived",
                        )),
                    }
                })
            }
        };

        (req_id, fut)
    }

    pub async fn cancel_request(&self, req_id: u64) {
        let _ = self
            .enqueue_frame(OutboundFrame {
                priority: OutboundPriority::High,
                kind: FrameKind::CancelRequest,
                id: req_id,
                raw_bytes: true,
                payload: Bytes::new(),
            })
            .await;
    }

    /// Starts an ACP session and registers an auto-replaying subscription.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_session(
        &self,
        agent_id: String,
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        remote_cwd: String,
        resume_session_id: Option<String>,
        system_prompt: Option<RemoteSystemPrompt>,
    ) -> Result<
        (
            String,
            RemoteSessionHandle,
            async_channel::Receiver<IncomingStreamMsg>,
        ),
        RemoteError,
    > {
        let idempotency_key = self.next_idempotency_key();
        let resp = self
            .call(RpcRequest::SessionStart {
                idempotency_key,
                agent_id,
                command,
                args,
                env,
                remote_cwd,
                resume_session_id,
                system_prompt,
            })
            .await?;

        let RpcResponse::SessionStarted {
            session_id,
            stream_id,
        } = resp
        else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to SessionStart: {resp:?}"),
            ));
        };

        let (handle, rx) = self.register_session_subscription(stream_id, session_id.clone(), 0);
        Ok((session_id, handle, rx))
    }

    /// Subscribes to an ACP session with automatic `after_seq` replay on reconnects.
    pub async fn attach_session(
        &self,
        session_id: String,
        after_seq: u64,
    ) -> Result<
        (
            RemoteSessionHandle,
            async_channel::Receiver<IncomingStreamMsg>,
        ),
        RemoteError,
    > {
        let resp = self
            .call(RpcRequest::SessionAttach {
                session_id: session_id.clone(),
                after_seq,
            })
            .await?;

        let RpcResponse::SessionAttached {
            stream_id,
            head_seq: _,
        } = resp
        else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to SessionAttach: {resp:?}"),
            ));
        };

        let (handle, rx) = self.register_session_subscription(stream_id, session_id, after_seq);
        Ok((handle, rx))
    }

    /// Removes a local ACP session subscription without issuing an RPC (e.g., when already disconnected).
    pub fn unregister_session(&self, handle: &RemoteSessionHandle) {
        let _ = self.unregister_handle(&handle.current_stream_id);
    }

    /// Detaches an ACP session stream using its latest migrated `stream_id` and cleans up local state.
    pub async fn detach_session(&self, handle: &RemoteSessionHandle) -> Result<(), RemoteError> {
        let stream_id = self.unregister_handle(&handle.current_stream_id);
        let resp = self.call(RpcRequest::SessionDetach { stream_id }).await?;
        let RpcResponse::Ack = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to SessionDetach: {resp:?}"),
            ));
        };
        Ok(())
    }

    /// Number of currently tracked client-side stream subscriptions.
    #[must_use]
    pub fn active_subscription_count(&self) -> usize {
        self.subscriptions.lock().map_or(0, |g| g.len())
    }

    /// Downloads a binary stream by `stream_id` into a bounded buffer.
    pub async fn read_binary_stream(
        &self,
        stream_id: u64,
        total_bytes: u64,
    ) -> Result<Vec<u8>, RemoteError> {
        let max = MAX_FRAME_PAYLOAD * 16; // 256 MiB hard cap
        let total = usize::try_from(total_bytes).unwrap_or(usize::MAX);
        if total > max {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("binary stream total_bytes {total_bytes} exceeds cap {max}"),
            ));
        }

        let (tx, rx) = async_channel::unbounded();
        self.register_binary_subscription(stream_id, tx);

        let mut out = Vec::with_capacity(total);
        while let Ok(msg) = rx.recv().await {
            match msg {
                IncomingStreamMsg::Chunk(bytes) => {
                    if out.len().saturating_add(bytes.len()) > max {
                        self.unregister_subscription(stream_id);
                        return Err(RemoteError::new(
                            RemoteErrorCode::Internal,
                            "binary stream exceeded size cap",
                        ));
                    }
                    out.extend_from_slice(&bytes);
                }
                IncomingStreamMsg::End | IncomingStreamMsg::EndWithPayload(_) => {
                    self.unregister_subscription(stream_id);
                    return Ok(out);
                }
                IncomingStreamMsg::ServerRestarted => {
                    self.unregister_subscription(stream_id);
                    return Err(RemoteError::new(
                        RemoteErrorCode::Disconnected,
                        "remote server restarted during stream",
                    ));
                }
                IncomingStreamMsg::Closed(reason) => {
                    self.unregister_subscription(stream_id);
                    return Err(RemoteError::new(RemoteErrorCode::Disconnected, reason));
                }
                IncomingStreamMsg::Failed(err) => {
                    self.unregister_subscription(stream_id);
                    return Err(err);
                }
                IncomingStreamMsg::Event { .. } => {}
            }
        }
        self.unregister_subscription(stream_id);
        Err(RemoteError::new(
            RemoteErrorCode::Disconnected,
            "binary stream closed before StreamEnd",
        ))
    }

    /// Streams binary data in `64 KiB` bulk chunks without base64 overhead and awaits commit ack.
    pub async fn write_binary_stream(
        &self,
        stream_id: u64,
        data: &[u8],
    ) -> Result<(), RemoteError> {
        self.write_binary_stream_ack(stream_id, data)
            .await
            .map(|_| ())
    }

    async fn await_upload_ack(
        &self,
        stream_id: u64,
        rx: async_channel::Receiver<IncomingStreamMsg>,
    ) -> Result<Bytes, RemoteError> {
        while let Ok(msg) = rx.recv().await {
            match msg {
                IncomingStreamMsg::End => {
                    self.unregister_subscription(stream_id);
                    return Ok(Bytes::new());
                }
                IncomingStreamMsg::EndWithPayload(payload) => {
                    self.unregister_subscription(stream_id);
                    return Ok(payload);
                }
                IncomingStreamMsg::Failed(err) => {
                    self.unregister_subscription(stream_id);
                    return Err(err);
                }
                IncomingStreamMsg::Closed(reason) => {
                    self.unregister_subscription(stream_id);
                    return Err(RemoteError::new(RemoteErrorCode::Internal, reason));
                }
                IncomingStreamMsg::ServerRestarted => {
                    self.unregister_subscription(stream_id);
                    return Err(RemoteError::new(
                        RemoteErrorCode::Disconnected,
                        "remote server restarted during upload",
                    ));
                }
                IncomingStreamMsg::Chunk(_) | IncomingStreamMsg::Event { .. } => {}
            }
        }
        self.unregister_subscription(stream_id);
        Err(RemoteError::new(
            RemoteErrorCode::Disconnected,
            "upload stream closed before commit confirmation",
        ))
    }

    /// Streams binary data in `64 KiB` bulk chunks and returns any trailing payload sent with `StreamEnd`.
    pub async fn write_binary_stream_ack(
        &self,
        stream_id: u64,
        data: &[u8],
    ) -> Result<Bytes, RemoteError> {
        let (tx, rx) = async_channel::unbounded();
        self.register_binary_subscription(stream_id, tx);

        for chunk in data.chunks(FILE_CHUNK_SIZE) {
            let ok = self
                .enqueue_frame(OutboundFrame {
                    priority: OutboundPriority::Bulk,
                    kind: FrameKind::StreamChunk,
                    id: stream_id,
                    raw_bytes: true,
                    payload: Bytes::copy_from_slice(chunk),
                })
                .await;
            if !ok {
                self.unregister_subscription(stream_id);
                return Err(RemoteError::new(
                    RemoteErrorCode::Disconnected,
                    "failed enqueueing StreamChunk",
                ));
            }
        }
        let ok = self
            .enqueue_frame(OutboundFrame {
                priority: OutboundPriority::Bulk,
                kind: FrameKind::StreamEnd,
                id: stream_id,
                raw_bytes: true,
                payload: Bytes::new(),
            })
            .await;
        if !ok {
            self.unregister_subscription(stream_id);
            return Err(RemoteError::new(
                RemoteErrorCode::Disconnected,
                "failed enqueueing StreamEnd",
            ));
        }

        self.await_upload_ack(stream_id, rx).await
    }

    async fn fs_stat_inner(
        &self,
        path: String,
        include_sha256: bool,
    ) -> Result<RemoteFsStat, RemoteError> {
        let resp = self
            .call(RpcRequest::FsStat {
                path,
                include_sha256,
            })
            .await?;
        let RpcResponse::FsStat {
            exists,
            is_dir,
            size,
            sha256,
        } = resp
        else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to FsStat: {resp:?}"),
            ));
        };
        Ok(RemoteFsStat {
            exists,
            is_dir,
            size,
            sha256,
        })
    }

    pub async fn fs_stat(&self, path: impl Into<String>) -> Result<RemoteFsStat, RemoteError> {
        self.fs_stat_inner(path.into(), true).await
    }

    /// Lightweight stat that skips server-side SHA-256 file hashing.
    pub async fn fs_stat_metadata(
        &self,
        path: impl Into<String>,
    ) -> Result<RemoteFsStat, RemoteError> {
        self.fs_stat_inner(path.into(), false).await
    }

    pub async fn fs_read_dirs_batch(
        &self,
        paths: Vec<String>,
    ) -> Result<Vec<RemoteDirListing>, RemoteError> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let resp = self.call(RpcRequest::FsReadDirsBatch { paths }).await?;
        let RpcResponse::FsDirsBatch { dirs } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to FsReadDirsBatch: {resp:?}"),
            ));
        };
        Ok(dirs)
    }

    pub async fn fs_read_file(
        &self,
        path: impl Into<String>,
        max_bytes: u64,
    ) -> Result<RemoteReadFileResult, RemoteError> {
        let resp = self
            .call(RpcRequest::FsReadFile {
                path: path.into(),
                max_bytes,
            })
            .await?;
        let RpcResponse::FsFileReady {
            download_stream_id,
            total_bytes,
            sha256,
            is_binary,
        } = resp
        else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to FsReadFile: {resp:?}"),
            ));
        };
        let bytes = self
            .read_binary_stream(download_stream_id, total_bytes)
            .await?;
        Ok(RemoteReadFileResult {
            bytes,
            sha256,
            is_binary,
        })
    }

    pub async fn fs_write_file(
        &self,
        path: impl Into<String>,
        expected_sha256: Option<[u8; 32]>,
        bytes: &[u8],
    ) -> Result<[u8; 32], RemoteError> {
        let resp = self
            .call(RpcRequest::FsWriteFile {
                path: path.into(),
                expected_sha256,
                total_bytes: bytes.len() as u64,
            })
            .await?;
        let RpcResponse::UploadReady { upload_stream_id } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to FsWriteFile: {resp:?}"),
            ));
        };
        let ack = self
            .write_binary_stream_ack(upload_stream_id, bytes)
            .await?;
        if ack.len() == 32 {
            let mut sha = [0u8; 32];
            sha.copy_from_slice(&ack);
            Ok(sha)
        } else {
            Ok(Sha256::digest(bytes).into())
        }
    }

    /// Streams a local file directly in `64 KiB` chunks without loading it into memory or blocking
    /// async worker threads.
    pub async fn fs_write_local_file(
        &self,
        path: impl Into<String>,
        expected_sha256: Option<[u8; 32]>,
        local_path: &Path,
        total_bytes: u64,
    ) -> Result<Option<[u8; 32]>, RemoteError> {
        let mut file = tokio::fs::File::open(local_path).await.map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed opening local file: {err}"),
            )
        })?;

        let resp = self
            .call(RpcRequest::FsWriteFile {
                path: path.into(),
                expected_sha256,
                total_bytes,
            })
            .await?;
        let RpcResponse::UploadReady { upload_stream_id } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to FsWriteFile: {resp:?}"),
            ));
        };

        let (tx, rx) = async_channel::unbounded();
        self.register_binary_subscription(upload_stream_id, tx);

        let mut remaining = total_bytes;
        while remaining > 0 {
            let to_read =
                usize::try_from(remaining.min(FILE_CHUNK_SIZE as u64)).unwrap_or(FILE_CHUNK_SIZE);
            let mut chunk = vec![0u8; to_read];
            let n = match file.read(&mut chunk).await {
                Ok(n) => n,
                Err(err) => {
                    self.unregister_subscription(upload_stream_id);
                    return Err(RemoteError::new(
                        RemoteErrorCode::Internal,
                        format!("failed reading local file: {err}"),
                    ));
                }
            };
            if n == 0 {
                self.unregister_subscription(upload_stream_id);
                return Err(RemoteError::new(
                    RemoteErrorCode::Internal,
                    "local file changed size during upload",
                ));
            }
            chunk.truncate(n);
            remaining -= n as u64;
            let ok = self
                .enqueue_frame(OutboundFrame {
                    priority: OutboundPriority::Bulk,
                    kind: FrameKind::StreamChunk,
                    id: upload_stream_id,
                    raw_bytes: true,
                    payload: Bytes::from(chunk),
                })
                .await;
            if !ok {
                self.unregister_subscription(upload_stream_id);
                return Err(RemoteError::new(
                    RemoteErrorCode::Disconnected,
                    "failed enqueueing StreamChunk",
                ));
            }
        }

        let ok = self
            .enqueue_frame(OutboundFrame {
                priority: OutboundPriority::Bulk,
                kind: FrameKind::StreamEnd,
                id: upload_stream_id,
                raw_bytes: true,
                payload: Bytes::new(),
            })
            .await;
        if !ok {
            self.unregister_subscription(upload_stream_id);
            return Err(RemoteError::new(
                RemoteErrorCode::Disconnected,
                "failed enqueueing StreamEnd",
            ));
        }

        let ack = self.await_upload_ack(upload_stream_id, rx).await?;
        if ack.len() == 32 {
            let mut sha = [0u8; 32];
            sha.copy_from_slice(&ack);
            Ok(Some(sha))
        } else {
            Ok(None)
        }
    }

    pub async fn fs_create_file(
        &self,
        parent_dir: impl Into<String>,
        name: impl Into<String>,
    ) -> Result<String, RemoteError> {
        let resp = self
            .call(RpcRequest::FsCreateFile {
                parent_dir: parent_dir.into(),
                name: name.into(),
            })
            .await?;
        let RpcResponse::FsPath { path } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to FsCreateFile: {resp:?}"),
            ));
        };
        Ok(path)
    }

    pub async fn fs_create_dir(
        &self,
        parent_dir: impl Into<String>,
        name: impl Into<String>,
    ) -> Result<String, RemoteError> {
        let resp = self
            .call(RpcRequest::FsCreateDir {
                parent_dir: parent_dir.into(),
                name: name.into(),
            })
            .await?;
        let RpcResponse::FsPath { path } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to FsCreateDir: {resp:?}"),
            ));
        };
        Ok(path)
    }

    pub async fn fs_rename(
        &self,
        path: impl Into<String>,
        new_name: impl Into<String>,
    ) -> Result<String, RemoteError> {
        let resp = self
            .call(RpcRequest::FsRename {
                path: path.into(),
                new_name: new_name.into(),
            })
            .await?;
        let RpcResponse::FsPath { path } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to FsRename: {resp:?}"),
            ));
        };
        Ok(path)
    }

    pub async fn fs_move(
        &self,
        source: impl Into<String>,
        target_dir: impl Into<String>,
    ) -> Result<String, RemoteError> {
        let resp = self
            .call(RpcRequest::FsMove {
                source: source.into(),
                target_dir: target_dir.into(),
            })
            .await?;
        let RpcResponse::FsPath { path } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to FsMove: {resp:?}"),
            ));
        };
        Ok(path)
    }

    pub async fn fs_trash(&self, path: impl Into<String>) -> Result<(), RemoteError> {
        let resp = self.call(RpcRequest::FsTrash { path: path.into() }).await?;
        let RpcResponse::Ack = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to FsTrash: {resp:?}"),
            ));
        };
        Ok(())
    }

    pub async fn git_find_root(
        &self,
        dir: impl Into<String>,
    ) -> Result<Option<String>, RemoteError> {
        let resp = self
            .call(RpcRequest::GitFindRoot { dir: dir.into() })
            .await?;
        let RpcResponse::GitRoot { repo_root } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitFindRoot: {resp:?}"),
            ));
        };
        Ok(repo_root)
    }

    pub async fn git_load_snapshot(
        &self,
        repo_root: impl Into<String>,
        target: RemoteComparisonTarget,
    ) -> Result<Vec<u8>, RemoteError> {
        let resp = self
            .call(RpcRequest::GitLoadSnapshot {
                repo_root: repo_root.into(),
                target,
            })
            .await?;
        let RpcResponse::GitSnapshot {
            stream_id,
            total_bytes,
        } = resp
        else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitLoadSnapshot: {resp:?}"),
            ));
        };
        self.read_binary_stream(stream_id, total_bytes).await
    }

    pub async fn git_load_file_diff(
        &self,
        repo_root: impl Into<String>,
        rel_path: impl Into<String>,
    ) -> Result<Vec<u8>, RemoteError> {
        let resp = self
            .call(RpcRequest::GitLoadFileDiff {
                repo_root: repo_root.into(),
                rel_path: rel_path.into(),
            })
            .await?;
        let RpcResponse::GitSnapshot {
            stream_id,
            total_bytes,
        } = resp
        else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitLoadFileDiff: {resp:?}"),
            ));
        };
        self.read_binary_stream(stream_id, total_bytes).await
    }

    pub async fn git_load_branch_metadata(
        &self,
        repo_root: impl Into<String>,
    ) -> Result<(String, Vec<String>, Vec<RemoteWorktree>), RemoteError> {
        let resp = self
            .call(RpcRequest::GitLoadBranchMetadata {
                repo_root: repo_root.into(),
            })
            .await?;
        let RpcResponse::GitBranchMetadata {
            current_branch,
            local_branches,
            worktrees,
        } = resp
        else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitLoadBranchMetadata: {resp:?}"),
            ));
        };
        Ok((current_branch, local_branches, worktrees))
    }

    pub async fn git_create_worktree(
        &self,
        repo_root: impl Into<String>,
        branch: impl Into<String>,
        base_ref: Option<String>,
    ) -> Result<String, RemoteError> {
        let resp = self
            .call(RpcRequest::GitCreateWorktree {
                repo_root: repo_root.into(),
                branch: branch.into(),
                base_ref,
            })
            .await?;
        let RpcResponse::GitWorktreeCreated { path } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitCreateWorktree: {resp:?}"),
            ));
        };
        Ok(path)
    }

    pub async fn git_remove_worktree(
        &self,
        repo_root: impl Into<String>,
        worktree_path: impl Into<String>,
        force: bool,
    ) -> Result<(), RemoteError> {
        let resp = self
            .call(RpcRequest::GitRemoveWorktree {
                repo_root: repo_root.into(),
                worktree_path: worktree_path.into(),
                force,
            })
            .await?;
        let RpcResponse::Ack = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitRemoveWorktree: {resp:?}"),
            ));
        };
        Ok(())
    }

    pub async fn git_read_commits(
        &self,
        repo_root: impl Into<String>,
        skip: usize,
        limit: usize,
    ) -> Result<(Vec<RemoteGitCommit>, bool), RemoteError> {
        let resp = self
            .call(RpcRequest::GitReadCommits {
                repo_root: repo_root.into(),
                skip,
                limit,
            })
            .await?;
        let RpcResponse::GitCommits { commits, has_more } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitReadCommits: {resp:?}"),
            ));
        };
        Ok((commits, has_more))
    }

    pub async fn git_single_commit(
        &self,
        repo_root: impl Into<String>,
        hash: impl Into<String>,
        include_shortstat: bool,
    ) -> Result<Option<RemoteGitCommit>, RemoteError> {
        let resp = self
            .call(RpcRequest::GitSingleCommit {
                repo_root: repo_root.into(),
                hash: hash.into(),
                include_shortstat,
            })
            .await?;
        let RpcResponse::GitSingleCommit { commit } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitSingleCommit: {resp:?}"),
            ));
        };
        Ok(commit)
    }

    pub async fn git_search_commits(
        &self,
        repo_root: impl Into<String>,
        query: impl Into<String>,
        limit: usize,
    ) -> Result<Vec<RemoteGitCommit>, RemoteError> {
        let resp = self
            .call(RpcRequest::GitSearchCommits {
                repo_root: repo_root.into(),
                query: query.into(),
                limit,
            })
            .await?;
        let RpcResponse::GitCommits { commits, .. } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitSearchCommits: {resp:?}"),
            ));
        };
        Ok(commits)
    }

    pub async fn git_read_commit_files(
        &self,
        repo_root: impl Into<String>,
        hash: impl Into<String>,
    ) -> Result<Vec<RemoteCommitFileChange>, RemoteError> {
        let resp = self
            .call(RpcRequest::GitReadCommitFiles {
                repo_root: repo_root.into(),
                hash: hash.into(),
            })
            .await?;
        let RpcResponse::GitCommitFiles { files } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitReadCommitFiles: {resp:?}"),
            ));
        };
        Ok(files)
    }

    pub async fn git_turn_snapshot(
        &self,
        repo_root: impl Into<String>,
    ) -> Result<serde_json::Value, RemoteError> {
        let resp = self
            .call(RpcRequest::GitTurnSnapshot {
                repo_root: repo_root.into(),
            })
            .await?;
        let RpcResponse::JsonValue(val) = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitTurnSnapshot: {resp:?}"),
            ));
        };
        Ok(val)
    }

    pub async fn git_turn_diff(
        &self,
        repo_root: impl Into<String>,
        pre_snapshot: serde_json::Value,
    ) -> Result<Option<RemoteTurnDiffSummary>, RemoteError> {
        let resp = self
            .call(RpcRequest::GitTurnDiff {
                repo_root: repo_root.into(),
                pre_snapshot,
            })
            .await?;
        let RpcResponse::JsonValue(val) = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitTurnDiff: {resp:?}"),
            ));
        };
        if val.is_null() {
            return Ok(None);
        }
        serde_json::from_value(val).map(Some).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed decoding RemoteTurnDiffSummary: {err}"),
            )
        })
    }

    pub async fn git_turn_revert(
        &self,
        repo_root: impl Into<String>,
        backend_state: serde_json::Value,
        is_reverted: bool,
        files: Vec<String>,
        fallback_diffs: Vec<RemoteTurnFallbackDiff>,
    ) -> Result<RemoteTurnRevertOutcome, RemoteError> {
        let resp = self
            .call(RpcRequest::GitTurnRevert {
                repo_root: repo_root.into(),
                backend_state,
                is_reverted,
                files,
                fallback_diffs,
            })
            .await?;
        let RpcResponse::JsonValue(val) = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitTurnRevert: {resp:?}"),
            ));
        };
        serde_json::from_value(val).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed decoding RemoteTurnRevertOutcome: {err}"),
            )
        })
    }

    pub async fn git_turn_restore(
        &self,
        repo_root: impl Into<String>,
        backend_state: serde_json::Value,
        is_reverted: bool,
        raw_diff: Option<String>,
        fallback_diffs: Vec<RemoteTurnFallbackDiff>,
    ) -> Result<RemoteTurnRevertOutcome, RemoteError> {
        let resp = self
            .call(RpcRequest::GitTurnRestore {
                repo_root: repo_root.into(),
                backend_state,
                is_reverted,
                raw_diff,
                fallback_diffs,
            })
            .await?;
        let RpcResponse::JsonValue(val) = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitTurnRestore: {resp:?}"),
            ));
        };
        serde_json::from_value(val).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed decoding RemoteTurnRevertOutcome: {err}"),
            )
        })
    }

    pub async fn git_turn_load_patch(
        &self,
        repo_root: impl Into<String>,
        backend_state: serde_json::Value,
        files: Vec<String>,
    ) -> Result<Option<String>, RemoteError> {
        let resp = self
            .call(RpcRequest::GitTurnLoadPatch {
                repo_root: repo_root.into(),
                backend_state,
                files,
            })
            .await?;
        let RpcResponse::JsonValue(val) = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitTurnLoadPatch: {resp:?}"),
            ));
        };
        serde_json::from_value(val).map_err(|err| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed decoding patch option: {err}"),
            )
        })
    }

    pub async fn git_turn_restore_checkpoint(
        &self,
        repo_root: impl Into<String>,
        checkpoint: serde_json::Value,
    ) -> Result<bool, RemoteError> {
        let resp = self
            .call(RpcRequest::GitTurnRestoreCheckpoint {
                repo_root: repo_root.into(),
                checkpoint,
            })
            .await?;
        let RpcResponse::JsonValue(val) = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to GitTurnRestoreCheckpoint: {resp:?}"),
            ));
        };
        Ok(val.as_bool().unwrap_or(false))
    }

    /// Starts a remote filesystem & git watcher stream with automatic re-subscription
    /// and coalesced `GitStateChanged` delivery on reconnect.
    pub async fn watch_start(
        &self,
        root: impl Into<String>,
    ) -> Result<
        (
            RemoteWatchHandle,
            async_channel::Receiver<RemoteRepoWatchEvent>,
        ),
        RemoteError,
    > {
        let root_str = root.into();
        let resp = self
            .call(RpcRequest::WatchStart {
                root: root_str.clone(),
            })
            .await?;
        let RpcResponse::WatchStarted { stream_id } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to WatchStart: {resp:?}"),
            ));
        };
        let (handle, raw_rx) = self.register_watch_subscription(stream_id, root_str);
        let (ev_tx, ev_rx) = async_channel::unbounded();
        tokio::spawn(async move {
            while let Ok(msg) = raw_rx.recv().await {
                match msg {
                    IncomingStreamMsg::Event {
                        tag: StreamEventTag::RepoWatch,
                        payload,
                        ..
                    } => {
                        if let Ok(ev) = serde_json::from_slice::<RemoteRepoWatchEvent>(&payload)
                            && ev_tx.send(ev).await.is_err()
                        {
                            break;
                        }
                    }
                    IncomingStreamMsg::End
                    | IncomingStreamMsg::EndWithPayload(_)
                    | IncomingStreamMsg::ServerRestarted
                    | IncomingStreamMsg::Closed(_)
                    | IncomingStreamMsg::Failed(_) => break,
                    IncomingStreamMsg::Event { .. } | IncomingStreamMsg::Chunk(_) => {}
                }
            }
        });
        Ok((handle, ev_rx))
    }

    pub async fn watch_stop(&self, handle: &RemoteWatchHandle) -> Result<(), RemoteError> {
        let stream_id = self.unregister_handle(&handle.current_stream_id);
        let resp = self.call(RpcRequest::WatchStop { stream_id }).await?;
        let RpcResponse::Ack = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to WatchStop: {resp:?}"),
            ));
        };
        Ok(())
    }

    /// Starts a streaming project search and returns `(req_id, stream_id, rx)`.
    ///
    /// Call `cancel_search(req_id, stream_id)` to cooperatively abort an in-flight search.
    pub async fn project_search_stream(
        &self,
        req: RpcRequest,
    ) -> Result<(u64, u64, async_channel::Receiver<RemoteSearchStreamEvent>), RemoteError> {
        let (req_id, fut) = self.call_cancellable(req).await;
        let resp = fut.await?;
        let RpcResponse::SearchStarted { stream_id } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to ProjectSearch: {resp:?}"),
            ));
        };

        let (raw_tx, raw_rx) = async_channel::unbounded();
        self.register_binary_subscription(stream_id, raw_tx);
        let (ev_tx, ev_rx) = async_channel::unbounded();
        let subs = Arc::clone(&self.subscriptions);
        tokio::spawn(async move {
            while let Ok(msg) = raw_rx.recv().await {
                match msg {
                    IncomingStreamMsg::Event {
                        tag: StreamEventTag::SearchMatchBatch,
                        payload,
                        ..
                    } => {
                        if let Ok(ev) = serde_json::from_slice::<RemoteSearchStreamEvent>(&payload)
                            && ev_tx.send(ev).await.is_err()
                        {
                            break;
                        }
                    }
                    IncomingStreamMsg::End
                    | IncomingStreamMsg::EndWithPayload(_)
                    | IncomingStreamMsg::ServerRestarted
                    | IncomingStreamMsg::Closed(_)
                    | IncomingStreamMsg::Failed(_) => break,
                    IncomingStreamMsg::Event { .. } | IncomingStreamMsg::Chunk(_) => {}
                }
            }
            if let Ok(mut guard) = subs.lock() {
                guard.remove(&stream_id);
            }
        });
        Ok((req_id, stream_id, ev_rx))
    }

    pub async fn cancel_search(&self, req_id: u64, stream_id: u64) {
        self.unregister_subscription(stream_id);
        self.cancel_request(stream_id).await;
        if req_id != stream_id {
            self.cancel_request(req_id).await;
        }
    }

    /// Starts a new persistent PTY session on the remote daemon and attaches a live stream.
    pub async fn pty_start(
        &self,
        cwd: impl Into<String>,
        cols: u16,
        rows: u16,
        shell: Option<String>,
        title: Option<String>,
    ) -> Result<(RemotePtyHandle, async_channel::Receiver<IncomingStreamMsg>), RemoteError> {
        self.ensure_not_disconnected()?;
        let resp = self
            .call(RpcRequest::PtyStart {
                cwd: cwd.into(),
                cols: cols.max(1),
                rows: rows.max(1),
                shell,
                title,
            })
            .await?;
        let RpcResponse::PtyStarted {
            pty_id,
            stream_id,
            cwd,
            cols,
            rows,
            running,
            exit_code,
            last_seq,
        } = resp
        else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to PtyStart: {resp:?}"),
            ));
        };
        Ok(self.register_pty_subscription(
            stream_id, pty_id, cwd, cols, rows, running, exit_code, last_seq, false,
        ))
    }

    /// Attaches to an existing persistent PTY on the remote daemon, replaying bytes with `seq > after_seq`.
    pub async fn pty_attach(
        &self,
        pty_id: impl Into<String>,
        after_seq: u64,
        cols: u16,
        rows: u16,
    ) -> Result<(RemotePtyHandle, async_channel::Receiver<IncomingStreamMsg>), RemoteError> {
        self.ensure_not_disconnected()?;
        let resp = self
            .call(RpcRequest::PtyAttach {
                pty_id: pty_id.into(),
                after_seq,
                cols: cols.max(1),
                rows: rows.max(1),
            })
            .await?;
        let RpcResponse::PtyAttached {
            pty_id,
            stream_id,
            cwd,
            cols,
            rows,
            running,
            exit_code,
            last_seq,
            truncated,
        } = resp
        else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to PtyAttach: {resp:?}"),
            ));
        };
        Ok(self.register_pty_subscription(
            stream_id, pty_id, cwd, cols, rows, running, exit_code, last_seq, truncated,
        ))
    }

    /// Writes raw terminal input bytes into a remote persistent PTY.
    pub async fn pty_input(
        &self,
        pty_id: impl Into<String>,
        data: Vec<u8>,
    ) -> Result<(), RemoteError> {
        self.ensure_not_disconnected()?;
        let resp = self
            .call(RpcRequest::PtyInput {
                pty_id: pty_id.into(),
                data,
            })
            .await?;
        let RpcResponse::Ack = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to PtyInput: {resp:?}"),
            ));
        };
        Ok(())
    }

    /// Resizes a remote persistent PTY and updates the cached size for auto-reconnect.
    pub async fn pty_resize(
        &self,
        handle: &RemotePtyHandle,
        cols: u16,
        rows: u16,
    ) -> Result<(), RemoteError> {
        handle.update_size(cols, rows);
        self.ensure_not_disconnected()?;
        let resp = self
            .call(RpcRequest::PtyResize {
                pty_id: handle.pty_id.clone(),
                cols: cols.max(1),
                rows: rows.max(1),
            })
            .await?;
        let RpcResponse::Ack = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to PtyResize: {resp:?}"),
            ));
        };
        Ok(())
    }

    /// Detaches from a remote PTY stream without killing the remote shell process.
    pub async fn pty_detach(&self, handle: &RemotePtyHandle) -> Result<(), RemoteError> {
        let stream_id = self.unregister_handle(&handle.current_stream_id);
        let resp = self
            .call(RpcRequest::PtyDetach {
                pty_id: handle.pty_id.clone(),
                stream_id,
            })
            .await?;
        let RpcResponse::Ack = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to PtyDetach: {resp:?}"),
            ));
        };
        Ok(())
    }

    /// Permanently kills a remote persistent PTY session on the daemon.
    pub async fn pty_kill(&self, pty_id: impl Into<String>) -> Result<(), RemoteError> {
        self.ensure_not_disconnected()?;
        let resp = self
            .call(RpcRequest::PtyKill {
                pty_id: pty_id.into(),
            })
            .await?;
        let RpcResponse::Ack = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to PtyKill: {resp:?}"),
            ));
        };
        Ok(())
    }

    /// Lists persistent PTY sessions on the remote daemon, optionally filtered by `cwd`.
    pub async fn pty_list(
        &self,
        cwd: Option<String>,
    ) -> Result<Vec<RemotePtySummary>, RemoteError> {
        self.ensure_not_disconnected()?;
        let resp = self.call(RpcRequest::PtyList { cwd }).await?;
        let RpcResponse::PtyList { sessions } = resp else {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                format!("unexpected response to PtyList: {resp:?}"),
            ));
        };
        Ok(sessions)
    }

    fn ensure_not_disconnected(&self) -> Result<(), RemoteError> {
        if self.shutdown_flag.load(Ordering::Acquire) {
            return Err(RemoteError::new(
                RemoteErrorCode::Disconnected,
                "remote host client is shut down",
            ));
        }
        match self.state() {
            ConnectionState::Disconnected => Err(RemoteError::new(
                RemoteErrorCode::Disconnected,
                "remote host client is disconnected",
            )),
            ConnectionState::Failed { error } => {
                Err(RemoteError::new(RemoteErrorCode::Disconnected, error))
            }
            _ => Ok(()),
        }
    }

    pub fn force_reconnect(&self) {
        self.force_reconnect_notify.notify_one();
    }

    pub async fn shutdown(&self) {
        self.shutdown_flag.store(true, Ordering::Release);
        self.shutdown_notify.notify_waiters();
        let handle = self
            .supervisor_handle
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        if let Some(handle) = handle {
            let _ = handle.await;
        }
        let _ = self.state_tx.send(ConnectionState::Disconnected);
    }

    fn register_session_subscription(
        &self,
        stream_id: u64,
        session_id: String,
        after_seq: u64,
    ) -> (
        RemoteSessionHandle,
        async_channel::Receiver<IncomingStreamMsg>,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let last_seq = Arc::new(AtomicU64::new(after_seq));
        let current_stream_id = Arc::new(AtomicU64::new(stream_id));

        let mut subs = self.subscriptions.lock().ok();
        let early = self
            .early_stream_events
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&stream_id));

        if let Some(early_msgs) = early {
            for msg in early_msgs {
                if let IncomingStreamMsg::Event { seq, .. } = &msg {
                    last_seq.fetch_max(*seq, Ordering::AcqRel);
                }
                let _ = tx.try_send(msg);
            }
        }

        if let Some(ref mut map) = subs {
            map.insert(
                stream_id,
                ActiveSubscription {
                    kind: SubscriptionKind::AcpSession {
                        session_id,
                        last_seq,
                        current_stream_id: Arc::clone(&current_stream_id),
                    },
                    tx,
                },
            );
        }
        (RemoteSessionHandle { current_stream_id }, rx)
    }

    #[allow(clippy::too_many_arguments)]
    fn register_pty_subscription(
        &self,
        stream_id: u64,
        pty_id: String,
        cwd: String,
        cols: u16,
        rows: u16,
        running: bool,
        exit_code: Option<i32>,
        initial_seq: u64,
        truncated: bool,
    ) -> (RemotePtyHandle, async_channel::Receiver<IncomingStreamMsg>) {
        let (tx, rx) = async_channel::unbounded();
        let last_seq = Arc::new(AtomicU64::new(initial_seq));
        let current_stream_id = Arc::new(AtomicU64::new(stream_id));
        let cols_arc = Arc::new(AtomicU16::new(cols.max(1)));
        let rows_arc = Arc::new(AtomicU16::new(rows.max(1)));

        let mut subs = self.subscriptions.lock().ok();
        let early = self
            .early_stream_events
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&stream_id));

        if let Some(early_msgs) = early {
            for msg in early_msgs {
                if let IncomingStreamMsg::Event { seq, .. } = &msg {
                    last_seq.fetch_max(*seq, Ordering::AcqRel);
                }
                let _ = tx.try_send(msg);
            }
        }

        if let Some(ref mut map) = subs {
            map.insert(
                stream_id,
                ActiveSubscription {
                    kind: SubscriptionKind::PtySession {
                        pty_id: pty_id.clone(),
                        last_seq,
                        cols: Arc::clone(&cols_arc),
                        rows: Arc::clone(&rows_arc),
                        current_stream_id: Arc::clone(&current_stream_id),
                    },
                    tx,
                },
            );
        }
        (
            RemotePtyHandle {
                pty_id,
                cwd,
                running,
                exit_code,
                truncated,
                current_stream_id,
                cols: cols_arc,
                rows: rows_arc,
            },
            rx,
        )
    }

    fn register_watch_subscription(
        &self,
        stream_id: u64,
        root: String,
    ) -> (
        RemoteWatchHandle,
        async_channel::Receiver<IncomingStreamMsg>,
    ) {
        let (tx, rx) = async_channel::unbounded();
        let current_stream_id = Arc::new(AtomicU64::new(stream_id));

        let mut subs = self.subscriptions.lock().ok();
        let early = self
            .early_stream_events
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&stream_id));

        if let Some(early_msgs) = early {
            for msg in early_msgs {
                let _ = tx.try_send(msg);
            }
        }

        if let Some(ref mut map) = subs {
            map.insert(
                stream_id,
                ActiveSubscription {
                    kind: SubscriptionKind::RepoWatch {
                        root,
                        current_stream_id: Arc::clone(&current_stream_id),
                    },
                    tx,
                },
            );
        }
        (RemoteWatchHandle { current_stream_id }, rx)
    }

    fn register_binary_subscription(
        &self,
        stream_id: u64,
        tx: async_channel::Sender<IncomingStreamMsg>,
    ) {
        let mut subs = self.subscriptions.lock().ok();
        let early = self
            .early_stream_events
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&stream_id));
        if let Some(early_msgs) = early {
            for msg in early_msgs {
                let _ = tx.try_send(msg);
            }
        }
        if let Some(ref mut map) = subs {
            map.insert(
                stream_id,
                ActiveSubscription {
                    kind: SubscriptionKind::BinaryStream,
                    tx,
                },
            );
        }
    }

    fn unregister_subscription(&self, stream_id: u64) {
        if let Ok(mut subs) = self.subscriptions.lock() {
            subs.remove(&stream_id);
        }
    }

    fn unregister_handle(&self, current_stream_id: &AtomicU64) -> u64 {
        if let Ok(mut subs) = self.subscriptions.lock() {
            let stream_id = current_stream_id.load(Ordering::Acquire);
            subs.remove(&stream_id);
            stream_id
        } else {
            current_stream_id.load(Ordering::Acquire)
        }
    }

    async fn enqueue_frame(&self, frame: OutboundFrame) -> bool {
        let tx = match frame.priority {
            OutboundPriority::High => &self.queues.high_tx,
            OutboundPriority::Normal => &self.queues.normal_tx,
            OutboundPriority::Bulk => &self.queues.bulk_tx,
        };
        tx.send(frame).await.is_ok()
    }

    async fn supervisor_loop(self: Arc<Self>) {
        let mut has_connected_once = false;
        let mut prev_boot_id: Option<u64> = None;
        let mut attempt: u8 = 0;
        let mut attempted_daemon_upgrade = false;
        let mut replace_daemon_on_next_spawn = false;

        while !self.shutdown_flag.load(Ordering::Acquire) {
            self.queues.drain_all();
            self.fail_pending_rpcs("connection reconnecting");
            let spawn_mode = if replace_daemon_on_next_spawn {
                ProxySpawnMode::ReplaceDaemon
            } else if has_connected_once {
                ProxySpawnMode::Reconnect
            } else {
                ProxySpawnMode::Normal
            };
            replace_daemon_on_next_spawn = false;

            let _ = self.state_tx.send(if attempt == 0 {
                ConnectionState::Connecting {
                    step: match spawn_mode {
                        ProxySpawnMode::Normal => "Connecting to remote host".to_string(),
                        ProxySpawnMode::Reconnect => "Reconnecting to remote daemon".to_string(),
                        ProxySpawnMode::ReplaceDaemon => {
                            "Restarting updated remote daemon".to_string()
                        }
                    },
                }
            } else {
                ConnectionState::Reconnecting {
                    attempt,
                    next_retry_ms: 0,
                }
            });

            let proc = tokio::select! {
                biased;
                () = self.wait_shutdown() => break,
                res = self.transport.spawn_proxy(spawn_mode) => match res {
                    Ok(proc) => proc,
                    Err(_err) => {
                        if self.shutdown_flag.load(Ordering::Acquire) {
                            break;
                        }
                        attempt = attempt.saturating_add(1);
                        let delay = compute_backoff(attempt, &self.options);
                        let _ = self.state_tx.send(ConnectionState::Reconnecting {
                            attempt,
                            next_retry_ms: delay.as_millis() as u64,
                        });
                        match self.sleep_or_shutdown(delay).await {
                            SleepOutcome::Shutdown => break,
                            SleepOutcome::ForceReconnect => {
                                attempt = 0;
                                continue;
                            }
                            SleepOutcome::Elapsed => continue,
                        }
                    }
                },
            };

            let (conn_dead_tx, mut conn_dead_rx) = oneshot::channel::<String>();
            let (mut lifecycle, writer_handle, reader_handle, stderr_handle) = match proc.inner {
                ProxyTransportInner::Process {
                    mut child,
                    stdin,
                    stdout,
                } => {
                    let writer_handle = self.spawn_writer_task(stdin);
                    let reader_handle = self.spawn_reader_task(stdout, conn_dead_tx);
                    let stderr_handle = child.stderr.take().map(spawn_stderr_drain_task);
                    (
                        ProxyLifecycle::Process(Box::new(child)),
                        writer_handle,
                        reader_handle,
                        stderr_handle,
                    )
                }
                ProxyTransportInner::InMemory { stream } => {
                    let (read_half, write_half) = tokio::io::split(stream);
                    let writer_handle = self.spawn_writer_task(write_half);
                    let reader_handle = self.spawn_reader_task(read_half, conn_dead_tx);
                    (ProxyLifecycle::InMemory, writer_handle, reader_handle, None)
                }
            };

            self.current_proxy_pid
                .store(lifecycle.pid(), Ordering::Release);

            // Handshake Hello/HelloAck (always directly over active pipe).
            let mut forced_reconnect = false;
            let hello_started = Instant::now();
            let hello_fut = self.call(RpcRequest::Hello {
                protocol_version: PROTOCOL_VERSION,
                client_id: self.options.client_id.clone(),
            });
            let hello_res = tokio::select! {
                biased;
                () = self.wait_shutdown() => None,
                res = tokio::time::timeout(Duration::from_secs(10), hello_fut) => res.ok(),
                _ = &mut conn_dead_rx => None,
            };

            match hello_res {
                Some(Ok(RpcResponse::HelloAck {
                    daemon_version,
                    daemon_boot_id,
                    remote_home,
                    platform,
                    active_sessions,
                })) => {
                    if !has_connected_once
                        && !attempted_daemon_upgrade
                        && !is_compatible_daemon_version(
                            &daemon_version,
                            crate::protocol::DAEMON_VERSION,
                        )
                    {
                        attempted_daemon_upgrade = true;
                        let _ = tokio::time::timeout(
                            Duration::from_secs(2),
                            self.call(RpcRequest::ShutdownDaemon),
                        )
                        .await;
                        let _ = tokio::time::timeout(Duration::from_millis(750), &mut conn_dead_rx)
                            .await;
                        self.retire_handshake_proxy(
                            &mut lifecycle,
                            [writer_handle, reader_handle],
                            stderr_handle,
                            "restarting outdated remote daemon",
                        )
                        .await;
                        replace_daemon_on_next_spawn = true;
                        attempt = 0;
                        continue;
                    }

                    let rtt_ms =
                        u32::try_from(hello_started.elapsed().as_millis()).unwrap_or(u32::MAX);

                    if let Some(prev) = prev_boot_id
                        && prev != daemon_boot_id
                    {
                        self.notify_server_restarted();
                    } else if has_connected_once {
                        // Re-subscribe all active ACP sessions and repo watches.
                        self.resubscribe_all().await;
                    }

                    let remote_home: Arc<str> = Arc::from(remote_home);
                    if let Ok(mut guard) = self.last_hello_sessions.lock() {
                        *guard = active_sessions;
                    }
                    if let Ok(mut guard) = self.last_remote_home.lock() {
                        *guard = Some(Arc::clone(&remote_home));
                    }
                    has_connected_once = true;
                    prev_boot_id = Some(daemon_boot_id);
                    attempt = 0;

                    // Consume any stale force-reconnect permit that arrived while connecting so it
                    // does not immediately tear down the freshly established session. Do this
                    // before publishing `Connected` so a caller that observes `Connected` and then
                    // calls `force_reconnect()` is never swallowed.
                    let _ = std::pin::pin!(self.force_reconnect_notify.notified()).now_or_never();

                    self.connection_epoch.fetch_add(1, Ordering::AcqRel);
                    let _ = self.state_tx.send(ConnectionState::Connected {
                        daemon_boot_id,
                        rtt_ms,
                        platform,
                        remote_home: Arc::clone(&remote_home),
                    });

                    let hb_handle =
                        self.spawn_heartbeat_task(daemon_boot_id, platform, remote_home);

                    tokio::select! {
                        biased;
                        () = self.wait_shutdown() => {
                            hb_handle.abort();
                            writer_handle.abort();
                            reader_handle.abort();
                            if let Some(h) = stderr_handle {
                                h.abort();
                            }
                            lifecycle.kill().await;
                            self.current_proxy_pid.store(0, Ordering::Release);
                            self.fail_pending_rpcs("client shutdown");
                            break;
                        }
                        () = self.force_reconnect_notify.notified() => {
                            forced_reconnect = true;
                        }
                        _ = &mut conn_dead_rx => {}
                    }

                    hb_handle.abort();
                    writer_handle.abort();
                    reader_handle.abort();
                    if let Some(h) = stderr_handle {
                        h.abort();
                    }
                }
                // Only a protocol mismatch proves the daemon is incompatible. Any other
                // handshake error is treated as transient: replacing the daemon would kill
                // the user's live ACP sessions for nothing.
                Some(Err(err))
                    if err.code == RemoteErrorCode::ProtocolMismatch
                        && !has_connected_once
                        && !attempted_daemon_upgrade =>
                {
                    attempted_daemon_upgrade = true;
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        self.call(RpcRequest::ShutdownDaemon),
                    )
                    .await;
                    self.retire_handshake_proxy(
                        &mut lifecycle,
                        [writer_handle, reader_handle],
                        stderr_handle,
                        "replacing incompatible remote daemon",
                    )
                    .await;
                    replace_daemon_on_next_spawn = true;
                    attempt = 0;
                    continue;
                }
                _ => {
                    writer_handle.abort();
                    reader_handle.abort();
                    if let Some(h) = stderr_handle {
                        h.abort();
                    }
                }
            }

            self.current_proxy_pid.store(0, Ordering::Release);
            self.fail_pending_rpcs("connection dropped");
            self.fail_pending_pongs();

            // Check if proxy exited with EXIT_CODE_SERVER_NOT_RUNNING (90).
            let exit_code = lifecycle
                .wait_exit_code_or_kill(Duration::from_millis(250))
                .await;

            if self.shutdown_flag.load(Ordering::Acquire) {
                break;
            }

            if exit_code == Some(EXIT_CODE_SERVER_NOT_RUNNING) {
                self.notify_server_restarted();
                has_connected_once = false;
                prev_boot_id = None;
                attempt = 0;
                // Give watchers a brief turn if needed before cold-starting new daemon.
                tokio::task::yield_now().await;
                continue;
            }

            if forced_reconnect {
                attempt = 1;
                let _ = self.state_tx.send(ConnectionState::Reconnecting {
                    attempt: 1,
                    next_retry_ms: 0,
                });
                continue;
            }

            attempt = attempt.saturating_add(1);
            let delay = compute_backoff(attempt, &self.options);
            let _ = self.state_tx.send(ConnectionState::Reconnecting {
                attempt,
                next_retry_ms: delay.as_millis() as u64,
            });
            match self.sleep_or_shutdown(delay).await {
                SleepOutcome::Shutdown => break,
                SleepOutcome::ForceReconnect => {
                    attempt = 0;
                }
                SleepOutcome::Elapsed => {}
            }
        }
    }

    fn notify_server_restarted(&self) {
        self.server_restarted_count.fetch_add(1, Ordering::AcqRel);
        let _ = self.state_tx.send(ConnectionState::ServerRestarted);
        if let Ok(mut subs) = self.subscriptions.lock() {
            for (_, sub) in subs.drain() {
                let _ = sub.tx.try_send(IncomingStreamMsg::ServerRestarted);
            }
        }
        if let Ok(mut early) = self.early_stream_events.lock() {
            early.clear();
        }
    }

    async fn resubscribe_all(&self) {
        enum Target {
            Acp {
                old_stream_id: u64,
                session_id: String,
                after_seq: u64,
                current_stream_id: Arc<AtomicU64>,
            },
            Pty {
                old_stream_id: u64,
                pty_id: String,
                after_seq: u64,
                cols: u16,
                rows: u16,
                current_stream_id: Arc<AtomicU64>,
            },
            Watch {
                old_stream_id: u64,
                root: String,
                current_stream_id: Arc<AtomicU64>,
            },
        }

        let snapshot: Vec<Target> = {
            let Ok(mut subs) = self.subscriptions.lock() else {
                return;
            };
            subs.retain(|_, sub| !sub.tx.is_closed());
            subs.iter()
                .filter_map(|(stream_id, sub)| match &sub.kind {
                    SubscriptionKind::AcpSession {
                        session_id,
                        last_seq,
                        current_stream_id,
                    } => Some(Target::Acp {
                        old_stream_id: *stream_id,
                        session_id: session_id.clone(),
                        after_seq: last_seq.load(Ordering::Acquire),
                        current_stream_id: Arc::clone(current_stream_id),
                    }),
                    SubscriptionKind::PtySession {
                        pty_id,
                        last_seq,
                        cols,
                        rows,
                        current_stream_id,
                    } => Some(Target::Pty {
                        old_stream_id: *stream_id,
                        pty_id: pty_id.clone(),
                        after_seq: last_seq.load(Ordering::Acquire),
                        cols: cols.load(Ordering::Acquire),
                        rows: rows.load(Ordering::Acquire),
                        current_stream_id: Arc::clone(current_stream_id),
                    }),
                    SubscriptionKind::RepoWatch {
                        root,
                        current_stream_id,
                    } => Some(Target::Watch {
                        old_stream_id: *stream_id,
                        root: root.clone(),
                        current_stream_id: Arc::clone(current_stream_id),
                    }),
                    SubscriptionKind::BinaryStream => None,
                })
                .collect()
        };

        for target in snapshot {
            match target {
                Target::Acp {
                    old_stream_id,
                    session_id,
                    after_seq,
                    current_stream_id,
                } => match self
                    .call(RpcRequest::SessionAttach {
                        session_id: session_id.clone(),
                        after_seq,
                    })
                    .await
                {
                    Ok(RpcResponse::SessionAttached {
                        stream_id: new_stream_id,
                        head_seq: _,
                    }) => {
                        let migrated = {
                            let mut subs = self.subscriptions.lock().ok();
                            let early = self
                                .early_stream_events
                                .lock()
                                .ok()
                                .and_then(|mut g| g.remove(&new_stream_id));

                            if let Some(ref mut map) = subs
                                && let Some(sub) = map.remove(&old_stream_id)
                            {
                                if let Some(early_msgs) = early {
                                    for msg in early_msgs {
                                        if let IncomingStreamMsg::Event { seq, .. } = &msg
                                            && let SubscriptionKind::AcpSession { last_seq, .. } =
                                                &sub.kind
                                        {
                                            last_seq.fetch_max(*seq, Ordering::AcqRel);
                                        }
                                        let _ = sub.tx.try_send(msg);
                                    }
                                }
                                map.insert(new_stream_id, sub);
                                current_stream_id.store(new_stream_id, Ordering::Release);
                                true
                            } else {
                                false
                            }
                        };
                        if !migrated {
                            // Caller detached/unregistered while `SessionAttach` was in flight;
                            // best-effort detach the newly attached stream on the daemon.
                            let _ = self
                                .call(RpcRequest::SessionDetach {
                                    stream_id: new_stream_id,
                                })
                                .await;
                        }
                    }
                    Ok(_) | Err(_) => {
                        if let Ok(mut subs) = self.subscriptions.lock()
                            && let Some(sub) = subs.remove(&old_stream_id)
                        {
                            let _ = sub.tx.try_send(IncomingStreamMsg::Closed(format!(
                                "failed re-attaching session {session_id}"
                            )));
                        }
                    }
                },
                Target::Pty {
                    old_stream_id,
                    pty_id,
                    after_seq,
                    cols,
                    rows,
                    current_stream_id,
                } => match self
                    .call(RpcRequest::PtyAttach {
                        pty_id: pty_id.clone(),
                        after_seq,
                        cols,
                        rows,
                    })
                    .await
                {
                    Ok(RpcResponse::PtyAttached {
                        stream_id: new_stream_id,
                        ..
                    }) => {
                        let migrated = {
                            let mut subs = self.subscriptions.lock().ok();
                            let early = self
                                .early_stream_events
                                .lock()
                                .ok()
                                .and_then(|mut g| g.remove(&new_stream_id));

                            if let Some(ref mut map) = subs
                                && let Some(sub) = map.remove(&old_stream_id)
                            {
                                if let Some(early_msgs) = early {
                                    for msg in early_msgs {
                                        if let IncomingStreamMsg::Event { seq, .. } = &msg
                                            && let SubscriptionKind::PtySession { last_seq, .. } =
                                                &sub.kind
                                        {
                                            last_seq.fetch_max(*seq, Ordering::AcqRel);
                                        }
                                        let _ = sub.tx.try_send(msg);
                                    }
                                }
                                map.insert(new_stream_id, sub);
                                current_stream_id.store(new_stream_id, Ordering::Release);
                                true
                            } else {
                                false
                            }
                        };
                        if !migrated {
                            let _ = self
                                .call(RpcRequest::PtyDetach {
                                    pty_id,
                                    stream_id: new_stream_id,
                                })
                                .await;
                        }
                    }
                    Ok(_) | Err(_) => {
                        if let Ok(mut subs) = self.subscriptions.lock()
                            && let Some(sub) = subs.remove(&old_stream_id)
                        {
                            let _ = sub.tx.try_send(IncomingStreamMsg::Closed(format!(
                                "failed re-attaching PTY {pty_id}"
                            )));
                        }
                    }
                },
                Target::Watch {
                    old_stream_id,
                    root,
                    current_stream_id,
                } => match self
                    .call(RpcRequest::WatchStart { root: root.clone() })
                    .await
                {
                    Ok(RpcResponse::WatchStarted {
                        stream_id: new_stream_id,
                    }) => {
                        let migrated = {
                            let mut subs = self.subscriptions.lock().ok();
                            let early = self
                                .early_stream_events
                                .lock()
                                .ok()
                                .and_then(|mut g| g.remove(&new_stream_id));

                            if let Some(ref mut map) = subs
                                && let Some(sub) = map.remove(&old_stream_id)
                            {
                                if let Some(early_msgs) = early {
                                    for msg in early_msgs {
                                        let _ = sub.tx.try_send(msg);
                                    }
                                }
                                map.insert(new_stream_id, sub);
                                current_stream_id.store(new_stream_id, Ordering::Release);
                                true
                            } else {
                                false
                            }
                        };
                        if !migrated {
                            // Caller stopped the watch while `WatchStart` was in flight;
                            // best-effort stop the newly created stream on the daemon.
                            let _ = self
                                .call(RpcRequest::WatchStop {
                                    stream_id: new_stream_id,
                                })
                                .await;
                        }
                    }
                    Ok(_) | Err(_) => {
                        if let Ok(mut subs) = self.subscriptions.lock()
                            && let Some(sub) = subs.remove(&old_stream_id)
                        {
                            let _ = sub.tx.try_send(IncomingStreamMsg::Closed(format!(
                                "failed re-subscribing watch for {root}"
                            )));
                        }
                    }
                },
            }
        }
    }

    /// Tears down a proxy whose handshake revealed an outdated/incompatible daemon so the
    /// supervisor can respawn it with `--replace-daemon`.
    async fn retire_handshake_proxy(
        &self,
        lifecycle: &mut ProxyLifecycle,
        io_tasks: [tokio::task::JoinHandle<()>; 2],
        stderr_task: Option<tokio::task::JoinHandle<()>>,
        reason: &str,
    ) {
        for task in io_tasks {
            task.abort();
        }
        if let Some(task) = stderr_task {
            task.abort();
        }
        lifecycle.kill().await;
        self.current_proxy_pid.store(0, Ordering::Release);
        self.fail_pending_rpcs(reason);
    }

    fn spawn_writer_task<W>(&self, mut stdin: W) -> tokio::task::JoinHandle<()>
    where
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let high_rx = self.queues.high_rx.clone();
        let normal_rx = self.queues.normal_rx.clone();
        let bulk_rx = self.queues.bulk_rx.clone();

        tokio::spawn(async move {
            let mut codec = FrameCodec::new();
            loop {
                let frame = tokio::select! {
                    biased;
                    res = high_rx.recv() => match res {
                        Ok(f) => f,
                        Err(_) => break,
                    },
                    res = normal_rx.recv() => match res {
                        Ok(f) => f,
                        Err(_) => break,
                    },
                    res = bulk_rx.recv() => match res {
                        Ok(f) => f,
                        Err(_) => break,
                    },
                };
                if codec
                    .write_frame(
                        &mut stdin,
                        frame.kind,
                        frame.id,
                        frame.raw_bytes,
                        &frame.payload,
                    )
                    .await
                    .is_err()
                {
                    break;
                }
            }
            let _ = stdin.shutdown().await;
        })
    }

    fn spawn_reader_task<R>(
        self: &Arc<Self>,
        mut stdout: R,
        dead_tx: oneshot::Sender<String>,
    ) -> tokio::task::JoinHandle<()>
    where
        R: AsyncRead + Unpin + Send + 'static,
    {
        let client = Arc::clone(self);
        tokio::spawn(async move {
            let mut codec = FrameCodec::new();
            let reason = loop {
                match codec.read_frame(&mut stdout).await {
                    Ok(Some((header, payload))) => {
                        client.handle_incoming_frame(header.kind, header.id, payload);
                    }
                    Ok(None) => break "proxy stdout EOF".to_string(),
                    Err(err) => break format!("frame read error: {err}"),
                }
            };
            let _ = dead_tx.send(reason);
        })
    }

    fn spawn_heartbeat_task(
        self: &Arc<Self>,
        daemon_boot_id: u64,
        platform: RemotePlatform,
        remote_home: Arc<str>,
    ) -> tokio::task::JoinHandle<()> {
        let client = Arc::clone(self);
        tokio::spawn(async move {
            let mut missed: u8 = 0;
            loop {
                tokio::time::sleep(client.options.heartbeat_interval).await;
                if client.shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                let ping_id = client.next_req_id.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = oneshot::channel();
                if let Ok(mut pongs) = client.pending_pongs.lock() {
                    pongs.insert(ping_id, tx);
                }
                let sent_at = Instant::now();
                let sent = client
                    .enqueue_frame(OutboundFrame {
                        priority: OutboundPriority::High,
                        kind: FrameKind::Ping,
                        id: ping_id,
                        raw_bytes: true,
                        payload: Bytes::new(),
                    })
                    .await;
                if !sent {
                    break;
                }

                if let Ok(Ok(pong_at)) =
                    tokio::time::timeout(client.options.heartbeat_timeout, rx).await
                {
                    missed = 0;
                    let rtt_ms =
                        u32::try_from(pong_at.saturating_duration_since(sent_at).as_millis())
                            .unwrap_or(u32::MAX);
                    client.state_tx.send_if_modified(|state| match state {
                        ConnectionState::Connected { rtt_ms: prev, .. } => {
                            if *prev == rtt_ms {
                                return false;
                            }
                            *prev = rtt_ms;
                            true
                        }
                        ConnectionState::Degraded { .. } => {
                            *state = ConnectionState::Connected {
                                daemon_boot_id,
                                rtt_ms,
                                platform,
                                remote_home: Arc::clone(&remote_home),
                            };
                            true
                        }
                        _ => false,
                    });
                } else {
                    if let Ok(mut pongs) = client.pending_pongs.lock() {
                        pongs.remove(&ping_id);
                    }
                    missed = missed.saturating_add(1);
                    let _ = client.state_tx.send(ConnectionState::Degraded {
                        missed_heartbeats: missed,
                    });
                    if missed >= client.options.max_missed_heartbeats {
                        client.force_reconnect();
                        break;
                    }
                }
            }
        })
    }

    fn handle_incoming_frame(&self, kind: FrameKind, id: u64, payload: &[u8]) {
        match kind {
            FrameKind::Pong => {
                if let Ok(mut pongs) = self.pending_pongs.lock()
                    && let Some(tx) = pongs.remove(&id)
                {
                    let _ = tx.send(Instant::now());
                }
            }
            FrameKind::Response => {
                let outcome = serde_json::from_slice::<RpcResponse>(payload).map_err(|err| {
                    RemoteError::new(
                        RemoteErrorCode::Internal,
                        format!("failed decoding RpcResponse: {err}"),
                    )
                });
                if let Ok(mut pending) = self.pending_rpcs.lock()
                    && let Some(tx) = pending.remove(&id)
                {
                    let _ = tx.send(outcome);
                }
            }
            FrameKind::Error => {
                let err = serde_json::from_slice::<RemoteError>(payload).unwrap_or_else(|e| {
                    RemoteError::new(
                        RemoteErrorCode::Internal,
                        format!("failed decoding RemoteError: {e}"),
                    )
                });
                let handled = self
                    .pending_rpcs
                    .lock()
                    .ok()
                    .and_then(|mut pending| pending.remove(&id))
                    .is_some_and(|tx| tx.send(Err(err.clone())).is_ok());
                if !handled {
                    self.dispatch_stream_msg(id, None, IncomingStreamMsg::Failed(err));
                }
            }
            FrameKind::StreamEvent => {
                let Ok((seq, tag, body)) = decode_stream_event(payload) else {
                    return;
                };
                let msg = IncomingStreamMsg::Event {
                    seq,
                    tag,
                    payload: Bytes::copy_from_slice(body),
                };
                self.dispatch_stream_msg(id, Some(seq), msg);
            }
            FrameKind::StreamChunk => {
                self.dispatch_stream_msg(
                    id,
                    None,
                    IncomingStreamMsg::Chunk(Bytes::copy_from_slice(payload)),
                );
            }
            FrameKind::StreamEnd => {
                let msg = if payload.is_empty() {
                    IncomingStreamMsg::End
                } else {
                    IncomingStreamMsg::EndWithPayload(Bytes::copy_from_slice(payload))
                };
                self.dispatch_stream_msg(id, None, msg);
            }
            FrameKind::Ping | FrameKind::Request | FrameKind::CancelRequest => {}
        }
    }

    fn dispatch_stream_msg(&self, stream_id: u64, seq: Option<u64>, msg: IncomingStreamMsg) {
        if let Ok(subs) = self.subscriptions.lock()
            && let Some(sub) = subs.get(&stream_id)
        {
            if let Some(s) = seq
                && let SubscriptionKind::AcpSession { last_seq, .. }
                | SubscriptionKind::PtySession { last_seq, .. } = &sub.kind
            {
                last_seq.fetch_max(s, Ordering::AcqRel);
            }
            let _ = sub.tx.try_send(msg);
            return;
        }

        if let Ok(mut early) = self.early_stream_events.lock() {
            if !early.contains_key(&stream_id) && early.len() >= MAX_EARLY_STREAM_BUFFERS {
                return;
            }
            let buf = early.entry(stream_id).or_default();
            if buf.len() < MAX_EARLY_EVENTS_PER_STREAM {
                buf.push_back(msg);
            }
        }
    }

    fn fail_pending_rpcs(&self, reason: &str) {
        if let Ok(mut pending) = self.pending_rpcs.lock() {
            for (_, tx) in pending.drain() {
                let _ = tx.send(Err(RemoteError::new(RemoteErrorCode::Disconnected, reason)));
            }
        }
    }

    fn fail_pending_pongs(&self) {
        if let Ok(mut pongs) = self.pending_pongs.lock() {
            pongs.clear();
        }
    }

    async fn wait_shutdown(&self) {
        let notified = self.shutdown_notify.notified();
        tokio::pin!(notified);
        // Register the waiter before checking `shutdown_flag` so a concurrent
        // `shutdown()` cannot slip between the check and awaiting notification.
        notified.as_mut().enable();
        if self.shutdown_flag.load(Ordering::Acquire) {
            return;
        }
        notified.await;
    }

    async fn sleep_or_shutdown(&self, dur: Duration) -> SleepOutcome {
        tokio::select! {
            biased;
            () = self.wait_shutdown() => SleepOutcome::Shutdown,
            () = self.force_reconnect_notify.notified() => {
                if self.shutdown_flag.load(Ordering::Acquire) {
                    SleepOutcome::Shutdown
                } else {
                    SleepOutcome::ForceReconnect
                }
            }
            () = tokio::time::sleep(dur) => {
                if self.shutdown_flag.load(Ordering::Acquire) {
                    SleepOutcome::Shutdown
                } else {
                    SleepOutcome::Elapsed
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SleepOutcome {
    Shutdown,
    ForceReconnect,
    Elapsed,
}

/// Continuously drains a child process's piped `stderr` with a fixed 4 KiB buffer so the OS pipe
/// buffer can never fill up and stall the child on `write(2)`.
pub(crate) fn spawn_stderr_drain_task(mut stderr: ChildStderr) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok(n) = stderr.read(&mut buf).await {
            if n == 0 {
                break;
            }
        }
    })
}

fn rpc_priority(req: &RpcRequest) -> OutboundPriority {
    match req {
        RpcRequest::Hello { .. }
        | RpcRequest::ShutdownDaemon
        | RpcRequest::SessionSendPrompt { .. }
        | RpcRequest::SessionCancel { .. }
        | RpcRequest::SessionAuthenticate { .. }
        | RpcRequest::SessionSetConfig { .. }
        | RpcRequest::SessionPermissionReply { .. }
        | RpcRequest::SessionElicitationReply { .. }
        | RpcRequest::SessionKill { .. }
        | RpcRequest::PtyInput { .. }
        | RpcRequest::PtyResize { .. }
        | RpcRequest::PtyDetach { .. }
        | RpcRequest::PtyKill { .. } => OutboundPriority::High,
        _ => OutboundPriority::Normal,
    }
}

fn compute_backoff(attempt: u8, opts: &ClientOptions) -> Duration {
    let shift = u32::from(attempt.saturating_sub(1)).min(10);
    let base_ms = opts.initial_backoff.as_millis() as u64;
    let exp_ms = base_ms.saturating_mul(1u64 << shift);
    let capped_ms = exp_ms.min(opts.max_backoff.as_millis() as u64);

    // Deterministic +/- 20% jitter from clock nanos without adding a rand dependency.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let jitter_pct = i64::from(nanos % 41) - 20; // [-20, +20]
    let jittered = (capped_ms as i64) + ((capped_ms as i64) * jitter_pct) / 100;
    Duration::from_millis(u64::try_from(jittered.max(50)).unwrap_or(50))
}
