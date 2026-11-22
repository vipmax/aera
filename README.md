# aera

A GPU-accelerated, panel-based workspace shell built on [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui).

Three resizable panels (left, center, right) can each host one kind of content —
Changes, Files, History, Editor, Agent or Terminal. 30 built-in colour themes.

## Run

```sh
cargo run --release
```

Requires macOS and a Rust toolchain of at least the version in `Cargo.toml` (`rust-version`).

## Shortcuts

| Shortcut | Action |
| --- | --- |
| `⌘1` / `⌘2` / `⌘3` | Toggle the left / center / right panel |
| `⌘0` | Show all panels and reset their widths |
| `⌘Q` | Quit |

Drag the dividers between panels to resize them.

## Architecture

```
src/
├── main.rs         window setup only
├── app.rs          root view: toolbar, dividers, key bindings, menus
├── workspace.rs    panel state, content assignment, drag-to-resize rules
├── layout.rs       pure width maths (no UI dependencies)
├── panel.rs        PanelView component and PanelEvent
├── empty_panel.rs  the content picker (responsive card grid / list)
├── content.rs      PanelContent: titles, icons, accent colours
├── widgets.rs      ActionChip, IconButton
├── icons.rs        embedded SVG icons
└── theme/          Theme struct and the built-in palettes
```

The design keeps behaviour out of the rendering code:

* `layout.rs` and `workspace.rs` are plain Rust with no GPUI types in their
  logic, so the resizing rules are covered by fast unit tests.
* Panels never mutate state directly. They emit a `PanelEvent`, and the root view
  applies it to the `Workspace`.
* A panel's *preferred* width is never overwritten by a small window; the layout
  squeezes it on the fly and it springs back when the window grows.

## Development

```sh
cargo test                                          # unit tests
cargo clippy --all-targets -- -D warnings           # lints (pedantic is enabled in Cargo.toml)
cargo fmt --check                                   # formatting
```

`gpui` is pinned to an exact `zed` revision in `Cargo.toml` and `Cargo.lock` is
committed, so builds are reproducible. Update the revision deliberately.
