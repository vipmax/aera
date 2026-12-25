//! Long-lived headless daemon server (`aera-remote run`).
//!
//! Listens on 3 Unix domain sockets (`stdin.sock`, `stdout.sock`, `stderr.sock`),
//! pairs proxy connections by `conn_id`, and dispatches multiplexed RPC/stream frames.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context as _;
use bytes::Bytes;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Notify;

use crate::protocol::rpc::{
    RemoteError, RemoteErrorCode, RemotePlatform, RemoteSessionStatus, RpcRequest, RpcResponse,
};
use crate::protocol::stream::{
    PtyExitedPayload, RemoteRepoWatchEvent, ReplayCompletePayload, StreamEventTag,
    encode_stream_event,
};
use crate::protocol::{DAEMON_VERSION, FILE_CHUNK_SIZE, FrameCodec, FrameKind, PROTOCOL_VERSION};
use crate::server::acp_supervisor::{
    LocalAcpCommand, SessionSupervisor, StartSessionParams, SupervisorStreamItem,
};
use crate::server::fs_service::{ActiveFsUpload, RemoteFsService};
use crate::server::git_service::RemoteGitService;
use crate::server::installer::RemoteAgentInstaller;
use crate::server::profile_store::{ActiveProfileUpload, ProfileStore};
use crate::server::pty_supervisor::{
    PtyAttachOutcome, PtyStreamEvent, PtySupervisor, StartPtyParams,
};
use crate::server::search_service::{
    RemoteSearchService, ServerSearchParams, run_streaming_search,
};
use crate::server::watcher::{RemoteWatchHub, WatchSubscriptionHandle};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SocketRole {
    Stdin,
    Stdout,
    Stderr,
}

#[derive(Default)]
struct PendingProxyStreams {
    stdin: Option<UnixStream>,
    stdout: Option<UnixStream>,
    stderr: Option<UnixStream>,
}

impl PendingProxyStreams {
    fn take_if_complete(&mut self) -> Option<(UnixStream, UnixStream, UnixStream)> {
        if self.stdin.is_some() && self.stdout.is_some() && self.stderr.is_some() {
            let stdin = self.stdin.take()?;
            let stdout = self.stdout.take()?;
            let stderr = self.stderr.take()?;
            Some((stdin, stdout, stderr))
        } else {
            None
        }
    }
}

#[derive(Debug, Clone)]
enum ServerOutboundPriority {
    High,
    Normal,
    Bulk,
}

#[derive(Debug, Clone)]
struct ServerOutboundFrame {
    priority: ServerOutboundPriority,
    kind: FrameKind,
    id: u64,
    raw_bytes: bool,
    payload: Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum IdempotencyScope {
    SessionStart,
    SendPrompt(String),
    PermissionReply(String, u64),
    ElicitationReply(String, u64),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct IdempotencyCacheKey {
    scope: IdempotencyScope,
    key: u64,
}

/// Fixed-capacity LRU-like ring cache for idempotent RPC deduplication.
#[derive(Debug)]
struct IdempotencyRing<const N: usize> {
    order: VecDeque<IdempotencyCacheKey>,
    entries: HashMap<IdempotencyCacheKey, Result<RpcResponse, RemoteError>>,
}

impl<const N: usize> Default for IdempotencyRing<N> {
    fn default() -> Self {
        Self {
            order: VecDeque::with_capacity(N.min(256)),
            entries: HashMap::with_capacity(N.min(256)),
        }
    }
}

impl<const N: usize> IdempotencyRing<N> {
    fn get(&self, scope: IdempotencyScope, key: u64) -> Option<Result<RpcResponse, RemoteError>> {
        if key == 0 {
            return None;
        }
        let cache_key = IdempotencyCacheKey { scope, key };
        self.entries.get(&cache_key).cloned()
    }

    fn insert(
        &mut self,
        scope: IdempotencyScope,
        key: u64,
        value: Result<RpcResponse, RemoteError>,
    ) {
        if key == 0 {
            return;
        }
        let cache_key = IdempotencyCacheKey { scope, key };
        if let Some(existing) = self.entries.get_mut(&cache_key) {
            *existing = value;
            return;
        }
        if self.order.len() >= N
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        self.order.push_back(cache_key.clone());
        self.entries.insert(cache_key, value);
    }
}

#[derive(Debug)]
pub struct DaemonServer {
    boot_id: u64,
    remote_home: String,
    socket_dir: PathBuf,
    supervisor: Arc<SessionSupervisor>,
    fs_service: Arc<RemoteFsService>,
    git_service: Arc<RemoteGitService>,
    search_service: Arc<RemoteSearchService>,
    watch_hub: Arc<RemoteWatchHub>,
    profile_store: Arc<ProfileStore>,
    installer: Arc<RemoteAgentInstaller>,
    pty_supervisor: Arc<PtySupervisor>,
    idempotency_cache: Mutex<IdempotencyRing<256>>,
    next_stream_id: AtomicU64,
    shutdown: Arc<Notify>,
}

impl DaemonServer {
    #[must_use]
    pub fn new(remote_home: String, socket_dir: PathBuf, sessions_dir: PathBuf) -> Self {
        let base_dir = sessions_dir
            .parent()
            .map_or_else(super::base_aera_dir, Path::to_path_buf);
        let profiles_dir = base_dir.join("profiles");
        let agent_bins_dir = base_dir.join("agent-bins");

        let boot_id = generate_boot_id();
        let offline_fs_dirty = Arc::new(AtomicBool::new(false));
        let supervisor = Arc::new(SessionSupervisor::new(
            boot_id,
            remote_home.clone(),
            sessions_dir,
        ));
        let fs_service = Arc::new(RemoteFsService::new(remote_home.clone()));
        let git_service = Arc::new(RemoteGitService::new(remote_home.clone()));
        let search_service = Arc::new(RemoteSearchService::new(remote_home.clone()));
        let watch_hub = Arc::new(RemoteWatchHub::new(
            remote_home.clone(),
            Arc::clone(&offline_fs_dirty),
        ));
        let profile_store = Arc::new(ProfileStore::new(profiles_dir));
        let installer = Arc::new(RemoteAgentInstaller::new(agent_bins_dir));
        let pty_supervisor = Arc::new(PtySupervisor::new(boot_id, remote_home.clone()));
        Self {
            boot_id,
            remote_home,
            socket_dir,
            supervisor,
            fs_service,
            git_service,
            search_service,
            watch_hub,
            profile_store,
            installer,
            pty_supervisor,
            idempotency_cache: Mutex::new(IdempotencyRing::default()),
            next_stream_id: AtomicU64::new(1),
            shutdown: Arc::new(Notify::new()),
        }
    }

    pub async fn run(self: Arc<Self>) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.socket_dir)
            .with_context(|| format!("failed creating socket dir {}", self.socket_dir.display()))?;

        // Hold an exclusive advisory lock for the daemon's entire lifetime so
        // `proxy --replace-daemon` can check liveness in O(1) without spawning `kill -0`.
        // Keep the lockfile unlinked-free on disk to avoid inode races across restarts.
        let lock_path = daemon_lock_path(&self.socket_dir);
        let daemon_lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .with_context(|| format!("failed opening daemon lock {}", lock_path.display()))?;
        match daemon_lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                anyhow::bail!(
                    "another daemon is already running in {}",
                    self.socket_dir.display()
                );
            }
            Err(std::fs::TryLockError::Error(err)) => {
                return Err(err).with_context(|| {
                    format!("failed locking daemon lock {}", lock_path.display())
                });
            }
        }

        let stdin_path = self.socket_dir.join("stdin.sock");
        let stdout_path = self.socket_dir.join("stdout.sock");
        let stderr_path = self.socket_dir.join("stderr.sock");
        let pid_path = self.socket_dir.join("daemon.pid");

        for p in [&stdin_path, &stdout_path, &stderr_path] {
            if p.exists() {
                let _ = std::fs::remove_file(p);
            }
        }

        let stdin_listener = UnixListener::bind(&stdin_path)
            .with_context(|| format!("failed binding {}", stdin_path.display()))?;
        let stdout_listener = UnixListener::bind(&stdout_path)
            .with_context(|| format!("failed binding {}", stdout_path.display()))?;
        let stderr_listener = UnixListener::bind(&stderr_path)
            .with_context(|| format!("failed binding {}", stderr_path.display()))?;

        // Write PID file only after all 3 sockets are bound and listening.
        let pid_body = format!("{}\n{}\n", std::process::id(), self.boot_id);
        let tmp_pid = self.socket_dir.join("daemon.pid.tmp");
        std::fs::write(&tmp_pid, pid_body)?;
        std::fs::rename(&tmp_pid, &pid_path)?;

        let pending: Arc<Mutex<HashMap<u64, PendingProxyStreams>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .context("failed installing SIGTERM handler")?;
        let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
            .context("failed installing SIGINT handler")?;

        loop {
            tokio::select! {
                () = self.shutdown.notified() => break,
                _ = sigterm.recv() => break,
                _ = sigint.recv() => break,
                res = stdin_listener.accept() => {
                    if let Ok((stream, _)) = res {
                        self.spawn_pair_stream(stream, SocketRole::Stdin, Arc::clone(&pending));
                    }
                }
                res = stdout_listener.accept() => {
                    if let Ok((stream, _)) = res {
                        self.spawn_pair_stream(stream, SocketRole::Stdout, Arc::clone(&pending));
                    }
                }
                res = stderr_listener.accept() => {
                    if let Ok((stream, _)) = res {
                        self.spawn_pair_stream(stream, SocketRole::Stderr, Arc::clone(&pending));
                    }
                }
            }
        }

        self.pty_supervisor.shutdown_all();

        for p in [&stdin_path, &stdout_path, &stderr_path, &pid_path] {
            let _ = std::fs::remove_file(p);
        }
        drop(daemon_lock);
        Ok(())
    }

    fn spawn_pair_stream(
        self: &Arc<Self>,
        mut stream: UnixStream,
        role: SocketRole,
        pending: Arc<Mutex<HashMap<u64, PendingProxyStreams>>>,
    ) {
        let daemon = Arc::clone(self);
        tokio::spawn(async move {
            let mut id_buf = [0u8; 8];
            let read_res =
                tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut id_buf)).await;
            let Ok(Ok(_)) = read_res else {
                return;
            };
            let conn_id = u64::from_le_bytes(id_buf);

            let maybe_complete = {
                let Ok(mut map) = pending.lock() else {
                    return;
                };
                let entry = map.entry(conn_id).or_default();
                match role {
                    SocketRole::Stdin => entry.stdin = Some(stream),
                    SocketRole::Stdout => entry.stdout = Some(stream),
                    SocketRole::Stderr => entry.stderr = Some(stream),
                }
                let completed = entry.take_if_complete();
                if completed.is_some() {
                    map.remove(&conn_id);
                }
                completed
            };

            if let Some((stdin_s, stdout_s, stderr_s)) = maybe_complete {
                daemon
                    .handle_proxy_connection(stdin_s, stdout_s, stderr_s)
                    .await;
            }
        });
    }

    async fn handle_proxy_connection(
        self: Arc<Self>,
        mut stdin_sock: UnixStream,
        mut stdout_sock: UnixStream,
        mut stderr_sock: UnixStream,
    ) {
        let (high_tx, high_rx) = async_channel::unbounded::<ServerOutboundFrame>();
        let (normal_tx, normal_rx) = async_channel::unbounded::<ServerOutboundFrame>();
        let (bulk_tx, bulk_rx) = async_channel::unbounded::<ServerOutboundFrame>();

        let conn = Arc::new(ProxyConnection {
            daemon: Arc::clone(&self),
            out_high: high_tx,
            out_normal: normal_tx,
            out_bulk: bulk_tx,
            active_streams: Mutex::new(HashMap::new()),
            active_pty_streams: Mutex::new(HashMap::new()),
            active_watches: Mutex::new(HashMap::new()),
            active_searches: Mutex::new(HashMap::new()),
            active_uploads: Mutex::new(HashMap::new()),
            in_flight_rpcs: Mutex::new(HashMap::new()),
        });

        let writer_task = tokio::spawn(async move {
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
                        &mut stdout_sock,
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
        });

        let mut codec = FrameCodec::new();
        loop {
            let Ok(Some(frame)) = codec.read_frame(&mut stdin_sock).await else {
                break;
            };
            let (header, payload) = frame;
            match header.kind {
                FrameKind::Ping => {
                    conn.send_frame(ServerOutboundFrame {
                        priority: ServerOutboundPriority::High,
                        kind: FrameKind::Pong,
                        id: header.id,
                        raw_bytes: true,
                        payload: Bytes::copy_from_slice(payload),
                    });
                }
                FrameKind::CancelRequest => {
                    if let Ok(mut inflight) = conn.in_flight_rpcs.lock()
                        && let Some(handle) = inflight.remove(&header.id)
                    {
                        handle.abort();
                    }
                    if let Ok(mut searches) = conn.active_searches.lock()
                        && let Some(handle) = searches.remove(&header.id)
                    {
                        handle.cancel_flag.store(true, Ordering::Release);
                        handle.pump_task.abort();
                        conn.send_frame(ServerOutboundFrame {
                            priority: ServerOutboundPriority::Normal,
                            kind: FrameKind::StreamEnd,
                            id: header.id,
                            raw_bytes: true,
                            payload: Bytes::new(),
                        });
                    }
                }
                FrameKind::StreamChunk => {
                    let write_err = {
                        if let Ok(mut uploads) = conn.active_uploads.lock() {
                            if let Some(upload) = uploads.get_mut(&header.id) {
                                upload.write_chunk(payload).err()
                            } else {
                                Some(RemoteError::new(
                                    RemoteErrorCode::NotFound,
                                    format!("unknown upload_stream_id {}", header.id),
                                ))
                            }
                        } else {
                            None
                        }
                    };
                    if let Some(err) = write_err {
                        if let Ok(mut uploads) = conn.active_uploads.lock()
                            && let Some(broken) = uploads.remove(&header.id)
                        {
                            let _ = std::fs::remove_file(broken.temp_path());
                        }
                        conn.send_rpc_error(header.id, &err);
                    }
                }
                FrameKind::StreamEnd => {
                    let removed = conn
                        .active_uploads
                        .lock()
                        .ok()
                        .and_then(|mut g| g.remove(&header.id));
                    match removed {
                        Some(upload) => match upload.finish() {
                            Ok(payload) => {
                                conn.send_frame(ServerOutboundFrame {
                                    priority: ServerOutboundPriority::Bulk,
                                    kind: FrameKind::StreamEnd,
                                    id: header.id,
                                    raw_bytes: true,
                                    payload,
                                });
                            }
                            Err(err) => conn.send_rpc_error(header.id, &err),
                        },
                        None => {
                            conn.send_rpc_error(
                                header.id,
                                &RemoteError::new(
                                    RemoteErrorCode::NotFound,
                                    format!("unknown upload_stream_id {}", header.id),
                                ),
                            );
                        }
                    }
                }
                FrameKind::Request => {
                    let req: RpcRequest = match serde_json::from_slice(payload) {
                        Ok(req) => req,
                        Err(err) => {
                            conn.send_rpc_error(
                                header.id,
                                &RemoteError::new(
                                    RemoteErrorCode::Internal,
                                    format!("invalid RPC request JSON: {err}"),
                                ),
                            );
                            continue;
                        }
                    };
                    let conn_c = Arc::clone(&conn);
                    let req_id = header.id;
                    let handle = tokio::spawn(async move {
                        let outcome = conn_c.dispatch_rpc(req).await;
                        if let Ok(mut inflight) = conn_c.in_flight_rpcs.lock() {
                            inflight.remove(&req_id);
                        }
                        match outcome {
                            Ok(resp) => conn_c.send_rpc_response(req_id, &resp),
                            Err(err) => conn_c.send_rpc_error(req_id, &err),
                        }
                    });
                    if let Ok(mut inflight) = conn.in_flight_rpcs.lock() {
                        inflight.insert(req_id, handle);
                    }
                }
                FrameKind::Pong
                | FrameKind::Response
                | FrameKind::Error
                | FrameKind::StreamEvent => {}
            }
        }

        conn.cleanup();
        writer_task.abort();
        let _ = stderr_sock.shutdown().await;
    }
}

struct ActiveStreamHandle {
    session_id: String,
    pump_task: tokio::task::JoinHandle<()>,
}

struct ActivePtyStreamHandle {
    pty_id: String,
    pump_task: tokio::task::JoinHandle<()>,
}

struct ActiveSearchHandle {
    cancel_flag: Arc<AtomicBool>,
    pump_task: tokio::task::JoinHandle<()>,
}

enum ActiveUpload {
    Profile(ActiveProfileUpload),
    Fs(ActiveFsUpload),
}

impl ActiveUpload {
    fn temp_path(&self) -> &Path {
        match self {
            Self::Profile(up) => &up.temp_path,
            Self::Fs(up) => &up.temp_path,
        }
    }

    fn write_chunk(&mut self, chunk: &[u8]) -> Result<(), RemoteError> {
        match self {
            Self::Profile(up) => up.write_chunk(chunk),
            Self::Fs(up) => up.write_chunk(chunk),
        }
    }

    fn finish(self) -> Result<Bytes, RemoteError> {
        match self {
            Self::Profile(up) => up.finish().map(|()| Bytes::new()),
            Self::Fs(up) => up
                .finish()
                .map(|new_sha256| Bytes::copy_from_slice(&new_sha256)),
        }
    }
}

struct ProxyConnection {
    daemon: Arc<DaemonServer>,
    out_high: async_channel::Sender<ServerOutboundFrame>,
    out_normal: async_channel::Sender<ServerOutboundFrame>,
    out_bulk: async_channel::Sender<ServerOutboundFrame>,
    active_streams: Mutex<HashMap<u64, ActiveStreamHandle>>,
    active_pty_streams: Mutex<HashMap<u64, ActivePtyStreamHandle>>,
    active_watches: Mutex<HashMap<u64, tokio::task::JoinHandle<()>>>,
    active_searches: Mutex<HashMap<u64, ActiveSearchHandle>>,
    active_uploads: Mutex<HashMap<u64, ActiveUpload>>,
    in_flight_rpcs: Mutex<HashMap<u64, tokio::task::JoinHandle<()>>>,
}

impl ProxyConnection {
    fn send_frame(&self, frame: ServerOutboundFrame) {
        let tx = match frame.priority {
            ServerOutboundPriority::High => &self.out_high,
            ServerOutboundPriority::Normal => &self.out_normal,
            ServerOutboundPriority::Bulk => &self.out_bulk,
        };
        let _ = tx.try_send(frame);
    }

    fn send_rpc_response(&self, req_id: u64, resp: &RpcResponse) {
        match serde_json::to_vec(resp) {
            Ok(bytes) => self.send_frame(ServerOutboundFrame {
                priority: ServerOutboundPriority::Normal,
                kind: FrameKind::Response,
                id: req_id,
                raw_bytes: false,
                payload: Bytes::from(bytes),
            }),
            Err(err) => self.send_rpc_error(
                req_id,
                &RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed serializing RpcResponse: {err}"),
                ),
            ),
        }
    }

    fn send_rpc_error(&self, req_id: u64, err: &RemoteError) {
        let payload = serde_json::to_vec(err)
            .unwrap_or_else(|_| br#"{"code":"internal","message":"serialization error"}"#.to_vec());
        self.send_frame(ServerOutboundFrame {
            priority: ServerOutboundPriority::High,
            kind: FrameKind::Error,
            id: req_id,
            raw_bytes: false,
            payload: Bytes::from(payload),
        });
    }

    fn cleanup(&self) {
        if let Ok(mut streams) = self.active_streams.lock() {
            for (stream_id, handle) in streams.drain() {
                handle.pump_task.abort();
                if let Some(sess) = self.daemon.supervisor.get_session(&handle.session_id) {
                    sess.detach_subscriber(stream_id);
                }
            }
        }
        if let Ok(mut pty_streams) = self.active_pty_streams.lock() {
            for (stream_id, handle) in pty_streams.drain() {
                handle.pump_task.abort();
                self.daemon.pty_supervisor.detach(&handle.pty_id, stream_id);
            }
        }
        if let Ok(mut watches) = self.active_watches.lock() {
            for (stream_id, task) in watches.drain() {
                task.abort();
                self.daemon.watch_hub.detach_subscriber(stream_id);
            }
        }
        if let Ok(mut searches) = self.active_searches.lock() {
            for (_, handle) in searches.drain() {
                handle.cancel_flag.store(true, Ordering::Release);
                handle.pump_task.abort();
            }
        }
        if let Ok(mut uploads) = self.active_uploads.lock() {
            for (_, upload) in uploads.drain() {
                let _ = std::fs::remove_file(upload.temp_path());
            }
        }
        if let Ok(mut inflight) = self.in_flight_rpcs.lock() {
            for (_, handle) in inflight.drain() {
                handle.abort();
            }
        }
        self.out_high.close();
        self.out_normal.close();
        self.out_bulk.close();
    }

    async fn dispatch_rpc(self: &Arc<Self>, req: RpcRequest) -> Result<RpcResponse, RemoteError> {
        match req {
            RpcRequest::Hello {
                protocol_version,
                client_id: _,
            } => {
                if protocol_version != PROTOCOL_VERSION {
                    return Err(RemoteError::new(
                        RemoteErrorCode::ProtocolMismatch,
                        format!(
                            "protocol mismatch: client={protocol_version}, daemon={PROTOCOL_VERSION}"
                        ),
                    ));
                }
                let _ = self.daemon.watch_hub.global_offline_dirty_flag();
                Ok(RpcResponse::HelloAck {
                    daemon_version: DAEMON_VERSION.to_string(),
                    daemon_boot_id: self.daemon.boot_id,
                    remote_home: self.daemon.remote_home.clone(),
                    platform: RemotePlatform::current(),
                    active_sessions: self.daemon.supervisor.list_sessions(),
                })
            }
            RpcRequest::ShutdownDaemon => {
                self.daemon.shutdown.notify_waiters();
                Ok(RpcResponse::Ack)
            }
            RpcRequest::SessionList => Ok(RpcResponse::SessionList {
                sessions: self.daemon.supervisor.list_sessions(),
            }),
            RpcRequest::SessionStart {
                idempotency_key,
                agent_id,
                command,
                args,
                env,
                remote_cwd,
                resume_session_id,
                system_prompt,
            } => {
                if let Some(cached) =
                    self.check_idempotency(IdempotencyScope::SessionStart, idempotency_key)
                {
                    match cached {
                        Ok(RpcResponse::SessionStarted {
                            ref session_id,
                            stream_id,
                        }) => {
                            if let Some(session) = self.daemon.supervisor.get_session(session_id)
                                && session.status() != RemoteSessionStatus::Exited
                            {
                                let same_conn_stream = self
                                    .active_streams
                                    .lock()
                                    .is_ok_and(|g| g.contains_key(&stream_id));
                                if same_conn_stream {
                                    return cached;
                                }
                                let fresh_stream_id =
                                    self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                                let (ev_tx, ev_rx) = async_channel::unbounded();
                                if session.attach_subscriber(fresh_stream_id, 0, ev_tx).is_ok() {
                                    self.spawn_stream_pumper(
                                        fresh_stream_id,
                                        session_id.clone(),
                                        ev_rx,
                                    );
                                    return Ok(RpcResponse::SessionStarted {
                                        session_id: session_id.clone(),
                                        stream_id: fresh_stream_id,
                                    });
                                }
                            }
                        }
                        err @ Err(_) => return err,
                        Ok(_) => {}
                    }
                }
                let stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let (ev_tx, ev_rx) = async_channel::unbounded();

                let session = self
                    .daemon
                    .supervisor
                    .start_session(
                        StartSessionParams {
                            agent_id,
                            command,
                            args,
                            env,
                            remote_cwd,
                            resume_session_id,
                            system_prompt,
                        },
                        Some((stream_id, ev_tx)),
                    )
                    .map_err(|err| RemoteError::new(RemoteErrorCode::Internal, err.to_string()))?;

                self.spawn_stream_pumper(stream_id, session.session_id.clone(), ev_rx);
                let outcome = Ok(RpcResponse::SessionStarted {
                    session_id: session.session_id.clone(),
                    stream_id,
                });
                self.store_idempotency(
                    IdempotencyScope::SessionStart,
                    idempotency_key,
                    outcome.clone(),
                );
                outcome
            }
            RpcRequest::SessionAttach {
                session_id,
                after_seq,
            } => {
                let session = self
                    .daemon
                    .supervisor
                    .get_session(&session_id)
                    .ok_or_else(|| {
                        RemoteError::new(
                            RemoteErrorCode::SessionNotFound,
                            format!("session {session_id} not found"),
                        )
                    })?;
                let stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let (ev_tx, ev_rx) = async_channel::unbounded();
                let head_seq = session
                    .attach_subscriber(stream_id, after_seq, ev_tx)
                    .map_err(|err| RemoteError::new(RemoteErrorCode::Internal, err.to_string()))?;
                self.spawn_stream_pumper(stream_id, session_id, ev_rx);
                Ok(RpcResponse::SessionAttached {
                    stream_id,
                    head_seq,
                })
            }
            RpcRequest::SessionDetach { stream_id } => {
                let removed = self
                    .active_streams
                    .lock()
                    .ok()
                    .and_then(|mut g| g.remove(&stream_id));
                if let Some(handle) = removed {
                    handle.pump_task.abort();
                    if let Some(sess) = self.daemon.supervisor.get_session(&handle.session_id) {
                        sess.detach_subscriber(stream_id);
                    }
                }
                Ok(RpcResponse::Ack)
            }
            RpcRequest::SessionSendPrompt {
                idempotency_key,
                session_id,
                blocks_json,
            } => {
                if let Some(cached) = self.check_idempotency(
                    IdempotencyScope::SendPrompt(session_id.clone()),
                    idempotency_key,
                ) {
                    return cached;
                }
                let session = self
                    .daemon
                    .supervisor
                    .get_session(&session_id)
                    .ok_or_else(|| {
                        RemoteError::new(
                            RemoteErrorCode::SessionNotFound,
                            format!("session {session_id} not found"),
                        )
                    })?;
                session
                    .cmd_tx
                    .send(LocalAcpCommand::SendPrompt { blocks_json })
                    .await
                    .map_err(|_| {
                        RemoteError::new(
                            RemoteErrorCode::Disconnected,
                            "session command channel closed",
                        )
                    })?;
                let outcome = Ok(RpcResponse::Ack);
                self.store_idempotency(
                    IdempotencyScope::SendPrompt(session_id),
                    idempotency_key,
                    outcome.clone(),
                );
                outcome
            }
            RpcRequest::SessionCancel {
                session_id,
                target_session_id,
            } => {
                let session = self
                    .daemon
                    .supervisor
                    .get_session(&session_id)
                    .ok_or_else(|| {
                        RemoteError::new(
                            RemoteErrorCode::SessionNotFound,
                            format!("session {session_id} not found"),
                        )
                    })?;
                let cmd = match target_session_id.filter(|s| !s.is_empty()) {
                    Some(target_session_id) => LocalAcpCommand::CancelSession { target_session_id },
                    None => LocalAcpCommand::Cancel,
                };
                let _ = session.cmd_tx.send(cmd).await;
                Ok(RpcResponse::Ack)
            }
            RpcRequest::SessionAuthenticate {
                session_id,
                method_id,
            } => {
                let session = self
                    .daemon
                    .supervisor
                    .get_session(&session_id)
                    .ok_or_else(|| {
                        RemoteError::new(
                            RemoteErrorCode::SessionNotFound,
                            format!("session {session_id} not found"),
                        )
                    })?;
                session
                    .cmd_tx
                    .send(LocalAcpCommand::Authenticate { method_id })
                    .await
                    .map_err(|_| {
                        RemoteError::new(
                            RemoteErrorCode::Disconnected,
                            "session command channel closed",
                        )
                    })?;
                Ok(RpcResponse::Ack)
            }
            RpcRequest::SessionSetConfig {
                session_id,
                config_id,
                value,
            } => {
                let session = self
                    .daemon
                    .supervisor
                    .get_session(&session_id)
                    .ok_or_else(|| {
                        RemoteError::new(
                            RemoteErrorCode::SessionNotFound,
                            format!("session {session_id} not found"),
                        )
                    })?;
                session
                    .cmd_tx
                    .send(LocalAcpCommand::SetConfigOption { config_id, value })
                    .await
                    .map_err(|_| {
                        RemoteError::new(
                            RemoteErrorCode::Disconnected,
                            "session command channel closed",
                        )
                    })?;
                Ok(RpcResponse::Ack)
            }
            RpcRequest::SessionPermissionReply {
                idempotency_key,
                session_id,
                permission_req_id,
                option_id,
            } => {
                if let Some(cached) = self.check_idempotency(
                    IdempotencyScope::PermissionReply(session_id.clone(), permission_req_id),
                    idempotency_key,
                ) {
                    return cached;
                }
                let session = self
                    .daemon
                    .supervisor
                    .get_session(&session_id)
                    .ok_or_else(|| {
                        RemoteError::new(
                            RemoteErrorCode::SessionNotFound,
                            format!("session {session_id} not found"),
                        )
                    })?;
                let outcome = session
                    .reply_permission(permission_req_id, option_id)
                    .map(|()| RpcResponse::Ack);
                self.store_idempotency(
                    IdempotencyScope::PermissionReply(session_id, permission_req_id),
                    idempotency_key,
                    outcome.clone(),
                );
                outcome
            }
            RpcRequest::SessionElicitationReply {
                idempotency_key,
                session_id,
                elicitation_req_id,
                response_json,
            } => {
                if let Some(cached) = self.check_idempotency(
                    IdempotencyScope::ElicitationReply(session_id.clone(), elicitation_req_id),
                    idempotency_key,
                ) {
                    return cached;
                }
                let session = self
                    .daemon
                    .supervisor
                    .get_session(&session_id)
                    .ok_or_else(|| {
                        RemoteError::new(
                            RemoteErrorCode::SessionNotFound,
                            format!("session {session_id} not found"),
                        )
                    })?;
                let outcome = session
                    .reply_elicitation(elicitation_req_id, response_json)
                    .map(|()| RpcResponse::Ack);
                self.store_idempotency(
                    IdempotencyScope::ElicitationReply(session_id, elicitation_req_id),
                    idempotency_key,
                    outcome.clone(),
                );
                outcome
            }
            RpcRequest::SessionKill { session_id } => {
                self.daemon.supervisor.kill_session(&session_id)?;
                Ok(RpcResponse::Ack)
            }
            RpcRequest::ProfileDiffManifest {
                profile_id,
                root_agent_id,
                files,
            } => {
                let (missing_paths, newer_on_remote) = self.daemon.profile_store.diff_manifest(
                    &profile_id,
                    root_agent_id.as_deref(),
                    &files,
                )?;
                Ok(RpcResponse::ProfileMissingFiles {
                    missing_paths,
                    newer_on_remote,
                })
            }
            RpcRequest::ProfileUploadBegin {
                profile_id,
                rel_path,
                unix_mode,
                total_bytes,
                sha256,
            } => {
                let upload_stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let upload = self.daemon.profile_store.begin_upload(
                    upload_stream_id,
                    &profile_id,
                    &rel_path,
                    unix_mode,
                    total_bytes,
                    sha256,
                )?;
                if let Ok(mut map) = self.active_uploads.lock() {
                    map.insert(upload_stream_id, ActiveUpload::Profile(upload));
                }
                Ok(RpcResponse::UploadReady { upload_stream_id })
            }
            RpcRequest::ProfileDownloadFile {
                profile_id,
                rel_path,
            } => {
                let (bytes, sha256) = self
                    .daemon
                    .profile_store
                    .read_file(&profile_id, &rel_path)?;
                let download_stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let total_bytes = bytes.len() as u64;
                let is_binary = bytes.iter().take(1024).any(|&b| b == 0);
                self.spawn_binary_download(download_stream_id, bytes);
                Ok(RpcResponse::FsFileReady {
                    download_stream_id,
                    total_bytes,
                    sha256,
                    is_binary,
                })
            }
            RpcRequest::AgentProbeInstalled {
                agent_ids,
                preferred_cmds,
            } => {
                let installed = self
                    .daemon
                    .installer
                    .probe_installed_with_prefs(&agent_ids, &preferred_cmds);
                Ok(RpcResponse::AgentProbeResult { installed })
            }
            RpcRequest::AgentInstallFromRegistry {
                agent_id,
                version,
                archive_url,
                cmd_rel_path,
                expected_sha256,
            } => {
                let command = self
                    .daemon
                    .installer
                    .install_from_registry(
                        &agent_id,
                        &version,
                        &archive_url,
                        &cmd_rel_path,
                        expected_sha256.as_deref(),
                    )
                    .await?;
                Ok(RpcResponse::AgentInstalled {
                    agent_id,
                    version,
                    command,
                })
            }
            RpcRequest::FsStat {
                path,
                include_sha256,
            } => {
                let fs_svc = Arc::clone(&self.daemon.fs_service);
                let (exists, is_dir, size, sha256) =
                    run_blocking_git(move || fs_svc.stat(&path, include_sha256)).await?;
                Ok(RpcResponse::FsStat {
                    exists,
                    is_dir,
                    size,
                    sha256,
                })
            }
            RpcRequest::FsReadDirsBatch { paths } => {
                let dirs = self.daemon.fs_service.read_dirs_batch(&paths);
                Ok(RpcResponse::FsDirsBatch { dirs })
            }
            RpcRequest::FsReadFile { path, max_bytes } => {
                let (bytes, sha256, is_binary) =
                    self.daemon.fs_service.read_file(&path, max_bytes)?;
                let download_stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let total_bytes = bytes.len() as u64;
                self.spawn_binary_download(download_stream_id, bytes);
                Ok(RpcResponse::FsFileReady {
                    download_stream_id,
                    total_bytes,
                    sha256,
                    is_binary,
                })
            }
            RpcRequest::FsWriteFile {
                path,
                expected_sha256,
                total_bytes,
            } => {
                let upload_stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let upload = self.daemon.fs_service.begin_write(
                    upload_stream_id,
                    &path,
                    expected_sha256,
                    total_bytes,
                )?;
                if let Ok(mut map) = self.active_uploads.lock() {
                    map.insert(upload_stream_id, ActiveUpload::Fs(upload));
                }
                Ok(RpcResponse::UploadReady { upload_stream_id })
            }
            RpcRequest::FsCreateFile { parent_dir, name } => {
                let fs_svc = Arc::clone(&self.daemon.fs_service);
                let path = run_blocking_git(move || fs_svc.create_file(&parent_dir, &name)).await?;
                Ok(RpcResponse::FsPath { path })
            }
            RpcRequest::FsCreateDir { parent_dir, name } => {
                let fs_svc = Arc::clone(&self.daemon.fs_service);
                let path = run_blocking_git(move || fs_svc.create_dir(&parent_dir, &name)).await?;
                Ok(RpcResponse::FsPath { path })
            }
            RpcRequest::FsRename { path, new_name } => {
                let fs_svc = Arc::clone(&self.daemon.fs_service);
                let path = run_blocking_git(move || fs_svc.rename_entry(&path, &new_name)).await?;
                Ok(RpcResponse::FsPath { path })
            }
            RpcRequest::FsMove { source, target_dir } => {
                let fs_svc = Arc::clone(&self.daemon.fs_service);
                let path =
                    run_blocking_git(move || fs_svc.move_entry(&source, &target_dir)).await?;
                Ok(RpcResponse::FsPath { path })
            }
            RpcRequest::FsTrash { path } => {
                let fs_svc = Arc::clone(&self.daemon.fs_service);
                run_blocking_git(move || fs_svc.trash_entry(&path)).await?;
                Ok(RpcResponse::Ack)
            }
            RpcRequest::GitFindRoot { dir } => {
                let git = Arc::clone(&self.daemon.git_service);
                let repo_root = run_blocking_git(move || Ok(git.find_repo_root(&dir))).await?;
                Ok(RpcResponse::GitRoot { repo_root })
            }
            RpcRequest::GitLoadSnapshot { repo_root, target } => {
                let git = Arc::clone(&self.daemon.git_service);
                let bytes =
                    run_blocking_git(move || git.load_snapshot_bytes(&repo_root, &target)).await?;
                let stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let total_bytes = bytes.len() as u64;
                self.spawn_binary_download(stream_id, bytes);
                Ok(RpcResponse::GitSnapshot {
                    stream_id,
                    total_bytes,
                })
            }
            RpcRequest::GitLoadFileDiff {
                repo_root,
                rel_path,
            } => {
                let git = Arc::clone(&self.daemon.git_service);
                let bytes =
                    run_blocking_git(move || git.load_file_diff_bytes(&repo_root, &rel_path))
                        .await?;
                let stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let total_bytes = bytes.len() as u64;
                self.spawn_binary_download(stream_id, bytes);
                Ok(RpcResponse::GitSnapshot {
                    stream_id,
                    total_bytes,
                })
            }
            RpcRequest::GitLoadBranchMetadata { repo_root } => {
                let git = Arc::clone(&self.daemon.git_service);
                let (current_branch, local_branches, worktrees) =
                    run_blocking_git(move || git.load_branch_metadata(&repo_root)).await?;
                Ok(RpcResponse::GitBranchMetadata {
                    current_branch,
                    local_branches,
                    worktrees,
                })
            }
            RpcRequest::GitCreateWorktree {
                repo_root,
                branch,
                base_ref,
            } => {
                let git = Arc::clone(&self.daemon.git_service);
                let path = run_blocking_git(move || {
                    git.create_worktree(&repo_root, &branch, base_ref.as_deref())
                })
                .await?;
                Ok(RpcResponse::GitWorktreeCreated { path })
            }
            RpcRequest::GitRemoveWorktree {
                repo_root,
                worktree_path,
                force,
            } => {
                let git = Arc::clone(&self.daemon.git_service);
                run_blocking_git(move || git.remove_worktree(&repo_root, &worktree_path, force))
                    .await?;
                Ok(RpcResponse::Ack)
            }
            RpcRequest::GitReadCommits {
                repo_root,
                skip,
                limit,
            } => {
                let git = Arc::clone(&self.daemon.git_service);
                let (commits, has_more) =
                    run_blocking_git(move || git.read_commits(&repo_root, skip, limit)).await?;
                Ok(RpcResponse::GitCommits { commits, has_more })
            }
            RpcRequest::GitSingleCommit {
                repo_root,
                hash,
                include_shortstat,
            } => {
                let git = Arc::clone(&self.daemon.git_service);
                let commit = run_blocking_git(move || {
                    git.read_single_commit(&repo_root, &hash, include_shortstat)
                })
                .await?;
                Ok(RpcResponse::GitSingleCommit { commit })
            }
            RpcRequest::GitSearchCommits {
                repo_root,
                query,
                limit,
            } => {
                let git = Arc::clone(&self.daemon.git_service);
                let (commits, _) =
                    run_blocking_git(move || git.search_commits(&repo_root, &query, limit)).await?;
                Ok(RpcResponse::GitCommits {
                    commits,
                    has_more: false,
                })
            }
            RpcRequest::GitReadCommitFiles { repo_root, hash } => {
                let git = Arc::clone(&self.daemon.git_service);
                let files =
                    run_blocking_git(move || git.read_commit_files(&repo_root, &hash)).await?;
                Ok(RpcResponse::GitCommitFiles { files })
            }
            RpcRequest::GitTurnSnapshot { repo_root } => {
                let git = Arc::clone(&self.daemon.git_service);
                let val = run_blocking_git(move || git.turn_snapshot(&repo_root)).await?;
                let json = serde_json::to_value(val).unwrap_or(serde_json::Value::Null);
                Ok(RpcResponse::JsonValue(json))
            }
            RpcRequest::GitTurnDiff {
                repo_root,
                pre_snapshot,
            } => {
                let git = Arc::clone(&self.daemon.git_service);
                let val =
                    run_blocking_git(move || git.turn_diff(&repo_root, &pre_snapshot)).await?;
                let json = serde_json::to_value(val).unwrap_or(serde_json::Value::Null);
                Ok(RpcResponse::JsonValue(json))
            }
            RpcRequest::GitTurnRevert {
                repo_root,
                backend_state,
                is_reverted,
                files,
                fallback_diffs,
            } => {
                let git = Arc::clone(&self.daemon.git_service);
                let val = run_blocking_git(move || {
                    git.turn_revert(
                        &repo_root,
                        &backend_state,
                        is_reverted,
                        &files,
                        &fallback_diffs,
                    )
                })
                .await?;
                let json = serde_json::to_value(val).unwrap_or(serde_json::Value::Null);
                Ok(RpcResponse::JsonValue(json))
            }
            RpcRequest::GitTurnRestore {
                repo_root,
                backend_state,
                is_reverted,
                raw_diff,
                fallback_diffs,
            } => {
                let git = Arc::clone(&self.daemon.git_service);
                let val = run_blocking_git(move || {
                    git.turn_restore(
                        &repo_root,
                        &backend_state,
                        is_reverted,
                        raw_diff.as_deref(),
                        &fallback_diffs,
                    )
                })
                .await?;
                let json = serde_json::to_value(val).unwrap_or(serde_json::Value::Null);
                Ok(RpcResponse::JsonValue(json))
            }
            RpcRequest::GitTurnLoadPatch {
                repo_root,
                backend_state,
                files,
            } => {
                let git = Arc::clone(&self.daemon.git_service);
                let val = run_blocking_git(move || {
                    git.turn_load_patch(&repo_root, &backend_state, &files)
                })
                .await?;
                let json = serde_json::to_value(val).unwrap_or(serde_json::Value::Null);
                Ok(RpcResponse::JsonValue(json))
            }
            RpcRequest::GitTurnRestoreCheckpoint {
                repo_root,
                checkpoint,
            } => {
                let git = Arc::clone(&self.daemon.git_service);
                let ok =
                    run_blocking_git(move || git.turn_restore_checkpoint(&repo_root, &checkpoint))
                        .await?;
                Ok(RpcResponse::JsonValue(serde_json::Value::Bool(ok)))
            }
            RpcRequest::ProjectSearch {
                root,
                query,
                case_sensitive,
                whole_word,
                is_regex,
                include_pattern,
                exclude_pattern,
                context_lines,
                max_file_size,
                max_matches,
                update_paths,
            } => {
                let resolved_root = self.daemon.search_service.resolve_root(&root)?;
                let stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let cancel_flag = Arc::new(AtomicBool::new(false));
                let (ev_tx, ev_rx) = async_channel::unbounded();
                let params = ServerSearchParams {
                    root,
                    query,
                    case_sensitive,
                    whole_word,
                    is_regex,
                    include_pattern,
                    exclude_pattern,
                    context_lines,
                    max_file_size,
                    max_matches,
                    update_paths,
                };

                let cancel_for_bg = Arc::clone(&cancel_flag);
                tokio::task::spawn_blocking(move || {
                    run_streaming_search(&resolved_root, &params, &cancel_for_bg, &ev_tx);
                });

                self.spawn_search_pumper(stream_id, cancel_flag, ev_rx);
                Ok(RpcResponse::SearchStarted { stream_id })
            }
            RpcRequest::WatchStart { root } => {
                let stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let handle = self.daemon.watch_hub.subscribe(stream_id, &root)?;
                self.spawn_watch_pumper(handle);
                Ok(RpcResponse::WatchStarted { stream_id })
            }
            RpcRequest::WatchStop { stream_id } => {
                if let Ok(mut watches) = self.active_watches.lock()
                    && let Some(task) = watches.remove(&stream_id)
                {
                    task.abort();
                }
                self.daemon.watch_hub.stop_stream(stream_id);
                Ok(RpcResponse::Ack)
            }
            RpcRequest::PtyStart {
                cwd,
                cols,
                rows,
                shell,
                title,
            } => {
                let stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let sup = Arc::clone(&self.daemon.pty_supervisor);
                let outcome = tokio::task::spawn_blocking(move || {
                    sup.start_pty(
                        StartPtyParams {
                            cwd,
                            cols,
                            rows,
                            shell,
                            title,
                        },
                        stream_id,
                    )
                })
                .await
                .map_err(|err| {
                    RemoteError::new(
                        RemoteErrorCode::Internal,
                        format!("pty start task failed: {err}"),
                    )
                })??;
                let resp = RpcResponse::PtyStarted {
                    pty_id: outcome.pty_id.clone(),
                    stream_id,
                    cwd: outcome.cwd.clone(),
                    cols: outcome.cols,
                    rows: outcome.rows,
                    running: outcome.running,
                    exit_code: outcome.exit_code,
                    last_seq: outcome.last_seq,
                };
                self.spawn_pty_pumper(stream_id, 0, outcome);
                Ok(resp)
            }
            RpcRequest::PtyAttach {
                pty_id,
                after_seq,
                cols,
                rows,
            } => {
                let stream_id = self.daemon.next_stream_id.fetch_add(1, Ordering::Relaxed);
                let outcome = self
                    .daemon
                    .pty_supervisor
                    .attach_pty(&pty_id, after_seq, cols, rows, stream_id)?;
                let resp = RpcResponse::PtyAttached {
                    pty_id: outcome.pty_id.clone(),
                    stream_id,
                    cwd: outcome.cwd.clone(),
                    cols: outcome.cols,
                    rows: outcome.rows,
                    running: outcome.running,
                    exit_code: outcome.exit_code,
                    last_seq: outcome.last_seq,
                    truncated: outcome.truncated,
                };
                self.spawn_pty_pumper(stream_id, after_seq, outcome);
                Ok(resp)
            }
            RpcRequest::PtyInput { pty_id, data } => {
                let sup = Arc::clone(&self.daemon.pty_supervisor);
                tokio::task::spawn_blocking(move || sup.write_input(&pty_id, &data))
                    .await
                    .map_err(|err| {
                        RemoteError::new(
                            RemoteErrorCode::Internal,
                            format!("pty input task failed: {err}"),
                        )
                    })??;
                Ok(RpcResponse::Ack)
            }
            RpcRequest::PtyResize { pty_id, cols, rows } => {
                self.daemon.pty_supervisor.resize(&pty_id, cols, rows)?;
                Ok(RpcResponse::Ack)
            }
            RpcRequest::PtyDetach { pty_id, stream_id } => {
                if let Ok(mut pty_streams) = self.active_pty_streams.lock()
                    && let Some(handle) = pty_streams.remove(&stream_id)
                {
                    handle.pump_task.abort();
                }
                self.daemon.pty_supervisor.detach(&pty_id, stream_id);
                Ok(RpcResponse::Ack)
            }
            RpcRequest::PtyKill { pty_id } => {
                if let Ok(mut pty_streams) = self.active_pty_streams.lock() {
                    let matching: Vec<u64> = pty_streams
                        .iter()
                        .filter_map(|(&sid, h)| (h.pty_id == pty_id).then_some(sid))
                        .collect();
                    for sid in matching {
                        if let Some(handle) = pty_streams.remove(&sid) {
                            handle.pump_task.abort();
                        }
                    }
                }
                self.daemon.pty_supervisor.kill(&pty_id)?;
                Ok(RpcResponse::Ack)
            }
            RpcRequest::PtyList { cwd } => Ok(RpcResponse::PtyList {
                sessions: self.daemon.pty_supervisor.list(cwd.as_deref()),
            }),
        }
    }

    fn spawn_binary_download(self: &Arc<Self>, stream_id: u64, bytes: Vec<u8>) {
        let conn = Arc::clone(self);
        tokio::spawn(async move {
            for chunk in bytes.chunks(FILE_CHUNK_SIZE) {
                conn.send_frame(ServerOutboundFrame {
                    priority: ServerOutboundPriority::Bulk,
                    kind: FrameKind::StreamChunk,
                    id: stream_id,
                    raw_bytes: true,
                    payload: Bytes::copy_from_slice(chunk),
                });
            }
            conn.send_frame(ServerOutboundFrame {
                priority: ServerOutboundPriority::Bulk,
                kind: FrameKind::StreamEnd,
                id: stream_id,
                raw_bytes: true,
                payload: Bytes::new(),
            });
        });
    }

    fn spawn_search_pumper(
        self: &Arc<Self>,
        stream_id: u64,
        cancel_flag: Arc<AtomicBool>,
        ev_rx: async_channel::Receiver<crate::protocol::stream::RemoteSearchStreamEvent>,
    ) {
        let conn = Arc::clone(self);
        let cancel_c = Arc::clone(&cancel_flag);
        let pump_task = tokio::spawn(async move {
            let mut seq = 1u64;
            while let Ok(ev) = ev_rx.recv().await {
                if cancel_c.load(Ordering::Acquire) {
                    break;
                }
                let Ok(body) = serde_json::to_vec(&ev) else {
                    continue;
                };
                let payload = encode_stream_event(seq, StreamEventTag::SearchMatchBatch, &body);
                seq = seq.saturating_add(1);
                conn.send_frame(ServerOutboundFrame {
                    priority: ServerOutboundPriority::Normal,
                    kind: FrameKind::StreamEvent,
                    id: stream_id,
                    raw_bytes: true,
                    payload,
                });
            }
            if !cancel_c.load(Ordering::Acquire) {
                conn.send_frame(ServerOutboundFrame {
                    priority: ServerOutboundPriority::Normal,
                    kind: FrameKind::StreamEnd,
                    id: stream_id,
                    raw_bytes: true,
                    payload: Bytes::new(),
                });
            }
            if let Ok(mut searches) = conn.active_searches.lock() {
                searches.remove(&stream_id);
            }
        });
        if let Ok(mut searches) = self.active_searches.lock() {
            searches.insert(
                stream_id,
                ActiveSearchHandle {
                    cancel_flag,
                    pump_task,
                },
            );
        }
    }

    fn spawn_watch_pumper(self: &Arc<Self>, handle: WatchSubscriptionHandle) {
        let stream_id = handle.stream_id;
        let conn = Arc::clone(self);
        let pump_task = tokio::spawn(async move {
            let mut seq = 1u64;
            if handle.initial_dirty_event
                && let Ok(body) = serde_json::to_vec(&RemoteRepoWatchEvent::GitStateChanged)
            {
                let payload = encode_stream_event(seq, StreamEventTag::RepoWatch, &body);
                seq = seq.saturating_add(1);
                conn.send_frame(ServerOutboundFrame {
                    priority: ServerOutboundPriority::Normal,
                    kind: FrameKind::StreamEvent,
                    id: stream_id,
                    raw_bytes: true,
                    payload,
                });
            }
            while let Ok(ev) = handle.rx.recv().await {
                let Ok(body) = serde_json::to_vec(&ev) else {
                    continue;
                };
                let payload = encode_stream_event(seq, StreamEventTag::RepoWatch, &body);
                seq = seq.saturating_add(1);
                conn.send_frame(ServerOutboundFrame {
                    priority: ServerOutboundPriority::Normal,
                    kind: FrameKind::StreamEvent,
                    id: stream_id,
                    raw_bytes: true,
                    payload,
                });
            }
        });
        if let Ok(mut watches) = self.active_watches.lock() {
            watches.insert(stream_id, pump_task);
        }
    }

    fn check_idempotency(
        &self,
        scope: IdempotencyScope,
        key: u64,
    ) -> Option<Result<RpcResponse, RemoteError>> {
        self.daemon
            .idempotency_cache
            .lock()
            .ok()
            .and_then(|g| g.get(scope, key))
    }

    fn store_idempotency(
        &self,
        scope: IdempotencyScope,
        key: u64,
        outcome: Result<RpcResponse, RemoteError>,
    ) {
        if let Ok(mut g) = self.daemon.idempotency_cache.lock() {
            g.insert(scope, key, outcome);
        }
    }

    fn spawn_pty_pumper(
        self: &Arc<Self>,
        stream_id: u64,
        after_seq: u64,
        outcome: PtyAttachOutcome,
    ) {
        let conn = Arc::clone(self);
        let pty_id = outcome.pty_id.clone();
        let pump_task = tokio::spawn(async move {
            let mut last_sent_seq = after_seq;

            for (seq, data) in outcome.replay_chunks {
                if seq <= last_sent_seq {
                    continue;
                }
                last_sent_seq = seq;
                let payload = encode_stream_event(seq, StreamEventTag::PtyOutput, &data);
                if conn
                    .out_normal
                    .send(ServerOutboundFrame {
                        priority: ServerOutboundPriority::Normal,
                        kind: FrameKind::StreamEvent,
                        id: stream_id,
                        raw_bytes: true,
                        payload,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
            }

            let replay_complete = ReplayCompletePayload {
                after_seq,
                head_seq: outcome.last_seq,
                acp_session_id: None,
                agent_name: None,
                config_options: Vec::new(),
                is_streaming: outcome.running,
            };
            if let Ok(body) = serde_json::to_vec(&replay_complete) {
                let payload =
                    encode_stream_event(outcome.last_seq, StreamEventTag::ReplayComplete, &body);
                if conn
                    .out_normal
                    .send(ServerOutboundFrame {
                        priority: ServerOutboundPriority::Normal,
                        kind: FrameKind::StreamEvent,
                        id: stream_id,
                        raw_bytes: true,
                        payload,
                    })
                    .await
                    .is_err()
                {
                    return;
                }
            }

            if outcome.running {
                while let Ok(ev) = outcome.live_rx.recv().await {
                    match ev {
                        PtyStreamEvent::Output { seq, data } => {
                            if seq <= last_sent_seq {
                                continue;
                            }
                            last_sent_seq = seq;
                            let payload =
                                encode_stream_event(seq, StreamEventTag::PtyOutput, &data);
                            if conn
                                .out_normal
                                .send(ServerOutboundFrame {
                                    priority: ServerOutboundPriority::Normal,
                                    kind: FrameKind::StreamEvent,
                                    id: stream_id,
                                    raw_bytes: true,
                                    payload,
                                })
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        PtyStreamEvent::Exited { seq, exit_code } => {
                            if seq <= last_sent_seq {
                                continue;
                            }
                            if let Ok(body) = serde_json::to_vec(&PtyExitedPayload { exit_code }) {
                                let payload =
                                    encode_stream_event(seq, StreamEventTag::PtyExited, &body);
                                let _ = conn
                                    .out_normal
                                    .send(ServerOutboundFrame {
                                        priority: ServerOutboundPriority::Normal,
                                        kind: FrameKind::StreamEvent,
                                        id: stream_id,
                                        raw_bytes: true,
                                        payload,
                                    })
                                    .await;
                            }
                            break;
                        }
                    }
                }
            } else if let Ok(body) = serde_json::to_vec(&PtyExitedPayload {
                exit_code: outcome.exit_code,
            }) {
                let payload =
                    encode_stream_event(outcome.last_seq, StreamEventTag::PtyExited, &body);
                let _ = conn
                    .out_normal
                    .send(ServerOutboundFrame {
                        priority: ServerOutboundPriority::Normal,
                        kind: FrameKind::StreamEvent,
                        id: stream_id,
                        raw_bytes: true,
                        payload,
                    })
                    .await;
            }

            let _ = conn
                .out_normal
                .send(ServerOutboundFrame {
                    priority: ServerOutboundPriority::Normal,
                    kind: FrameKind::StreamEnd,
                    id: stream_id,
                    raw_bytes: true,
                    payload: Bytes::new(),
                })
                .await;
            if let Ok(mut map) = conn.active_pty_streams.lock() {
                map.remove(&stream_id);
            }
        });
        if let Ok(mut map) = self.active_pty_streams.lock() {
            map.insert(stream_id, ActivePtyStreamHandle { pty_id, pump_task });
        }
    }

    fn spawn_stream_pumper(
        self: &Arc<Self>,
        stream_id: u64,
        session_id: String,
        ev_rx: async_channel::Receiver<SupervisorStreamItem>,
    ) {
        let conn = Arc::clone(self);
        let pump_task = tokio::spawn(async move {
            while let Ok(item) = ev_rx.recv().await {
                match item {
                    SupervisorStreamItem::Event(ev) => {
                        let payload = encode_stream_event(ev.seq, ev.tag, &ev.payload);
                        conn.send_frame(ServerOutboundFrame {
                            priority: ServerOutboundPriority::Normal,
                            kind: FrameKind::StreamEvent,
                            id: stream_id,
                            raw_bytes: true,
                            payload,
                        });
                    }
                    SupervisorStreamItem::ReplayComplete(rc) => {
                        let body = serde_json::to_vec(&rc).unwrap_or_default();
                        let payload =
                            encode_stream_event(rc.head_seq, StreamEventTag::ReplayComplete, &body);
                        conn.send_frame(ServerOutboundFrame {
                            priority: ServerOutboundPriority::Normal,
                            kind: FrameKind::StreamEvent,
                            id: stream_id,
                            raw_bytes: true,
                            payload,
                        });
                    }
                }
            }
        });
        if let Ok(mut map) = self.active_streams.lock() {
            map.insert(
                stream_id,
                ActiveStreamHandle {
                    session_id,
                    pump_task,
                },
            );
        }
    }
}

async fn run_blocking_git<T, F>(f: F) -> Result<T, RemoteError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, RemoteError> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| RemoteError::new(RemoteErrorCode::Internal, format!("git task panic: {e}")))?
}

fn generate_boot_id() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let pid = u64::from(std::process::id());
    (nanos as u64) ^ (pid.rotate_left(32))
}

#[must_use]
pub fn socket_paths(socket_dir: &Path) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    (
        socket_dir.join("stdin.sock"),
        socket_dir.join("stdout.sock"),
        socket_dir.join("stderr.sock"),
        socket_dir.join("daemon.pid"),
    )
}

#[must_use]
pub fn daemon_lock_path(socket_dir: &Path) -> PathBuf {
    socket_dir.join("daemon.lock")
}
