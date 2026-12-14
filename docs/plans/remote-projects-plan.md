# План реализации Remote Projects и удалённых ACP-агентов в `aera`

> Архитектура первоклассных удалённых проектов (`RemoteHost` + `ProjectTarget::Remote`) на базе единого крейта `crates/aera-remote` (client + headless daemon) поверх SSH `ControlMaster`, с автономными фоновыми ACP-агентами, `seq`-реплеем при обрывах сети и дельта-синхронизацией профилей.

---

## 1. Архитектурный обзор

### Ключевые принципы

1. **Удалённый проект — первоклассная сущность**, а не изолированная боковая панель: переключение на `ProjectTarget::Remote` прозрачно переводит `Agent`, `Files`, `Editor`, `Terminal`, `Changes`, `History` и `GlobalSearch` на удалённый сервер через `ProjectBackend`.
2. **Один крейт `crates/aera-remote`** с feature-гейтами `client` и `server` + бинарь `aera-remote` (статический `musl` под Linux без `gpui`).
3. **Разделение `proxy` и `run`** (подход Zed): SSH запускает лёгкий `aera-remote proxy`, который прокидывает `stdin`/`stdout`/`stderr` в 3 Unix-сокета долгоживущего демона `aera-remote run`. При обрыве сети умирает только `proxy`, а демон и все ACP-агенты продолжают работать.
4. **ACP-супервизор живёт внутри демона** (улучшение относительно Zed):
   - `ReadTextFile` / `WriteTextFile` исполняются локально на диске сервера (`0` сетевых RTT).
   - Агенты переживают закрытие крышки Mac и смену сети.
   - Каждое событие получает монотонный `seq: u64` и пишется в RAM-кольцо + append-only WAL → восстановление за `O(Δ)`.
5. **Нулевые лишние аллокации на горячем пути**:
   - Один `Vec<u8>` на чтение и один буфер на запись в каждом соединении.
   - Сырые байты (`AcpRawJson`, `RawChunk`) без двойного JSON-в-JSON и без base64.
   - Приоритетная отправка: `Ping`, `AcpCommand`, `PermissionReply` обгоняют фоновые чанки файлов/профилей.
   - `unsafe_code = "forbid"` (наследуется из workspace).

### Схема взаимодействия

```mermaid
flowchart LR
    subgraph Mac["macOS: aera (GPUI)"]
        UI["AeraApp / ProjectPopover / ChatView / Editor"]
        PB["ProjectBackend::Remote"]
        RC["RemoteHostClient (Mux + Heartbeat + Reconnect)"]
        SSH["ssh ControlMaster + ssh -T ... proxy"]
        UI --> PB --> RC --> SSH
    end

    subgraph Server["Remote Linux/macOS Host"]
        PROXY["aera-remote proxy (stdin/stdout ↔ Unix sockets)"]
        DAEMON["aera-remote run (DaemonServer)"]
        SUP["SessionSupervisor (ACP + RingBuffer/WAL)"]
        FS["RemoteFsService / RemoteGitService / RemoteWatcher"]
        PROF["ProfileSyncStore (~/.aera/profiles)"]
        ACP["ACP Agent Process (stdio, local FS)"]

        SSH <-->|"14-byte binary frames"| PROXY
        PROXY <-->|"3 Unix sockets"| DAEMON
        DAEMON --> SUP --> ACP
        DAEMON --> FS
        DAEMON --> PROF
    end
```

---

## 2. Структура крейта `crates/aera-remote`

```text
crates/aera-remote/
├── Cargo.toml
├── src/
│   ├── lib.rs                      # реэкспорт protocol + #[cfg(feature = "client")] client
│   ├── protocol/
│   │   ├── mod.rs                  # FrameHeader, FrameKind, FrameFlags, FrameCodec
│   │   ├── rpc.rs                  # RpcRequest, RpcResponse, RemoteError
│   │   ├── stream.rs               # StreamEvent, AcpStreamPayload, RepoWatchPayload
│   │   ├── profile.rs              # ProfileSyncRule, ProfileManifest, ProfileFileDigest
│   │   └── command.rs              # RemoteCommand (length-prefixed JSON over stdin для `exec`)
│   ├── client/
│   │   ├── mod.rs                  # RemoteHostManager (пул соединений на уровне приложения)
│   │   ├── ssh_config.rs           # Парсер ~/.ssh/config (Host, HostName, User, Port, IdentityFile)
│   │   ├── ssh_transport.rs        # SshControlMaster, SshProxyProcess, RemotePlatform probe
│   │   ├── bootstrap.rs            # Проверка версии демона, автозагрузка / аплоад по SSH, SHA-256
│   │   ├── connection.rs           # RemoteHostClient, ConnectionState, Multiplexer, Heartbeat
│   │   ├── acp_bridge.rs           # RemoteAcpBridge (async_channel<AcpCommand/AcpEvent> ↔ Mux)
│   │   └── profile_sync.rs         # ProfileSyncClient (сбор манифеста, дельта-аплоад, sync-back)
│   ├── server/
│   │   ├── mod.rs                  # CLI subcommands: run, proxy, exec, version
│   │   ├── proxy.rs                # execute_proxy, PID-проверка, exit code 90 (ServerNotRunning)
│   │   ├── daemon.rs               # DaemonServer, 3 Unix-сокета, accept loop, RPC router
│   │   ├── exec.rs                 # execute_command (чтение RemoteCommand из stdin + exec())
│   │   ├── acp_supervisor.rs       # SessionSupervisor, ManagedAcpSession, PendingPermissions
│   │   ├── event_log.rs            # SessionEventLog (RingBuffer + indexed append-only WAL)
│   │   ├── fs_service.rs           # ReadDirsBatch, ReadFile (chunked), WriteFile (atomic + hash)
│   │   ├── git_service.rs          # GitSnapshot, GitLog, GitTurnDiff, RemoteSearch
│   │   ├── watcher.rs              # notify + дебаунс 120ms + offline dirty flag
│   │   ├── installer.rs            # Установка Linux-бинарей ACP-агентов из ACP Registry
│   │   └── profile_store.rs        # Атомарная запись 0600, diff манифестов, watch токенов
│   └── bin/
│       └── aera_remote.rs          # Entry point бинаря (required-features = ["server"])
└── tests/
    └── localhost_e2e.rs            # Интеграционные тесты client ↔ env!("CARGO_BIN_EXE_aera-remote")
```

### `crates/aera-remote/Cargo.toml`

```toml
[package]
name = "aera-remote"
version = "0.1.0"
edition.workspace = true
rust-version.workspace = true

[lib]
path = "src/lib.rs"

[[bin]]
name = "aera-remote"
path = "src/bin/aera_remote.rs"
required-features = ["server"]

[features]
default = ["client", "server"]
client = []
server = ["dep:notify", "dep:agent-client-protocol"]

[dependencies]
anyhow = { workspace = true }
async-channel = { workspace = true }
flate2 = { workspace = true }
futures = { workspace = true }
serde = { workspace = true }
serde_json = { workspace = true }
sha2 = { workspace = true }
tokio = { workspace = true, features = ["io-util", "net", "process", "sync", "fs", "time"] }
notify = { version = "8", optional = true }
agent-client-protocol = { workspace = true, optional = true }

[lints]
workspace = true
```

---

## 3. Протокол на проводе (`src/protocol/`)

### 3.1. Бинарный фрейминг (`protocol/mod.rs`)

```rust
pub const PROTOCOL_VERSION: u16 = 1;
pub const FRAME_HEADER_LEN: usize = 14;
pub const MAX_FRAME_PAYLOAD: usize = 16 * 1024 * 1024; // 16 MiB
pub const COMPRESS_THRESHOLD: usize = 4096;            // gzip только для > 4 KiB
pub const FILE_CHUNK_SIZE: usize = 64 * 1024;          // 64 KiB чанки (без head-of-line blocking)

/// Код выхода `aera-remote proxy --reconnect`, если демон мёртв (аналог Zed ProxyLaunchError).
pub const EXIT_CODE_SERVER_NOT_RUNNING: i32 = 90;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    Ping = 1,
    Pong = 2,
    Request = 3,
    Response = 4,
    Error = 5,
    /// Подписки: ACP-события, RepoWatchEvent, ProfileUpdated.
    StreamEvent = 6,
    /// Потоковая передача больших бинарных данных (файлы, профили, большие диффы) без base64.
    StreamChunk = 7,
    StreamEnd = 8,
    /// Отмена долгого RPC (например GlobalSearch при новом символе в поиске).
    CancelRequest = 9,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameFlags(pub u8);

impl FrameFlags {
    pub const GZIP: u8 = 1 << 0;
    pub const RAW_BYTES: u8 = 1 << 1; // payload — сырые байты, не JSON/postcard
}

/// 14-байтный заголовок фиксированного размера:
/// `[len: u32 LE][flags: u8][kind: u8][id: u64 LE]`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub len: u32,
    pub flags: FrameFlags,
    pub kind: FrameKind,
    /// `request_id` для Request/Response/Error/Cancel, `stream_id` для Stream*.
    pub id: u64,
}

/// Переиспользуемый кодек с O(1) амортизированных аллокаций на кадр.
#[derive(Debug, Default)]
pub struct FrameCodec {
    read_buf: Vec<u8>,
    decompress_buf: Vec<u8>,
    write_buf: Vec<u8>,
}

impl FrameCodec {
    /// Читает следующий фрейм в `read_buf` (или `decompress_buf`), возвращая срез без лишних копий.
    pub async fn read_frame<'a, R: tokio::io::AsyncRead + Unpin>(
        &'a mut self,
        reader: &mut R,
    ) -> anyhow::Result<(FrameHeader, &'a [u8])>;

    /// Кодирует заголовок + (опционально сжатый) payload в `write_buf` и пишет в `writer`.
    pub async fn write_frame<W: tokio::io::AsyncWrite + Unpin>(
        &mut self,
        writer: &mut W,
        kind: FrameKind,
        id: u64,
        raw_bytes: bool,
        payload: &[u8],
    ) -> anyhow::Result<()>;
}
```

### 3.2. RPC-сообщения (`protocol/rpc.rs`)

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RpcRequest {
    // --- Handshake & Health ---
    Hello {
        protocol_version: u16,
        client_id: String,
    },
    ShutdownDaemon,

    // --- ACP Sessions ---
    SessionList,
    SessionStart {
        idempotency_key: u64,
        agent_id: String,
        command: String,
        args: Vec<String>,
        /// Сырые шаблоны env (с `~/`), тильда раскрывается относительно удалённого `$HOME`!
        env: BTreeMap<String, String>,
        remote_cwd: String,
        resume_session_id: Option<String>,
        system_prompt: Option<RemoteSystemPrompt>,
    },
    SessionAttach {
        session_id: String,
        after_seq: u64,
    },
    SessionDetach {
        stream_id: u64,
    },
    SessionSendPrompt {
        idempotency_key: u64,
        session_id: String,
        /// Сырой JSON `Vec<ContentBlock>` (без переупаковки на демоне).
        blocks_json: String,
    },
    SessionCancel {
        session_id: String,
    },
    SessionAuthenticate {
        session_id: String,
        method_id: String,
    },
    SessionSetConfig {
        session_id: String,
        config_id: String,
        value: String,
    },
    SessionPermissionReply {
        idempotency_key: u64,
        session_id: String,
        permission_req_id: u64,
        option_id: Option<String>,
    },
    SessionKill {
        session_id: String,
    },

    // --- Profile Sync ---
    ProfileDiffManifest {
        profile_id: String,
        files: Vec<ProfileFileDigest>,
    },
    ProfileUploadBegin {
        profile_id: String,
        rel_path: String,
        unix_mode: u32,
        total_bytes: u64,
        sha256: [u8; 32],
    },
    ProfileDownloadFile {
        profile_id: String,
        rel_path: String,
    },

    // --- Agent Binary Installer ---
    AgentProbeInstalled {
        agent_ids: Vec<String>,
    },
    AgentInstallFromRegistry {
        agent_id: String,
        version: String,
        archive_url: String,
        cmd_rel_path: String,
        expected_sha256: Option<String>,
    },

    // --- Remote Project FS ---
    FsStat { path: String },
    FsReadDirsBatch { paths: Vec<String> },
    FsReadFile { path: String, max_bytes: u64 },
    FsWriteFile {
        path: String,
        /// Оптимистичная блокировка: защита от перезаписи, если агент правил файл параллельно.
        expected_sha256: Option<[u8; 32]>,
        total_bytes: u64,
    },

    // --- Remote Git & Search ---
    GitFindRoot { dir: String },
    GitLoadSnapshot { repo_root: String, target: RemoteComparisonTarget },
    GitLoadBranchMetadata { repo_root: String },
    GitReadCommits { repo_root: String, skip: usize, limit: usize },
    GitTurnSnapshot { repo_root: String },
    GitTurnDiff { repo_root: String, pre_snapshot: serde_json::Value },
    GitTurnRevert { repo_root: String, backend_state: serde_json::Value },
    ProjectSearch {
        root: String,
        query: String,
        case_sensitive: bool,
        max_matches: usize,
    },

    // --- Remote Watcher ---
    WatchStart { root: String },
    WatchStop { stream_id: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "res", rename_all = "snake_case")]
pub enum RpcResponse {
    HelloAck {
        daemon_version: String,
        daemon_boot_id: u64,
        remote_home: String,
        platform: RemotePlatform,
        active_sessions: Vec<RemoteSessionSummary>,
    },
    Ack,
    SessionList { sessions: Vec<RemoteSessionSummary> },
    SessionStarted { session_id: String, stream_id: u64 },
    SessionAttached { stream_id: u64, head_seq: u64 },
    ProfileMissingFiles { missing_paths: Vec<String>, newer_on_remote: Vec<ProfileFileDigest> },
    UploadReady { upload_stream_id: u64 },
    FsStat { exists: bool, is_dir: bool, size: u64, sha256: Option<[u8; 32]> },
    FsDirsBatch { dirs: Vec<RemoteDirListing> },
    FsFileReady { download_stream_id: u64, total_bytes: u64, sha256: [u8; 32], is_binary: bool },
    FsWritten { new_sha256: [u8; 32] },
    GitRoot { repo_root: Option<String> },
    GitSnapshot { stream_id: u64, total_bytes: u64 },
    GitBranchMetadata { current_branch: String, local_branches: Vec<String>, worktrees: Vec<RemoteWorktree> },
    GitCommits { commits_json: String, has_more: bool },
    JsonValue(serde_json::Value),
    SearchStarted { stream_id: u64 },
    WatchStarted { stream_id: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteError {
    pub code: RemoteErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteErrorCode {
    ProtocolMismatch,
    NotFound,
    PermissionDenied,
    HashConflict,
    SessionNotFound,
    Disconnected,
    Cancelled,
    Internal,
}
```

### 3.3. Потоковые события (`protocol/stream.rs`)

```rust
/// Компактный бинарный префикс внутри `FrameKind::StreamEvent`:
/// `[seq: u64 LE][tag: u8][body...]`
/// Для `AcpRawNotification` `body` — это сырые UTF-8 байты `SessionNotification` (zero double-encoding).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamEventTag {
    AcpRawNotification = 1,
    AcpLifecycle = 2,      // Connected, TurnFinished, AuthRequired, AuthUrl, AuthFailed, AuthSucceeded, Error, Disconnected
    AcpFsWrite = 3,        // path + old/new text (или компактный diff)
    AcpPermissionReq = 4,  // permission_req_id + title + tool_kind + detail + options
    AcpConfigUpdated = 5,  // Vec<SessionConfigOption>
    RepoWatch = 6,         // GitStateChanged | FilesChanged(Vec<String>)
    SearchMatchBatch = 7,  // батч совпадений GlobalSearch
    ProfileUpdated = 8,    // sync-back уведомление об обновлённом OAuth-токене
    ReplayComplete = 9,    // маркер: реплей `after_seq..=head_seq` завершён, дальше live-режим
}
```

### 3.4. Безопасный запуск команд (`protocol/command.rs`)

Аналог `RemoteCommand` из Zed для терминалов и спецкоманд — без shell-экранирования и утечки секретов в `ps aux`:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub working_dir: Option<String>,
}

impl RemoteCommand {
    /// Кодирует `[u32 LE len][JSON]` для отправки первыми байтами в `stdin` процесса `aera-remote exec`.
    pub fn encode(&self) -> anyhow::Result<Vec<u8>>;
    pub fn decode_from_reader(reader: &mut impl std::io::Read) -> anyhow::Result<Self>;
}
```

---

## 4. Клиентская часть (`src/client/`)

### 4.1. Конфигурация хоста и парсер `~/.ssh/config`

```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RemoteHostId(pub String); // UUID или slug

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHostConfig {
    pub id: RemoteHostId,
    pub name: String,
    /// Либо алиас из ~/.ssh/config, либо `user@host` / IP.
    pub ssh_target: String,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub extra_ssh_args: Vec<String>,
    pub default_cwd: Option<String>,
    pub auto_sync_profiles: bool,
    pub upload_binary_over_ssh: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePlatform {
    pub os: RemoteOs,     // Linux | MacOs
    pub arch: RemoteArch, // X86_64 | Aarch64
}

/// Лёгкий парсер `~/.ssh/config` (и `Include`-директив) без внешних зависимостей.
pub struct SshConfigParser;

impl SshConfigParser {
    pub fn parse_user_ssh_config() -> Vec<SshConfigHostEntry>;
}
```

### 4.2. SSH-транспорт и бутстрап демона (`ssh_transport.rs`, `bootstrap.rs`)

```rust
/// Держит один `ssh -o ControlMaster=yes -o ControlPath=<tmp>/ctrl.sock` на сервер.
pub struct SshControlMaster {
    config: RemoteHostConfig,
    control_socket: PathBuf,
    temp_dir: PathBuf,
    master_child: Option<tokio::process::Child>,
}

impl SshControlMaster {
    pub async fn connect(config: RemoteHostConfig) -> anyhow::Result<Self>;
    /// Быстрая проверка `ssh -O check` (таймаут 2s). При залипании — kill + recreate.
    pub async fn ensure_alive(&mut self) -> anyhow::Result<()>;
    /// Запускает команду поверх ControlMaster (без нового handshake, ~5ms).
    pub fn command(&self, remote_cmd: &str, allocate_tty: bool) -> tokio::process::Command;
    /// Собирает команду для `aera-terminal` (интерактивный shell в `remote_cwd`).
    pub fn build_terminal_ssh_args(&self, remote_cwd: &str) -> Vec<String>;
}

/// Деплой и проверка версии `~/.aera/bin/aera-remote` на сервере.
pub struct DaemonBootstrap;

impl DaemonBootstrap {
    /// 1. Одним скриптом узнаёт `uname -sm`, `$HOME`, версию установленного `~/.aera/bin/aera-remote`.
    /// 2. Если бинарь отсутствует или версия != `EXPECTED_DAEMON_VERSION`:
    ///    - Пробует скачать релизный tarball на сервере (`curl`/`wget`) + проверить SHA-256.
    ///    - Если `upload_binary_over_ssh` или нет инета — качает локально на маке и льёт через `ssh ... 'cat > ~/.aera/bin/.tmp && chmod +x && mv'`.
    pub async fn ensure_daemon_binary(
        master: &SshControlMaster,
        expected_version: &str,
        on_status: impl Fn(&str) + Send,
    ) -> anyhow::Result<RemoteDaemonInfo>;
}
```

### 4.3. Стейт-машина соединения и мультиплексор (`connection.rs`)

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Disconnected,
    Connecting { step: String },
    Connected {
        daemon_boot_id: u64,
        rtt_ms: u32,
        platform: RemotePlatform,
        remote_home: String,
    },
    Degraded { missed_heartbeats: u8 },
    Reconnecting { attempt: u8, next_retry_ms: u64 },
    ServerRestarted,
    Failed { error: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OutboundPriority {
    /// Ping, Pong, CancelRequest, PermissionReply, AcpCommand
    High = 0,
    /// Обычные RPC (ReadDirs, ReadFile, GitSnapshot)
    Normal = 1,
    /// Чанки файлов и аплоад профилей (64 KiB)
    Bulk = 2,
}

pub struct OutboundFrame {
    pub priority: OutboundPriority,
    pub kind: FrameKind,
    pub id: u64,
    pub raw_bytes: bool,
    pub payload: Vec<u8>,
}

/// Управляет одним мультиплексированным соединением к удалённому хосту.
pub struct RemoteHostClient {
    host_id: RemoteHostId,
    config: RemoteHostConfig,
    state_tx: tokio::sync::watch::Sender<ConnectionState>,
    state_rx: tokio::sync::watch::Receiver<ConnectionState>,
    next_req_id: AtomicU64,
    next_idempotency_key: AtomicU64,
    /// Раздельные каналы по приоритету (writer_task опрашивает `select_biased!` High → Normal → Bulk).
    out_high: async_channel::Sender<OutboundFrame>,
    out_normal: async_channel::Sender<OutboundFrame>,
    out_bulk: async_channel::Sender<OutboundFrame>,
    pending_rpcs: Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Result<Vec<u8>, RemoteError>>>>>,
    /// Активные подписки; хранят метаданные для автоматического переподключения с `after_seq`.
    subscriptions: Arc<Mutex<HashMap<u64, ActiveSubscription>>>,
}

struct ActiveSubscription {
    kind: SubscriptionKind, // AcpSession { session_id, last_seq: Arc<AtomicU64> } | RepoWatch { root } | Search
    tx: async_channel::Sender<IncomingStreamMsg>,
}

impl RemoteHostClient {
    pub async fn call(&self, req: RpcRequest) -> Result<RpcResponse, RemoteError>;
    pub async fn call_cancellable(&self, req: RpcRequest) -> (u64, impl Future<Output = Result<RpcResponse, RemoteError>>);
    pub async fn cancel_request(&self, req_id: u64);
    /// Подписка на ACP-сессию с авто-реплеем при каждом реконнекте.
    pub async fn attach_session(
        &self,
        session_id: String,
        after_seq: u64,
    ) -> Result<(u64, async_channel::Receiver<IncomingStreamMsg>), RemoteError>;
    /// Скачивание бинарного стрима чанками (ReadFile / GitSnapshot / ProfileDownload).
    pub async fn read_binary_stream(&self, stream_id: u64, total_bytes: u64) -> Result<Vec<u8>, RemoteError>;
    /// Потоковая отправка бинарных данных чанками по 64 KiB (WriteFile / ProfileUpload).
    pub async fn write_binary_stream(&self, stream_id: u64, data: &[u8]) -> Result<(), RemoteError>;
    /// Подписка на изменения `ConnectionState` для UI.
    pub fn subscribe_state(&self) -> tokio::sync::watch::Receiver<ConnectionState>;
    pub async fn force_reconnect(&self);
}

/// Приложенческий реестр подключённых хостов (живёт в `AeraApp`).
pub struct RemoteHostManager {
    hosts: HashMap<RemoteHostId, Arc<RemoteHostClient>>,
}
```

#### Цикл реконнекта (внутри `RemoteHostClient`)
1. `heartbeat_task`: шлёт `Ping` каждые `5s`, ждёт `Pong` `5s`. При `3` пропусках или `EOF` в `reader_task` → переход в `Reconnecting`.
2. Все незавершённые `pending_rpcs` получают `Err(RemoteError::Disconnected)`.
3. `SshControlMaster::ensure_alive()` (при залипании — kill & respawn мастера).
4. Запуск `ssh ... ~/.aera/bin/aera-remote proxy --identifier <host_id> --reconnect`:
   - Если exit code == `90` (`EXIT_CODE_SERVER_NOT_RUNNING`): ставим `ConnectionState::ServerRestarted`, запускаем `proxy --identifier <host_id>` (cold start нового демона), уведомляем `ChatView` о возможности `Resume`.
   - Если успешно подключились: `Hello` → `HelloAck` → **автоматически переподписываем все `ActiveSubscription`** с их текущим `last_seq.load(Ordering::Acquire)`!
5. Backoff: `500ms`, `1s`, `2s`, `4s`, `8s`, cap `15s` + jitter ±20%.

---

## 5. Серверный демон `aera-remote` (`src/server/`)

### 5.1. CLI и разделение `proxy` / `run` (`server/mod.rs`, `server/proxy.rs`)

```rust
pub enum ServerCommand {
    /// Запускается демоном в фоне (setsid). Слушает 3 Unix-сокета в `~/.aera/run/<id>/`.
    Run {
        identifier: String,
        socket_dir: PathBuf,
    },
    /// Запускается по SSH. Переливает stdin/stdout/stderr ↔ 3 Unix-сокета.
    /// При `--reconnect` и мёртвом PID завершается с кодом 90.
    Proxy {
        identifier: String,
        reconnect: bool,
    },
    /// Читает length-prefixed `RemoteCommand` из stdin и делает `exec()` целевого процесса.
    Exec,
    /// Выводит `PROTOCOL_VERSION` и версию сборки для `DaemonBootstrap`.
    Version,
}
```

### 5.2. Ядро демона и ACP-супервизор (`server/daemon.rs`, `server/acp_supervisor.rs`)

```rust
pub struct DaemonServer {
    boot_id: u64,
    socket_dir: PathBuf,
    supervisor: Arc<SessionSupervisor>,
    fs_service: Arc<RemoteFsService>,
    git_service: Arc<RemoteGitService>,
    profile_store: Arc<ProfileStore>,
    installer: Arc<RemoteAgentInstaller>,
    /// Защита от дублей мутирующих команд (`SendPrompt`, `PermissionReply`) при обрыве сети.
    idempotency_cache: Mutex<IdempotencyRing<256>>,
    /// Сбрасывается в `true`, если `inotify` сработал, пока клиент был офлайн.
    offline_fs_dirty: AtomicBool,
}

/// Управляет всеми живыми и завершёнными ACP-сессиями на сервере.
pub struct SessionSupervisor {
    sessions: Mutex<HashMap<String, Arc<ManagedAcpSession>>>,
    sessions_dir: PathBuf, // ~/.aera/remote-sessions/
}

pub struct ManagedAcpSession {
    pub session_id: String,
    pub agent_id: String,
    pub remote_cwd: String,
    pub status: AtomicU8, // Connecting | Idle | Streaming | NeedsAttention | Exited
    /// Команды к локальному процессу агента (внутри демона).
    pub cmd_tx: async_channel::Sender<LocalAcpCommand>,
    /// Кольцевой буфер + append-only WAL с монотонной нумерацией `seq: u64`.
    pub event_log: Mutex<SessionEventLog>,
    /// Запаркованные `RequestPermissionRequest` — живут даже если клиент офлайн!
    pub pending_permissions: Mutex<HashMap<u64, PendingPermissionEntry>>,
    /// Текущие подписчики (подключённый клиент), получающие live tail.
    pub subscribers: Mutex<Vec<SessionSubscriber>>,
}

struct PendingPermissionEntry {
    req_id: u64,
    payload: PermissionPromptPayload,
    responder: tokio::sync::oneshot::Sender<Option<String>>,
}
```

### 5.3. Персистентный лог событий `SessionEventLog` (`server/event_log.rs`)

Обеспечивает реплей за `O(Δ)` без хранения гигабайт истории в RAM:

```rust
const RING_CAPACITY: usize = 2048;
const INDEX_STRIDE: u64 = 64; // смещение в WAL-файле на каждые 64 события

#[derive(Debug, Clone)]
pub struct LoggedEvent {
    pub seq: u64,
    pub tag: StreamEventTag,
    /// Уже готовые сериализованные байты (сырой JSON для `AcpRawNotification`).
    pub payload: Arc<[u8]>,
}

pub struct SessionEventLog {
    next_seq: u64,
    ring: VecDeque<LoggedEvent>,      // последние 2048 событий в RAM -> O(1) доступ
    wal_file: std::fs::File,          // ~/.aera/remote-sessions/<id>.wal
    /// Разреженный индекс `(seq -> file_offset)` каждые 64 записи -> O(log N) seek.
    sparse_index: Vec<(u64, u64)>,
}

impl SessionEventLog {
    /// Присваивает `seq`, пишет в WAL (`[seq:u64][tag:u8][len:u32][payload]`), кладёт в `ring`.
    pub fn append(&mut self, tag: StreamEventTag, payload: Vec<u8>) -> anyhow::Result<LoggedEvent>;

    /// Возвращает все события с `seq > after_seq`:
    /// - Если `after_seq` попадает в `ring` — ноль дискового I/O (`O(Δ)`).
    /// - Иначе `binary_search` по `sparse_index` + последовательное чтение хвоста WAL.
    pub fn read_after(&self, after_seq: u64) -> anyhow::Result<Vec<LoggedEvent>>;
}
```

---

## 6. Синхронизация профилей (`protocol/profile.rs`, `client/profile_sync.rs`, `server/profile_store.rs`)

### Правила отбора файлов (без кэшей и живых SQLite-баз)

```rust
#[derive(Debug, Clone)]
pub struct ProfileSyncRule {
    pub root_agent_id: &'static str,
    pub include_globs: &'static [&'static str],
    pub exclude_globs: &'static [&'static str],
    pub max_file_bytes: u64,
}

/// Встроенные правила синхронизации под провайдеры из `acp_profiles.rs`:
/// - `claude-code-acp`: include `.credentials.json`, `settings.json`, `CLAUDE.md`, `.mcp.json`;
///   exclude `projects/**`, `debug/**`, `todos/**`, `*.log`, `*.db*`.
/// - `codex-acp`: include `auth.json`, `config.toml`, `instructions.md`;
///   exclude `sessions/**`, `log/**`.
/// - `antigravity-acp` / `gemini`: include auth/token JSON + `settings.json`;
///   exclude `brain/**`, `cache/**`, `*.sock`, `*.db*`.
/// - Generic fallback: файлы <= 1 MiB, кроме `*.db*`, `*.log`, `cache/**`, `tmp/**`.
pub fn sync_rule_for_agent(root_agent_id: &str) -> ProfileSyncRule;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileFileDigest {
    pub rel_path: String,
    pub sha256: [u8; 32],
    pub size: u64,
    pub mtime_unix_secs: i64,
    pub unix_mode: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProfileSyncMode {
    /// Дельта-синхра с Mac на сервер + обратный sync-back при обновлении OAuth-токена.
    BidirectionalSync,
    /// Профиль авторизуется и хранится только на сервере (исключает конфликт rotating refresh-токенов).
    RemoteOnly,
}
```

### Алгоритм синхронизации (`O(изменённых файлов)`)
1. Перед `SessionStart` (или по кнопке `Sync now`) `ProfileSyncClient` сканирует локальную папку `~/aera/profiles/<profile_id>` по `ProfileSyncRule` и считает SHA-256 файлов → `Vec<ProfileFileDigest>`.
2. Шлёт `RpcRequest::ProfileDiffManifest { profile_id, files }`.
3. `ProfileStore` на сервере сравнивает с `~/.aera/profiles/<profile_id>` и возвращает:
   - `missing_paths`: какие файлы отсутствуют или устарели на сервере.
   - `newer_on_remote`: какие файлы токенов новее на сервере (если агент обновлял OAuth refresh-токен в фоне).
4. Клиент аплоадит только `missing_paths` через `ProfileUploadBegin` + `StreamChunk`. Демон пишет атомарно: `.tmp` → `chmod 0600` → `rename`.
5. Если включён `BidirectionalSync` и сервер прислал `StreamEventTag::ProfileUpdated` (обновился токен во время работы агента) — клиент подтягивает обновлённый файл обратно на Mac (также атомарно, с проверкой `mtime`).
6. Переменные вроде `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` передаются в `SessionStart.env` прямо в память демона и **никогда не записываются на диск** и не попадают в argv.

---

## 7. Интеграция в существующий код `aera`

### 7.1. Новые типы таргета и бэкенда проекта (`src/project_backend.rs`)

```rust
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProjectTarget {
    Local(PathBuf),
    Remote {
        host_id: RemoteHostId,
        remote_path: String,
    },
}

impl ProjectTarget {
    /// Стабильный ключ для `agent_sessions.cwd` и `recent_projects` в SQLite:
    /// локально — `/Users/max/dev/app`, удалённо — `remote://<host_id>/srv/app`.
    pub fn storage_key(&self) -> String;
    pub fn display_name(&self, host_name: Option<&str>) -> String;
}

/// Zero-cost статический диспетчинг без `Box<dyn Future>` на каждый вызов.
#[derive(Clone)]
pub enum ProjectBackend {
    Local(LocalProjectBackend),
    Remote(Arc<RemoteProjectBackend>),
}

pub struct RemoteProjectBackend {
    pub host_id: RemoteHostId,
    pub remote_root: String,
    pub client: Arc<RemoteHostClient>,
}

impl ProjectBackend {
    pub async fn read_dirs_batch(&self, paths: &[String]) -> anyhow::Result<Vec<RemoteDirListing>>;
    pub async fn read_file_text(&self, path: &str) -> anyhow::Result<LoadedFile>;
    pub async fn write_file_text(&self, path: &str, content: &str, expected_hash: Option<[u8; 32]>) -> anyhow::Result<[u8; 32]>;
    pub async fn find_repo_root(&self) -> Option<String>;
    pub async fn load_repo_snapshot(&self, repo_root: &str, target: &ComparisonTarget) -> anyhow::Result<GitRepoSnapshot>;
    pub async fn load_branch_metadata(&self, repo_root: &str) -> anyhow::Result<GitBranchMetadata>;
    pub async fn read_commits(&self, repo_root: &str, skip: usize, limit: usize) -> anyhow::Result<(Vec<GitCommit>, bool)>;
    pub async fn start_watcher(&self, watch_root: &str) -> anyhow::Result<ProjectWatcherHandle>;
    pub fn turn_diff_backend(&self) -> Arc<dyn aera_agent_chat::TurnDiffBackend>;
}
```

### 7.2. Интеграция в `crates/aera-agent-chat`

Минимальные правки — `ChatView` и `acp_reducer` остаются практически нетронутыми:

1. В [`crates/aera-agent-chat/src/acp_client.rs`](../../crates/aera-agent-chat/src/acp_client.rs):
   - Выделить trait/callback транспорта или `enum AcpTransport`:
     ```rust
     pub enum AcpTransport {
         Local,
         Remote(Arc<dyn RemoteAcpConnector>),
     }

     pub trait RemoteAcpConnector: Send + Sync {
         fn spawn_remote_connection(
             &self,
             config: AcpLaunchConfig,
             cmd_rx: async_channel::Receiver<AcpCommand>,
             event_tx: async_channel::Sender<AcpEvent>,
         ) -> futures::future::BoxFuture<'static, ()>;
     }
     ```
   - Добавить в `AcpLaunchConfig`: `transport: AcpTransport`, `remote_cwd: Option<String>`, `attach_session_id: Option<(String, u64)>` (`(session_id, after_seq)`).
   - Добавить `AcpEvent::SeqUpdated(u64)` и `AcpEvent::Reconnecting { attempt: u8 }` для отображения статуса связи и сохранения `last_seq`.
2. В [`crates/aera-agent-chat/src/chat_view/acp.rs`](../../crates/aera-agent-chat/src/chat_view/acp.rs):
   - В `ui_task` (`event_rx.recv().await`) добавить батч-дренаж `while let Ok(ev) = event_rx.try_recv()` внутри одного `this.update(cx, ...)` — реплей сотен событий после реконнекта за **1 кадр GPUI**.
3. В [`crates/aera-agent-chat/src/acp_registry.rs`](../../crates/aera-agent-chat/src/acp_registry.rs):
   - Обобщить `current_platform_key()` → `platform_key_for(os, arch)` чтобы выбирать Linux-таргеты (`linux-x86_64`, `linux-aarch64`) для удалённой установки на сервере.
4. В [`crates/aera-agent-chat/src/agent_panel/store.rs`](../../crates/aera-agent-chat/src/agent_panel/store.rs):
   - В `AgentSession` добавить `remote_host_id: Option<String>` и `last_seq: u64`.
   - Поддержать отображение живых фоновых удалённых сессий в `show_all_projects_sessions` с бейджем хоста и индикатором `NeedsAttention`.

### 7.3. Миграция SQLite в `src/storage.rs`

В [`src/storage.rs`](../../src/storage.rs) добавить идемпотентные миграции:

```sql
CREATE TABLE IF NOT EXISTS remote_hosts (
    id                      TEXT PRIMARY KEY,
    name                    TEXT NOT NULL,
    ssh_target              TEXT NOT NULL,
    port                    INTEGER,
    identity_file           TEXT,
    extra_ssh_args_json     TEXT NOT NULL DEFAULT '[]',
    default_cwd             TEXT,
    auto_sync_profiles      INTEGER NOT NULL DEFAULT 1,
    upload_binary_over_ssh  INTEGER NOT NULL DEFAULT 0,
    last_connected_at       INTEGER
);

CREATE TABLE IF NOT EXISTS remote_projects (
    id              TEXT PRIMARY KEY,
    host_id         TEXT NOT NULL REFERENCES remote_hosts(id) ON DELETE CASCADE,
    remote_path     TEXT NOT NULL,
    last_opened_at  INTEGER NOT NULL,
    UNIQUE(host_id, remote_path)
);

-- Новые колонки в `agent_sessions` (через PRAGMA table_info, как уже сделано для data_type/data):
ALTER TABLE agent_sessions ADD COLUMN remote_host_id TEXT;
ALTER TABLE agent_sessions ADD COLUMN last_seq INTEGER NOT NULL DEFAULT 0;
```

### 7.4. Изменения в UI (`src/app/`)

1. **`ProjectPopover` ([`src/app/project_popover.rs`](../../src/app/project_popover.rs))**:
   - Вкладки/секции: **Local** | **Remote**.
   - Список сохранённых `RemoteHost` + кнопка **Import from `~/.ssh/config`** + форма добавления сервера.
   - У каждого хоста: статус (`Online • 18ms`, `Reconnecting…`, `Offline`), бейдж активных агентов (`2 running`, `1 needs approval`), список недавних удалённых папок и поле ввода пути на сервере (`+ Open Remote Folder`).
   - Кнопка управления профилями/агентами хоста (список установленных на сервере ACP-агентов, 1-click install из registry, `Sync profiles now`, выбор `BidirectionalSync` / `RemoteOnly`).
2. **Тулбар (`src/app/toolbar.rs`)**:
   - Когда открыт `ProjectTarget::Remote`, рядом с именем проекта показывается пилюля хоста (`prod-gpu` + цветной индикатор статуса связи + клик для реконнекта/деталей).
3. **`TerminalPanel` (`crates/aera-terminal`)**:
   - Поддержка кастомного `spawn_command` (`ssh -t -o ControlPath=... user@host 'cd <remote_cwd> && exec $SHELL -l'`), чтобы терминал сразу открывался в удалённой папке без повторного ввода пароля.

---

## 8. Сборка и доставка бинаря `aera-remote`

В `justfile` и `.github/workflows/ci.yml` добавить сборку кросс-таргетов демона:
- `x86_64-unknown-linux-musl`
- `aarch64-unknown-linux-musl`
- `aarch64-apple-darwin` (если удалённый сервер — другой Mac)

```sh
cargo build --release -p aera-remote \
  --no-default-features --features server \
  --bin aera-remote \
  --target x86_64-unknown-linux-musl
```

Локальная разработка: `just build-remote-local` собирает демон под хостовую машину для мгновенного тестирования по `localhost` и через SSH на локальный VM/Docker.

---

## 9. Поэтапный план внедрения

### Фаза 1 — Фундамент: протокол, демон и локальный E2E (без UI)
- [x] Создать `crates/aera-remote` с `protocol/` (`FrameCodec`, `RpcRequest`/`RpcResponse`, `StreamEventTag`, `RemoteCommand`).
- [x] Реализовать `server/`: `run`, `proxy` (3 Unix-сокета + exit code `90`), `exec`, `version`.
- [x] Реализовать `SessionSupervisor` + `SessionEventLog` (RingBuffer 2048 + indexed WAL) + `PendingPermissions`.
- [x] Реализовать `RemoteHostClient` (мукс, приоритетная очередь, `Ping`/`Pong`, реконнект + `idempotency_key` + авто-реплей `after_seq`).
- [x] Написать `crates/aera-remote/tests/localhost_e2e.rs`: старт демона через `CARGO_BIN_EXE_aera-remote`, запуск mock ACP-агента, принудительный обрыв `proxy`, работа агента в офлайне, `--reconnect`, проверка точного реплея `after_seq` и `PermissionReply` после возврата связи.

### Фаза 2 — SSH, бутстрап, профили и первый запуск удалённого агента в Aera
- [x] Реализовать `SshControlMaster`, `SshConfigParser` (`~/.ssh/config`), `DaemonBootstrap` (probe + download/upload + SHA-256).
- [x] Реализовать `ProfileSyncClient` + `ProfileStore` (allowlist/exclude, SHA-256 дельта, атомарный `0600`, sync-back OAuth).
- [x] Реализовать `RemoteAgentInstaller` (установка Linux-бинарей из ACP Registry по `platform_key_for`).
- [x] Добавить `AcpTransport::Remote` в `aera-agent-chat`, батч-дренаж событий в `ChatView::ui_task`, миграцию `src/storage.rs`.
- [x] Обновить `ProjectPopover` и тулбар: добавление серверов, открытие удалённого проекта, запуск и аттач удалённых ACP-агентов + удалённый `Terminal`.

### Фаза 3 — Удалённые `Files` и `Editor`
- [x] Ввести `ProjectTarget` и `ProjectBackend` (`Local` / `Remote`) в `src/project_backend.rs`.
- [x] Реализовать `RemoteFsService` (`FsReadDirsBatch`, chunked `FsReadFile`, atomic `FsWriteFile` с `expected_sha256`).
- [x] Перевести `src/app/files_panel.rs`, `src/app/editor.rs` и клики по файлам из `ChatView` на `ProjectBackend`.
- [x] Добавить обработку конфликта сохранения (`HashConflict`), если файл изменён агентом на сервере.

### Фаза 4 — Полный паритет: `Changes`, `History`, `TurnDiff`, `Watcher`, `GlobalSearch`
- [x] Реализовать `RemoteGitService` (`GitSnapshot`, `GitBranchMetadata`, `GitReadCommits`, `RemoteTurnDiffBackend`).
- [x] Реализовать `RemoteWatcher` (`notify` + дебаунс 120ms + `offline_fs_dirty` → один `GitStateChanged` при реконнекте).
- [x] Реализовать `ProjectSearch` с потоковой отдачей матчей и `CancelRequest`.
- [x] Добавить кросс-компиляцию `aera-remote` (`linux-x86_64-musl`, `linux-aarch64-musl`) в релизный workflow и `justfile`.

---

## 10. Критерии готовности и проверки

- Все команды CI проходят без предупреждений:
  ```sh
  cargo fmt --all -- --check
  RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets --locked
  RUSTFLAGS="-D warnings" cargo test --workspace --locked
  ```
- **Zero-alloc sanity**: в `FrameCodec` и `reader_task` нет переаллокации буферов при повторяющихся фреймах ≤ текущего capacity; `AcpRawNotification` не десериализуется и не пересериализуется внутри демона.
- **Тесты отказоустойчивости**:
  - Убийство `proxy` во время стриминга токенов → агент дописывает ответ → `--reconnect` доставляет ровно пропущенные `seq` без дублей.
  - Запрос `PermissionPrompt` при мёртвом `proxy` → остаётся в `pending_permissions` → аппрув после реконнекта продолжает выполнение тул-колла.
  - Повтор `SendPrompt` с тем же `idempotency_key` → дедуплицируется демоном.
  - Убийство демона `run` → `proxy --reconnect` возвращает код `90` → клиент корректно переходит в `ServerRestarted`.
  - Тесты никогда не трогают `~/aera/` и `~/.ssh/` — только `TempDir` и in-memory SQLite.
