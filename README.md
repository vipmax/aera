# aera

A GPU-accelerated, panel-based workspace and AI coding shell built on [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui).

Three resizable panels (`Left`, `Center`, `Right`) can each host any workspace module —
`Changes`, `Editor`, `Agent`, `Files`, `History`, `Terminal`, or `Settings` — with 30 built-in colour themes.

![aera workspace](https://i.imgur.com/QwqYUcr.png)

## Features

* **Resizable 3-panel workspace**: Toggle left, center, and right panels independently, drag dividers to resize, and preserve preferred panel widths across window resizes and restarts.
* **Projects, branches & worktrees**: Toolbar project switcher (`⌘O`, recent projects, path input, or folder drag-and-drop onto the window) and branch/worktree popover to compare against any local branch or create git worktrees.
* **Live Changes & Multi-Buffer Diff Viewer**: Debounced repository watcher (`notify`), searchable modified-files list (`Changes`), and a virtualized multi-buffer unified & split diff viewer (`Editor`, powered by `aera-multibuffer`) with syntax highlighting, intra-line word diff highlighting, scroll-anchored live updates, collapsible file headers, fold gaps, `⌘F` search, inline type-to-quote, and keyboard/mouse selection.
* **Project Files & Global Search**: Lazy, virtualized repository file tree (`Files`) with live file filtering and a project-wide search & replace view (`⌘⇧F`) powered by `aera-multibuffer`.
* **Git History Graph**: Topological commit graph (`History`) with multi-lane rails, commit details, and diff inspection.
* **Integrated Terminal (`aera-terminal`)**: Built-in PTY terminal (`Terminal`) supporting both MultiBuffer block mode (command/output blocks with shell completion) and Interactive PTY mode with ANSI/VT screen emulation, configurable shell/options, inline type-to-quote, selection, and search.
* **AI Agent Chat (`aera-agent-chat`)**:
  * [Agent Client Protocol (ACP)](https://agentclientprotocol.com/) client and online registry installer, plus a built-in mock agent.
  * Isolated account profiles under `~/aera/profiles/<id>` (`GEMINI_HOME`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `AERA_PROFILE_DIR`).
  * Shared `AgentSessionStore` so multiple `Agent` panels can run or view sessions side-by-side, with session search, history restore, and worktree targeting.
  * Streaming markdown, dynamic `ChatTheme` synced to the workspace palette, collapsible tool-call blocks with embedded multibuffer diffs, inline permission cards, model/config selectors, clickable file links, normalized image attachments, and avatar customization.
  * Per-turn **Edited Files** summary cards (`TurnDiffBackend` / `GitTurnDiffBackend`) with live updates while streaming, live-updating Read-Only diff review (with turn prompt context in the header), git-backed per-turn **Undo / Redo**, and user-turn workspace **checkpoints** (right-click a user message for **Restore Checkpoint** / **Undo Restore**).
  * **Message queue** while streaming (reorder, edit, draft stash, and auto-dispatch), **type-to-quote** inline replies synced across chat, `MultiBuffer`, and `Terminal`, `⌘F` chat search, and double-`Esc` turn cancellation.
* **Settings (`Settings`)**: Searchable settings panel with live theme switching across all 30 palettes, editor/terminal/workspace options, and YAML import/export.
* **SQLite persistence**: Panel layout, recent projects, app & agent settings, agent profiles, compressed chat sessions, and content-addressed image blobs are stored in `~/aera/aera.db`.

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
| `⌘⇧F` | Open global project search |
| `⌘,` | Open Settings |
| `⌘Q` | Quit |

Drag dividers between panels to resize them, or drop a directory onto the window to open it as the active project.

### Chat, Prompt Input & Diff Viewer

| Shortcut | Action |
| --- | --- |
| `Enter` | Submit prompt (or queue while streaming) |
| `Shift+Enter` / `Alt+Enter` | Insert newline in prompt |
| `⌘V` | Paste text or image attachment into prompt |
| `⌘F` / `⌘G` / `⌘⇧G` | Find / next / previous match (`ChatView` and `MultiBuffer`) |
| `Esc` | Clear selection / dismiss inline quote (press twice in `ChatView` to stop streaming) |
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
│   ├── git.rs            git status, worktrees, MultiBuffer diff parsing, turn diffs & checkpoints
│   ├── global_search.rs  project-wide search overlay and results view
│   ├── history.rs        topological Git commit graph layout engine
│   ├── history_view.rs   History panel UI, commit details, and context menu
│   ├── settings.rs       workspace/editor/terminal settings model and YAML import/export
│   ├── settings_view.rs  Settings panel UI and live theme picker
│   ├── watcher.rs        debounced filesystem & git state watcher
│   ├── storage.rs        SQLite persistence (~/aera/aera.db)
│   ├── widgets.rs        ActionChip, IconButton
│   ├── icons.rs          embedded SVG icons
│   └── theme/            Theme struct and 30 built-in palettes
└── crates/
    ├── aera-agent-chat/       reusable GPUI agent chat view, ACP client/registry/profiles, turn diffs, checkpoints, queue, search & quotes
    ├── aera-file-icons/       embedded multi-color file and language SVG icons
    ├── aera-markdown-preview/ CommonMark/GFM preview renderer with syntax highlighting, search & selection
    ├── aera-mermaid/          Mermaid diagram layout and GPUI canvas renderer
    ├── aera-multibuffer/      virtualized GPUI multi-buffer & unified/split diff viewer with syntax, word-diff & search
    ├── aera-syntax/           lightweight incremental syntax highlighter and token span cache
    ├── aera-terminal/         integrated GPUI terminal with block mode, interactive PTY mode, inline quotes & completion
    ├── aera-text/             shared UTF-8/word boundary, search matching, and clamp primitives
    └── aera-ui/               shared GPUI text input and overlay scrollbar primitives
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
