# AGENTS.md

Guidance for coding agents working in the `aera` workspace.

## Overview

`aera` is a GPU-accelerated, panel-based workspace and AI coding shell built on [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui).

- **Edition / MSRV**: Rust `2024` edition, `rust-version = "1.98"` (see root `Cargo.toml`).
- **Platforms**: macOS, Windows & Linux (`macos` uses `objc2` / AppKit in `src/main.rs`; `windows` uses `build.rs` to embed `assets/AppIcon.ico`, version metadata, and an 8 MiB stack, plus native caption controls in `src/app/toolbar.rs`; `linux` uses Wayland/X11 + Vulkan via `gpui_linux` with client-side window decorations in `src/app/csd.rs`).
- **Pinned GPUI dependency**: `gpui` and `gpui_platform` are pinned to an exact `zed` git revision in `Cargo.toml`, and `Cargo.lock` is committed. Do not update the `gpui` revision or unlock dependencies unless explicitly requested.

## Workspace Layout

```text
.
├── Cargo.toml                     # Workspace root + `aera` binary crate
├── justfile                       # Dev, build, packaging, and Instruments profiling recipes
├── .github/workflows/ci.yml       # CI checks (fmt, clippy, test with RUSTFLAGS=-D warnings)
├── assets/                        # App icons (.icns/.png) and embedded SVG UI icons
├── src/                           # Root `aera` application crate
│   ├── main.rs                    # Window bootstrap, saved bounds, macOS dock icon
│   ├── app.rs                     # Root `AeraApp` view: toolbar, panels, dividers, popovers, keybindings
│   ├── workspace.rs               # Pure panel/divider state and resize rules
│   ├── layout.rs                  # Pure panel width math (no GPUI UI dependencies)
│   ├── panel.rs                   # `PanelView` and `PanelEvent`
│   ├── empty_panel.rs             # New panel content picker
│   ├── content.rs                 # `PanelContent` variants (`Changes`, `Files`, `History`, `Editor`, `Agent`, `Terminal`, `Settings`)
│   ├── files.rs                   # Lazy file tree & file loaders
│   ├── git.rs                     # Git status, worktrees, diffs, turn diffs, checkpoints
│   ├── global_search.rs           # Project-wide search & replace (`⌘⇧F`)
│   ├── history.rs                 # Topological git commit graph layout engine (pure Rust)
│   ├── history_view.rs            # History panel UI, commit details, context menus
│   ├── markdown_preview.rs        # Host integration for `aera-markdown-preview`
│   ├── settings.rs                # Settings model, YAML import/export, theme adapters
│   ├── settings_view.rs           # Settings panel UI & live theme switcher
│   ├── storage.rs                 # SQLite persistence (`~/aera/aera.db`)
│   ├── watcher.rs                 # Debounced filesystem & git watcher (`notify`)
│   ├── http_client.rs             # `gpui::HttpClient` implementation (`reqwest`)
│   ├── widgets.rs                 # Shared UI primitives (`ActionChip`, `IconButton`)
│   ├── icons.rs                   # Embedded SVG `Icon` enum
│   └── theme/                     # `Theme` struct and 30 built-in palettes
└── crates/
    ├── aera-agent-chat/           # Reusable GPUI agent chat, ACP client/mock/registry/profiles, turn diffs, checkpoints, image viewer
    ├── aera-file-icons/            # Embedded multi-color file/language SVG icons
    ├── aera-markdown-preview/     # CommonMark/GFM markdown preview, syntax highlighting, search & selection
    ├── aera-multibuffer/          # Virtualized multi-buffer & unified/split diff viewer with syntax, word-diff & search
    └── aera-terminal/             # Integrated terminal (MultiBuffer block mode + Interactive PTY mode via `portable-pty` & `vte`)
```

## Build, Lint, and Test Commands

CI runs with `RUSTFLAGS="-D warnings"`. Locally, pass `-D warnings` via `cargo clippy -- -D warnings` instead of setting `RUSTFLAGS` so `build`, `clippy`, and `test` share a single dependency cache in `target/`. Prefer workspace-wide `just test` (with optional test-name filters) over `cargo test -p <crate>` to avoid duplicating feature-unification hashes and incremental caches per sub-crate.

Always verify changes across the full workspace before finishing:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
just test
```

(`just test` uses `cargo nextest` when installed, or `cargo test --workspace --locked --lib --bins --tests` otherwise.)

Useful local commands:

```sh
just dev                                              # Fast incremental dev build (optimized deps, no debuginfo)
just profile                                          # Release build with line-tables-only for Instruments tracing
just clean-stale                                      # Prune stale target/ build hashes, incremental caches, and leaked .rcgu.o
cargo run --release                                   # Run the app
cargo run -p aera-agent-chat --example standalone     # Run standalone agent chat example
just package                                          # Build dist/Aera.app and dist/Aera-*.dmg
```

## Code & Lint Conventions

- **Unsafe code**:
  - Workspace crates (`crates/*`) set `unsafe_code = "forbid"`.
  - Root crate sets `unsafe_code = "deny"` (currently only `set_macos_dock_icon` in `src/main.rs` has `#[allow(unsafe_code)]` with an explicit `// SAFETY:` comment). Never introduce `unsafe` without strict necessity and a `// SAFETY:` invariant.
- **Compiler & Clippy lints** (enforced in `Cargo.toml` and CI `-D warnings`):
  - `unused_must_use = "deny"`
  - `missing_debug_implementations = "warn"` — derive or implement `Debug` on public types.
  - `clippy::all = "warn"` across all crates; `clippy::pedantic = "warn"` in `aera`, `aera-file-icons`, and `aera-markdown-preview`.
  - `unwrap_used = "warn"`, `dbg_macro = "warn"`, `todo = "warn"` — avoid `.unwrap()` in non-test code; handle errors cleanly with `?`, `let ... else`, or explicit fallback logic.
- **Keybinding & crate initialization**:
  - `aera_agent_chat::init(cx)`, `aera_multibuffer::init(cx)`, and `aera_markdown_preview::init(cx)` must be called during app startup (`app::init`). When adding keybindings or actions in a sub-crate, register them in that crate's `init`/`bind_keys`.
- **Architecture boundaries**:
  - Keep pure logic (layout math, workspace state transitions, graph layout, diff/markdown parsing) decoupled from GPUI rendering so it can be unit-tested without a window.
  - Panels do not mutate `Workspace` directly; `PanelView` emits `PanelEvent` and `AeraApp` handles the state transition.
  - Preserve preferred panel widths when windows shrink; layout squeezes dynamically without overwriting saved preferences.
  - Multiple `Agent` panels share a single `AgentSessionStore`.
- **Theming**:
  - Derive component colors from the active `Theme` (`chat_theme_from`, `multibuffer_theme_from`, `markdown_preview_theme_from`, `TerminalTheme`) rather than hardcoding palette hex values in views.
- **Tests**:
  - GPUI UI tests live in `crates/aera-agent-chat/src/ui_tests.rs` and `crates/aera-terminal/tests/` using `gpui::TestAppContext`.
  - Never read or mutate real user data under `~/aera/` (`~/aera/aera.db`, `~/aera/profiles/`) in unit/integration tests; use temporary directories or in-memory SQLite.
  - For float/scroll calculations, guard against `NaN`/non-finite values and inverted bounds (e.g., `clamp_finite_*`).
