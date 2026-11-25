# aera

A GPU-accelerated, panel-based workspace and AI coding shell built on [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui).

Three resizable panels (`Left`, `Center`, `Right`) can each host any workspace module —
`Changes`, `Editor`, `Agent`, `Files`, `History`, or `Terminal` — with 30 built-in colour themes.

## Features

* **Resizable 3-panel workspace**: Toggle left, center, and right panels independently, drag dividers to resize, and preserve preferred panel widths across window resizes and restarts.
* **Projects, branches & worktrees**: Toolbar project switcher (`⌘O`, recent projects, path input, or folder drag-and-drop onto the window) and branch/worktree popover to compare against any local branch or create git worktrees.
* **Live Changes & Multi-Buffer Diff Viewer**: Debounced repository watcher (`notify`), searchable modified-files list (`Changes`), and a virtualized multi-buffer unified diff viewer (`Editor`, powered by `aera-multibuffer`) with syntax highlighting, intra-line word diff highlighting, collapsible file headers, fold gaps, and keyboard/mouse selection.
* **Project Files & Global Search**: Lazy, virtualized repository file tree (`Files`) with live file filtering and a project-wide search & replace view powered by `aera-multibuffer`.
* **Git History Graph**: Topological commit graph (`History`) with multi-lane rails, commit details, and diff inspection.
* **Integrated Terminal (`aera-terminal`)**: Built-in PTY terminal (`Terminal`) supporting both MultiBuffer block mode (command/output blocks with shell completion) and Interactive PTY mode with ANSI/VT screen emulation, selection, and search.
* **AI Agent Chat (`aera-agent-chat`)**:
  * [Agent Client Protocol (ACP)](https://agentclientprotocol.com/) client and online registry installer, plus a built-in mock agent.
  * Isolated account profiles under `~/aera/profiles/<id>` (`GEMINI_HOME`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `AERA_PROFILE_DIR`).
  * Shared `AgentSessionStore` so multiple `Agent` panels can run or view sessions side-by-side, with session search, history restore, and worktree targeting.
  * Streaming markdown, collapsible tool-call blocks with embedded multibuffer diffs, permission prompts, model/config selectors, clickable file links, normalized image paste/attachments, avatar customization, and double-`Esc` turn cancellation.
* **SQLite persistence**: Panel layout, recent projects, agent profiles/settings, compressed chat sessions, and content-addressed image blobs are stored in `~/aera/aera.db`.

## Run

```sh
cargo run --release
```

Standalone chat view example:

```sh
cargo run -p aera-agent-chat --example standalone
```

Requires macOS and a Rust toolchain matching `rust-version` in `Cargo.toml`.

## Shortcuts

### Workspace

| Shortcut | Action |
| --- | --- |
| `⌘1` / `⌘2` / `⌘3` | Toggle the left / center / right panel |
| `⌘0` | Show all panels and reset their widths |
| `⌘O` | Open project switcher |
| `⌘Q` | Quit |

Drag dividers between panels to resize them, or drop a directory onto the window to open it as the active project.

### Chat, Prompt Input & Diff Viewer

| Shortcut | Action |
| --- | --- |
| `Enter` | Submit prompt |
| `Shift+Enter` / `Alt+Enter` | Insert newline in prompt |
| `⌘V` | Paste text or image attachment into prompt |
| `Esc` | Clear selection (press twice in `ChatView` to stop streaming) |
| `⌘C` / `⌘A` | Copy / select all (`MultiBuffer` and `PromptInput`; `⌘C` in `ChatView`) |

## Architecture

```
.
├── src/
│   ├── main.rs           window setup only
│   ├── app.rs            root view: toolbar, popovers, panels, dividers, key bindings, menus
│   ├── workspace.rs      panel state, content assignment, drag-to-resize rules
│   ├── layout.rs         pure width maths (no UI dependencies)
│   ├── panel.rs          PanelView component and PanelEvent
│   ├── empty_panel.rs    the content picker (responsive card grid / list)
│   ├── content.rs        PanelContent: titles, icons, accent colours
│   ├── files.rs          lazy file tree state and directory/file loaders
│   ├── git.rs            git status, branch/worktree operations, diff parsing into MultiBuffer
│   ├── global_search.rs  project-wide search overlay and results view
│   ├── history.rs        topological Git commit graph layout engine
│   ├── history_view.rs   History panel UI, commit details, and context menu
│   ├── watcher.rs        debounced filesystem & git state watcher
│   ├── storage.rs        SQLite persistence (~/aera/aera.db)
│   ├── widgets.rs        ActionChip, IconButton
│   ├── icons.rs          embedded SVG icons
│   └── theme/            Theme struct and 30 built-in palettes
└── crates/
    ├── aera-agent-chat/  reusable GPUI agent chat view, ACP client/registry/profiles, markdown & input
    ├── aera-multibuffer/ virtualized GPUI multi-buffer & unified diff viewer with syntax & word-diff highlighting
    └── aera-terminal/    integrated GPUI terminal with block mode, interactive PTY mode, and completion
```

The design keeps behaviour out of the rendering code:

* `layout.rs` and `workspace.rs` are plain Rust with no GPUI types in their
  logic, so the resizing rules are covered by fast unit tests.
* Panels never mutate state directly. They emit a `PanelEvent`, and the root view
  applies it to the `Workspace`.
* A panel's *preferred* width is never overwritten by a small window; the layout
  squeezes it on the fly and it springs back when the window grows.
* A single `AgentSessionStore` is shared across panels so active and saved
  sessions stay in sync across side-by-side views.

## Development

```sh
cargo test --workspace                                # unit tests
cargo clippy --workspace --all-targets -- -D warnings # lints (pedantic is enabled in Cargo.toml)
cargo fmt --all -- --check                            # formatting
```

`gpui` is pinned to an exact `zed` revision in `Cargo.toml` and `Cargo.lock` is
committed, so builds are reproducible. Update the revision deliberately.
