# Aera

Fast and beautiful agentic era app for humans.

[![CI](https://github.com/vipmax/aera/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/vipmax/aera/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/vipmax/aera)](https://github.com/vipmax/aera/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/vipmax/aera/total)](https://github.com/vipmax/aera/releases)
![Platform](https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey)
![Rust](https://img.shields.io/badge/rust-1.98%2B-orange?logo=rust)
[![GPUI](https://img.shields.io/badge/UI-GPUI-blue)](https://github.com/zed-industries/gpui)
[![ACP](https://img.shields.io/badge/protocol-ACP-8A2BE2)](https://agentclientprotocol.com/)

Built in Rust with [GPUI](https://github.com/zed-industries/gpui) for working with AI agents, files, diffs, and terminals — locally or remotely.

![Aera workspace](https://gist.githubusercontent.com/vipmax/df832e695381da7a1acdb14bab13d1ea/raw/aera-workspace.png)

## Features

* **Simple, human-first agent chat**: Clean, distraction-free chat with a minimal input, streaming Markdown, Mermaid diagrams, inline images, custom avatars, collapsible tool calls, and clickable file links.
* **Any [ACP](https://agentclientprotocol.com/) agent, zero setup**: Install agents from the built-in registry or connect your own CLI, run multiple sessions side by side, follow subagents, and keep separate roles or account profiles.
* **Stay in flow**: Queue follow-up prompts while an agent is responding, paste screenshots, keep unsent drafts across restarts, answer permissions and interactive prompts inline, and quote text from anywhere in the app.
* **Safe to experiment**: Review live diffs for every turn, undo or redo changes via Git, or roll the workspace back to any earlier message with checkpoints.
* **Just 3 panels**: Put only what you need on screen — `Projects`, `Agent`, `Editor`, `Files`, `Changes`, `History`, `Terminal`, or `Settings` — and hide the rest.
* **Fast files, editing & Markdown**: Inline file editing and unified/split diffs in a virtualized multi-buffer, powered by lazy file loading so even large repos stay instant — plus Markdown + Mermaid preview, image viewer, and project-wide search.
* **Git & terminal built in**: Live changes, branches & worktrees, visual commit history, and an integrated terminal (command blocks or full PTY).
* **Same simplicity over SSH**: Pick a host from `~/.ssh/config` and work remotely with the same files, diffs, terminals, and persistent agent sessions.
* **Native & ready out of the box**: Fast GPU-accelerated app for macOS, Windows, and Linux with 30 dark and light themes, UI zoom, local SQLite storage, and automatic updates.

## Installation

Download prebuilt binaries from [GitHub Releases](https://github.com/vipmax/aera/releases/latest):

* **macOS**: [Apple Silicon (`.dmg`)](https://github.com/vipmax/aera/releases/download/v0.0.14/Aera-0.0.14-macos-arm64.dmg) · [Intel (`.dmg`)](https://github.com/vipmax/aera/releases/download/v0.0.14/Aera-0.0.14-macos-x86_64.dmg)
  * *Note*: Builds are currently ad-hoc signed. If Gatekeeper blocks first launch, move `Aera.app` to `/Applications` and run `xattr -cr /Applications/Aera.app`.
* **Windows (`x86_64`)**: [Windows (`.zip`)](https://github.com/vipmax/aera/releases/download/v0.0.14/Aera-0.0.14-windows-x86_64.zip) — extract `aera.exe` and run it.
* **Linux (`x86_64`, Wayland / X11 + Vulkan)**:
  * Debian / Ubuntu: [`.deb` package](https://github.com/vipmax/aera/releases/download/v0.0.14/Aera-0.0.14-linux-x86_64.deb) (`sudo apt install ./Aera-0.0.14-linux-x86_64.deb`)
  * Other distros: [`.tar.gz` archive](https://github.com/vipmax/aera/releases/download/v0.0.14/Aera-0.0.14-linux-x86_64.tar.gz) (includes `aera`, `.desktop` entry, and icon).

## Shortcuts

| macOS | Windows / Linux | Action |
| --- | --- | --- |
| `⌘1` / `⌘2` / `⌘3` | `Ctrl+1` / `Ctrl+2` / `Ctrl+3` | Toggle the left / center / right panel |
| `⌘⌥0` | `Ctrl+Alt+0` | Show all panels and reset their widths |
| `⌘=` / `⌘-` / `⌘0` | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom UI in / out / reset zoom |
| `⌘O` | `Ctrl+O` | Open project switcher (Local & Remote) |
| `⌘⇧F` | `Ctrl+Shift+F` | Global project search & replace |
| `⌘,` | `Ctrl+,` | Open Settings |
| `⌘Q` | `Ctrl+Q` | Quit |
| `⌘N` / `⌘⇧N` | `Ctrl+N` / `Ctrl+Shift+N` | Next / previous agent session |
| `Enter` / `Shift+Enter` | `Enter` / `Shift+Enter` | Submit (or queue while streaming) / insert newline in prompt |
| `⌘V` / `⌘⇧V` | `Ctrl+V` / `Ctrl+Shift+V` | Paste text or image attachment / paste plain text in prompt |
| `⌘E` | `Ctrl+E` | Toggle Markdown preview |
| `⌘S` | `Ctrl+S` | Save modified files |
| `⌘⇧L` | `Ctrl+Shift+L` | Toggle editing lock |
| `⌘F` / `⌘G` / `⌘⇧G` | `Ctrl+F` / `F3` / `Shift+F3` | Find / next / previous match |
| `⌘Z` / `⌘⇧Z` | `Ctrl+Z` / `Ctrl+Y` | Undo / Redo |
| `Esc` | `Esc` | Clear selection, close search, or dismiss quote (press twice in chat to stop streaming) |

Drag dividers between panels to resize them, or drop a directory onto the window to open it as the active project.

## Architecture

```text
.
├── src/                       desktop app shell (panels, toolbar, Git, files, search, settings, SQLite storage, updater, themes)
└── crates/
    ├── aera-agent-chat/       ACP client/registry/profiles, subagents, elicitations, roles, turn diffs, checkpoints & chat UI
    ├── aera-file-icons/       embedded multi-color file and language SVG icons
    ├── aera-markdown-preview/ CommonMark/GFM preview renderer with syntax highlighting, Mermaid, image cache & selection
    ├── aera-mermaid/          Mermaid diagram layout, SVG post-processing & GPUI raster caching
    ├── aera-multibuffer/      virtualized multi-buffer editor & unified/split diff viewer with syntax, word-diff & search
    ├── aera-remote/           SSH transport, wire protocol, profile sync & headless remote daemon (`aera-remote`)
    ├── aera-syntax/           lightweight line-oriented syntax tokenizer and language detection
    ├── aera-terminal/         integrated terminal with block mode, interactive PTY mode, inline quotes & completion
    ├── aera-text/             pure-Rust UTF-8/word boundary, search matching, clamping & base64 primitives
    └── aera-ui/               shared GPUI text input, keybinding helpers, overlay scrollbars & vector painters
```

Design principles:

* **Pure logic decoupled from UI**: Panel layout maths, workspace state transitions, Git commit graph layout, text primitives, and diff/markdown parsers have no GPUI rendering dependencies, enabling fast headless unit tests.
* **Unidirectional panel updates**: Panels never mutate `Workspace` directly; `PanelView` emits `PanelEvent`, and `AeraApp` applies the state transition.
* **Non-destructive responsive layout**: A panel's preferred width is preserved when a window shrinks; the layout squeezes dynamically and restores preferred widths when space returns.
* **Shared session state**: A single `AgentSessionStore` backs all `Agent` panels and the `Projects` panel so local, remote, and subagent sessions stay synchronized across views.

## Building & Development

Requires a Rust toolchain matching `rust-version` in `Cargo.toml` (Rust `1.98+`, 2024 edition).

On **Linux (Debian / Ubuntu)**, install the system libraries first:

```sh
sudo apt-get install -y pkg-config libfontconfig1-dev libfreetype-dev \
  libwayland-dev libx11-xcb-dev libxcb1-dev libxkbcommon-dev \
  libxkbcommon-x11-dev libvulkan1
```

Build and run:

```sh
cargo run --release                               # Build and run the app
just dev                                          # Fast incremental dev build + macOS Aera.app launch
cargo run -p aera-agent-chat --example standalone # Standalone agent chat example
just build-remote-local                           # Local aera-remote daemon binary
```

Checks & tests (or run `just check` for all of them):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo check -p aera-remote --no-default-features --features server --bin aera-remote --locked
just test # uses cargo-nextest when available, or cargo test --workspace --locked
```

Other [`just`](https://github.com/casey/just) recipes:

```sh
just profile       # Release build with line-tables-only for Instruments tracing
just package       # Package macOS Aera.app, .dmg, and .tar.gz into dist/
just build-remote  # Cross-compile and package aera-remote for Linux musl
just clean-stale   # Prune stale target/ build hashes and incremental caches
```

`gpui` and `gpui_platform` are pinned to an exact `zed-industries/gpui` revision in `Cargo.toml` and `Cargo.lock` is committed so builds remain reproducible.
