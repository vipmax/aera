#[allow(clippy::wildcard_imports)]
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingCategory {
    Appearance,
    Editor,
    Terminal,
    History,
    Agent,
    Workspace,
    Updates,
    Shortcuts,
}

impl SettingCategory {
    pub const ALL: [Self; 8] = [
        Self::Appearance,
        Self::Editor,
        Self::Terminal,
        Self::History,
        Self::Agent,
        Self::Workspace,
        Self::Updates,
        Self::Shortcuts,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Editor => "Editor & Diff",
            Self::Terminal => "Terminal",
            Self::History => "History",
            Self::Agent => "Agent Chat",
            Self::Workspace => "Workspace",
            Self::Updates => "Updates",
            Self::Shortcuts => "Keyboard Shortcuts",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingId {
    Theme,
    UiZoom,
    UiFontSize,
    UiFontWeight,
    UiIconSize,
    EditorFontSize,
    EditorLineHeight,
    EditorFontWeight,
    TerminalFontSize,
    TerminalFontWeight,
    TerminalDefaultMode,
    TerminalShell,
    HistoryShowGraph,
    AgentChatFontSize,
    AgentChatFontWeight,
    AgentAvatarSize,
    AgentChatTextWidth,
    AgentChatToolWidth,
    AgentChatSmoothScroll,
    AgentSystemPrompt,
    AgentRoles,
    AgentDockBounce,
    RestoreLastProject,
    RememberWindowBounds,
    YamlConfig,
    AppUpdates,
    KeyboardShortcuts,
}

#[derive(Clone, Copy, Debug)]
pub struct SettingDescriptor {
    pub id: SettingId,
    pub category: SettingCategory,
    pub title: &'static str,
    pub description: &'static str,
    pub keywords: &'static [&'static str],
}

pub const SETTINGS_CATALOG: &[SettingDescriptor] = &[
    SettingDescriptor {
        id: SettingId::Theme,
        category: SettingCategory::Appearance,
        title: "Color Theme",
        description: "Choose one of 30 built-in dark and light palettes for workspace, editor, and terminal",
        keywords: &[
            "color",
            "palette",
            "skin",
            "vesper",
            "dark",
            "light",
            "appearance",
        ],
    },
    SettingDescriptor {
        id: SettingId::UiZoom,
        category: SettingCategory::Appearance,
        title: "Interface Zoom",
        description: "Global zoom level for workspace UI, chat, editor, markdown preview, and terminal (⌘+ / ⌘- / ⌘0)",
        keywords: &[
            "zoom",
            "scale",
            "magnify",
            "size",
            "ui",
            "interface",
            "percent",
            "cmd-+",
            "cmd-=",
            "cmd--",
            "cmd-0",
        ],
    },
    SettingDescriptor {
        id: SettingId::UiFontSize,
        category: SettingCategory::Appearance,
        title: "Interface Font Size",
        description: "Base font size in pixels for workspace chrome, sidebars, tabs, and popovers",
        keywords: &[
            "ui",
            "interface",
            "font",
            "size",
            "px",
            "text",
            "typography",
            "chrome",
            "scale",
        ],
    },
    SettingDescriptor {
        id: SettingId::UiFontWeight,
        category: SettingCategory::Appearance,
        title: "Interface Font Weight",
        description: "Default font weight for workspace chrome, panels, lists, and menus",
        keywords: &[
            "ui",
            "interface",
            "font",
            "weight",
            "bold",
            "light",
            "regular",
            "medium",
            "semibold",
            "thickness",
            "typography",
        ],
    },
    SettingDescriptor {
        id: SettingId::UiIconSize,
        category: SettingCategory::Appearance,
        title: "Icon Size",
        description: "Base size in pixels for workspace, toolbar, file, and panel icons",
        keywords: &[
            "icon",
            "icons",
            "size",
            "px",
            "ui",
            "interface",
            "svg",
            "glyph",
            "scale",
            "appearance",
        ],
    },
    SettingDescriptor {
        id: SettingId::EditorFontSize,
        category: SettingCategory::Editor,
        title: "Editor Font Size",
        description: "Font size in pixels for the multi-buffer diff viewer, file viewer, and global search",
        keywords: &[
            "font",
            "size",
            "px",
            "text",
            "diff",
            "multibuffer",
            "zoom",
            "typography",
        ],
    },
    SettingDescriptor {
        id: SettingId::EditorLineHeight,
        category: SettingCategory::Editor,
        title: "Editor Line Height",
        description: "Vertical row height in pixels for lines in the multi-buffer editor",
        keywords: &["line", "height", "spacing", "row", "diff", "multibuffer"],
    },
    SettingDescriptor {
        id: SettingId::EditorFontWeight,
        category: SettingCategory::Editor,
        title: "Editor Font Weight",
        description: "Font weight for source code and diffs in the multi-buffer editor",
        keywords: &[
            "editor",
            "code",
            "diff",
            "font",
            "weight",
            "light",
            "regular",
            "medium",
            "semibold",
            "bold",
            "thickness",
            "typography",
        ],
    },
    SettingDescriptor {
        id: SettingId::TerminalFontSize,
        category: SettingCategory::Terminal,
        title: "Terminal Font Size",
        description: "Font size in pixels for Block and Interactive PTY terminal sessions",
        keywords: &[
            "terminal",
            "font",
            "size",
            "px",
            "pty",
            "console",
            "typography",
        ],
    },
    SettingDescriptor {
        id: SettingId::TerminalFontWeight,
        category: SettingCategory::Terminal,
        title: "Terminal Font Weight",
        description: "Font weight for terminal output and command input in Block and PTY modes",
        keywords: &[
            "terminal",
            "font",
            "weight",
            "light",
            "regular",
            "medium",
            "semibold",
            "bold",
            "thickness",
            "pty",
            "console",
            "typography",
        ],
    },
    SettingDescriptor {
        id: SettingId::TerminalDefaultMode,
        category: SettingCategory::Terminal,
        title: "Default Terminal Mode",
        description: "Choose whether new terminal tabs start in Block mode or Interactive PTY mode",
        keywords: &[
            "terminal",
            "block",
            "multibuffer",
            "interactive",
            "pty",
            "mode",
            "tab",
        ],
    },
    SettingDescriptor {
        id: SettingId::TerminalShell,
        category: SettingCategory::Terminal,
        title: "Interactive Shell Path",
        description: "Custom shell executable for new Interactive PTY tabs (leave empty to use $SHELL)",
        keywords: &[
            "shell",
            "zsh",
            "bash",
            "fish",
            "nu",
            "pty",
            "executable",
            "path",
            "env",
        ],
    },
    SettingDescriptor {
        id: SettingId::HistoryShowGraph,
        category: SettingCategory::History,
        title: "Show Commit Graph",
        description: "Display multi-lane branch and merge topology rails in the History panel",
        keywords: &[
            "history", "git", "graph", "rails", "branch", "commits", "topology",
        ],
    },
    SettingDescriptor {
        id: SettingId::AgentChatFontSize,
        category: SettingCategory::Agent,
        title: "Chat Font Size",
        description: "Base font size in pixels for messages, code blocks, tools, and input in Agent Chat",
        keywords: &[
            "agent",
            "chat",
            "font",
            "size",
            "px",
            "text",
            "message",
            "typography",
        ],
    },
    SettingDescriptor {
        id: SettingId::AgentChatFontWeight,
        category: SettingCategory::Agent,
        title: "Chat Font Weight",
        description: "Font weight for conversation text, code blocks, and composer input in Agent Chat",
        keywords: &[
            "agent",
            "chat",
            "font",
            "weight",
            "light",
            "regular",
            "medium",
            "semibold",
            "bold",
            "thickness",
            "typography",
        ],
    },
    SettingDescriptor {
        id: SettingId::AgentAvatarSize,
        category: SettingCategory::Agent,
        title: "Chat Avatar Size",
        description: "Avatar diameter in pixels inside Agent Chat conversations (synced with chat popover)",
        keywords: &["agent", "chat", "avatar", "size", "px", "icon", "profile"],
    },
    SettingDescriptor {
        id: SettingId::AgentChatTextWidth,
        category: SettingCategory::Agent,
        title: "Chat Message Width",
        description: "Maximum width in pixels for prose messages, quotes, and composer (or Full)",
        keywords: &[
            "agent", "chat", "text", "message", "width", "max", "column", "prose", "composer",
            "full", "px",
        ],
    },
    SettingDescriptor {
        id: SettingId::AgentChatToolWidth,
        category: SettingCategory::Agent,
        title: "Tool Call Width",
        description: "Maximum width in pixels for tool calls, code blocks, thoughts, and edited files (or Full)",
        keywords: &[
            "agent", "chat", "tool", "call", "code", "diff", "edited", "width", "max", "full", "px",
        ],
    },
    SettingDescriptor {
        id: SettingId::AgentChatSmoothScroll,
        category: SettingCategory::Agent,
        title: "Agent Chat Smooth 120 FPS Scroll",
        description: "Pace trackpad and wheel scroll deltas smoothly across 120Hz frames in Agent Chat conversations",
        keywords: &[
            "agent",
            "chat",
            "smooth",
            "120",
            "120hz",
            "120fps",
            "fps",
            "scroll",
            "trackpad",
            "momentum",
            "animation",
        ],
    },
    SettingDescriptor {
        id: SettingId::AgentSystemPrompt,
        category: SettingCategory::Agent,
        title: "Custom System Prompt",
        description: "Global instructions sent to new ACP agent sessions via systemPrompt (or first-turn instructions if unsupported)",
        keywords: &[
            "agent",
            "system",
            "prompt",
            "instructions",
            "rules",
            "acp",
            "append",
            "override",
        ],
    },
    SettingDescriptor {
        id: SettingId::AgentRoles,
        category: SettingCategory::Agent,
        title: "Agent Roles",
        description: "Reusable role presets with custom system instructions (Append or Override)",
        keywords: &[
            "agent",
            "role",
            "roles",
            "preset",
            "persona",
            "reviewer",
            "profiler",
            "valgrind",
            "architect",
            "debugger",
            "system",
            "prompt",
        ],
    },
    SettingDescriptor {
        id: SettingId::AgentDockBounce,
        category: SettingCategory::Agent,
        title: "Dock Bounce on Agent Turn",
        description: "Bounce the macOS Dock icon when an agent finishes, fails, or requests permission while aera is in the background",
        keywords: &[
            "agent",
            "dock",
            "bounce",
            "icon",
            "macos",
            "attention",
            "notification",
            "turn",
            "finish",
            "permission",
        ],
    },
    SettingDescriptor {
        id: SettingId::RestoreLastProject,
        category: SettingCategory::Workspace,
        title: "Restore Last Project on Startup",
        description: "Automatically reopen the last active repository or folder when launching aera",
        keywords: &[
            "startup", "launch", "project", "recent", "restore", "reopen", "folder",
        ],
    },
    SettingDescriptor {
        id: SettingId::RememberWindowBounds,
        category: SettingCategory::Workspace,
        title: "Remember Window Bounds",
        description: "Save and restore window position and dimensions across restarts",
        keywords: &[
            "window", "size", "position", "bounds", "geometry", "startup", "restart",
        ],
    },
    SettingDescriptor {
        id: SettingId::YamlConfig,
        category: SettingCategory::Workspace,
        title: "YAML Configuration",
        description: "Export current settings to a YAML file or import preferences from YAML",
        keywords: &[
            "yaml", "yml", "export", "import", "backup", "restore", "config", "file",
        ],
    },
    SettingDescriptor {
        id: SettingId::AppUpdates,
        category: SettingCategory::Updates,
        title: "Application Updates",
        description: "Check GitHub Releases for newer builds and install verified macOS updates",
        keywords: &[
            "update", "updates", "upgrade", "version", "release", "check", "install", "download",
            "github", "restart",
        ],
    },
    SettingDescriptor {
        id: SettingId::KeyboardShortcuts,
        category: SettingCategory::Shortcuts,
        title: "Keyboard Shortcuts",
        description: "Built-in global shortcuts for panels, project switcher, search, and settings",
        keywords: &[
            "shortcut",
            "hotkey",
            "keybinding",
            "cmd",
            "key",
            "panel",
            "search",
        ],
    },
];

#[derive(Clone, Copy, Debug)]
pub struct ShortcutEntry {
    pub keys: &'static str,
    pub label: &'static str,
    pub keywords: &'static [&'static str],
}

pub const SHORTCUTS: &[ShortcutEntry] = &[
    ShortcutEntry {
        keys: if cfg!(target_os = "macos") {
            "⌘1 / ⌘2 / ⌘3"
        } else {
            "Ctrl+1 / Ctrl+2 / Ctrl+3"
        },
        label: "Toggle Left / Center / Right panel",
        keywords: &[
            "cmd-1", "cmd-2", "cmd-3", "ctrl-1", "ctrl-2", "ctrl-3", "panel", "toggle", "left",
            "center", "right",
        ],
    },
    ShortcutEntry {
        keys: if cfg!(target_os = "macos") {
            "⌘+ / ⌘- / ⌘0"
        } else {
            "Ctrl++ / Ctrl+- / Ctrl+0"
        },
        label: "Zoom in / Zoom out / Reset zoom",
        keywords: &[
            "cmd-+", "cmd-=", "cmd--", "cmd-0", "ctrl-+", "ctrl-=", "ctrl--", "ctrl-0", "zoom",
            "scale", "magnify", "reset",
        ],
    },
    ShortcutEntry {
        keys: if cfg!(target_os = "macos") {
            "⌥⌘0"
        } else {
            "Ctrl+Alt+0"
        },
        label: "Show all panels & reset widths",
        keywords: &["cmd-alt-0", "ctrl-alt-0", "reset", "panels", "show"],
    },
    ShortcutEntry {
        keys: aera_ui::shortcut_label!("O"),
        label: "Open project switcher",
        keywords: &["cmd-o", "ctrl-o", "open", "project", "folder"],
    },
    ShortcutEntry {
        keys: aera_ui::shortcut_label!("E"),
        label: "Toggle Markdown Preview",
        keywords: &["cmd-e", "ctrl-e", "markdown", "preview", "source", "md"],
    },
    ShortcutEntry {
        keys: aera_ui::shortcut_label!("S"),
        label: "Save modified files",
        keywords: &["cmd-s", "ctrl-s", "save", "write", "disk", "file"],
    },
    ShortcutEntry {
        keys: if cfg!(target_os = "macos") {
            "⌘Z / ⇧⌘Z"
        } else {
            "Ctrl+Z / Ctrl+Y"
        },
        label: "Undo / Redo in editor",
        keywords: &[
            "cmd-z", "ctrl-z", "ctrl-y", "undo", "redo", "edit", "history",
        ],
    },
    ShortcutEntry {
        keys: aera_ui::shortcut_label!(shift + "L"),
        label: "Toggle editor read-only lock",
        keywords: &["cmd-shift-l", "ctrl-shift-l", "lock", "readonly", "edit"],
    },
    ShortcutEntry {
        keys: aera_ui::shortcut_label!(shift + "F"),
        label: "Global search across project",
        keywords: &["cmd-shift-f", "ctrl-shift-f", "search", "find", "global"],
    },
    ShortcutEntry {
        keys: aera_ui::shortcut_label!(","),
        label: "Toggle Settings panel",
        keywords: &["cmd-,", "ctrl-,", "settings", "preferences", "config"],
    },
    ShortcutEntry {
        keys: aera_ui::shortcut_label!("Q"),
        label: "Quit aera",
        keywords: &["cmd-q", "ctrl-q", "quit", "exit"],
    },
];

fn tokenize(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect()
}

fn theme_matches_tokens(theme: &Theme, tokens: &[String]) -> bool {
    let kind = if theme.is_dark { "dark" } else { "light" };
    let id_lower = theme.id.to_lowercase();
    let name_lower = theme.name.to_lowercase();
    tokens.iter().all(|tok| {
        id_lower.contains(tok)
            || name_lower.contains(tok)
            || kind.contains(tok)
            || "theme".contains(tok)
            || "color".contains(tok)
            || "palette".contains(tok)
    })
}

fn descriptor_haystack(desc: &SettingDescriptor) -> String {
    let mut out = String::new();
    out.push_str(&desc.category.label().to_lowercase());
    out.push(' ');
    out.push_str(&desc.title.to_lowercase());
    out.push(' ');
    out.push_str(&desc.description.to_lowercase());
    for kw in desc.keywords {
        out.push(' ');
        out.push_str(&kw.to_lowercase());
    }
    if desc.id == SettingId::KeyboardShortcuts {
        for sc in SHORTCUTS {
            out.push(' ');
            out.push_str(&sc.keys.to_lowercase());
            out.push(' ');
            out.push_str(&sc.label.to_lowercase());
            for kw in sc.keywords {
                out.push(' ');
                out.push_str(&kw.to_lowercase());
            }
        }
    }
    out
}

/// Filters settings descriptors by multi-term case-insensitive substring query.
pub fn filter_settings(query: &str) -> Vec<&'static SettingDescriptor> {
    let tokens = tokenize(query);
    if tokens.is_empty() {
        return SETTINGS_CATALOG.iter().collect();
    }

    SETTINGS_CATALOG
        .iter()
        .filter(|desc| {
            let haystack = descriptor_haystack(desc);
            if tokens.iter().all(|tok| haystack.contains(tok)) {
                return true;
            }
            if desc.id == SettingId::Theme {
                return Theme::ALL.iter().any(|t| theme_matches_tokens(t, &tokens));
            }
            false
        })
        .collect()
}

/// Filters built-in themes when the query targets theme names or dark/light kinds.
/// Falls back to all themes if the query only matches general theme setting words.
pub fn filter_themes(query: &str) -> Vec<&'static Theme> {
    let tokens = tokenize(query);
    if tokens.is_empty() {
        return Theme::ALL.iter().collect();
    }
    let filtered: Vec<&'static Theme> = Theme::ALL
        .iter()
        .filter(|t| {
            let kind = if t.is_dark { "dark" } else { "light" };
            let id_lower = t.id.to_lowercase();
            let name_lower = t.name.to_lowercase();
            tokens.iter().all(|tok| {
                id_lower.contains(tok) || name_lower.contains(tok) || kind == tok.as_str()
            })
        })
        .collect();
    if filtered.is_empty() {
        Theme::ALL.iter().collect()
    } else {
        filtered
    }
}

/// Filters shortcut entries by query; returns all entries if none match specifically.
pub fn filter_shortcuts(query: &str) -> Vec<&'static ShortcutEntry> {
    let tokens = tokenize(query);
    if tokens.is_empty() {
        return SHORTCUTS.iter().collect();
    }
    let filtered: Vec<&'static ShortcutEntry> = SHORTCUTS
        .iter()
        .filter(|sc| {
            let mut text = format!("{} {}", sc.keys.to_lowercase(), sc.label.to_lowercase());
            for kw in sc.keywords {
                text.push(' ');
                text.push_str(&kw.to_lowercase());
            }
            tokens.iter().all(|tok| text.contains(tok))
        })
        .collect();
    if filtered.is_empty() {
        SHORTCUTS.iter().collect()
    } else {
        filtered
    }
}
