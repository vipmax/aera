#[allow(clippy::wildcard_imports)]
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingCategory {
    Appearance,
    Editor,
    Terminal,
    History,
    Agent,
    Projects,
    Workspace,
    Updates,
    Shortcuts,
}

impl SettingCategory {
    pub const ALL: [Self; 9] = [
        Self::Appearance,
        Self::Editor,
        Self::Terminal,
        Self::History,
        Self::Agent,
        Self::Projects,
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
            Self::Projects => "Projects Panel",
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
    ProjectsPreset,
    ProjectsIndicatorStyle,
    ProjectsAuraStyle,
    ProjectsAuraTransition,
    ProjectsAuraFps,
    ProjectsIdleIndicator,
    ProjectsAvatarSize,
    ProjectsAvatarPosition,
    ProjectsFolderIconStyle,
    ProjectsFolderIconPosition,
    ProjectsShowProjectPath,
    ProjectsShowProjectCount,
    ProjectsRowLines,
    ProjectsRowPadding,
    ProjectsRowGap,
    ProjectsFontSize,
    ProjectsShowStatusText,
    ProjectsShowWorkingLabel,
    ProjectsShowTime,
    ProjectsShowTurnDiff,
    ProjectsSortActiveFirst,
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
        id: SettingId::ProjectsPreset,
        category: SettingCategory::Projects,
        title: "Layout Preset",
        description: "Quickly apply a preset: Default (spinner, 2 rows), Minimal (aura, 1 row, quiet), or Pro (avatar + aura, 3 rows, active pinned on top)",
        keywords: &[
            "project", "projects", "panel", "preset", "presets", "default", "minimal", "pro",
            "profile", "layout", "aura", "compact",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsIndicatorStyle,
        category: SettingCategory::Projects,
        title: "Agent Status Indicator",
        description: "Choose how working and finished agents appear in the Projects panel (dot, spinner, compact aura orb, or avatar with aura)",
        keywords: &[
            "project",
            "projects",
            "panel",
            "agent",
            "status",
            "indicator",
            "dot",
            "spinner",
            "avatar",
            "aura",
            "working",
            "done",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsAuraStyle,
        category: SettingCategory::Projects,
        title: "Aura Animation",
        description: "Choose the visual style for the compact Aura indicator (Plasma, Pulse, Swirl, or Nebula)",
        keywords: &[
            "project",
            "projects",
            "panel",
            "aura",
            "animation",
            "style",
            "plasma",
            "pulse",
            "swirl",
            "nebula",
            "orb",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsAuraTransition,
        category: SettingCategory::Projects,
        title: "Aura Effect",
        description: "Choose the appear/disappear transition for the Aura indicator (Dust disperse, Fade, Pop, or Ring shockwave)",
        keywords: &[
            "project",
            "projects",
            "panel",
            "aura",
            "effect",
            "transition",
            "appear",
            "disappear",
            "disperse",
            "dust",
            "fade",
            "pop",
            "ring",
            "shockwave",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsAuraFps,
        category: SettingCategory::Projects,
        title: "Aura FPS",
        description: "Choose the animation frame rate for the compact Aura indicator (15, 30, 60, or native unlimited)",
        keywords: &[
            "project",
            "projects",
            "panel",
            "aura",
            "fps",
            "rate",
            "hz",
            "15",
            "30",
            "60",
            "unlim",
            "unlimited",
            "battery",
            "performance",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsIdleIndicator,
        category: SettingCategory::Projects,
        title: "Idle Session Indicator",
        description: "Display style for live agent sessions that are idle and already viewed",
        keywords: &[
            "project", "projects", "panel", "idle", "live", "read", "dot", "hidden", "muted",
            "green", "minimal",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsAvatarSize,
        category: SettingCategory::Projects,
        title: "Indicator Size",
        description: "Diameter in pixels for status indicators (dot, spinner, aura, and avatar) in the Projects panel",
        keywords: &[
            "project",
            "projects",
            "panel",
            "indicator",
            "dot",
            "spinner",
            "avatar",
            "aura",
            "size",
            "px",
            "icon",
            "scale",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsAvatarPosition,
        category: SettingCategory::Projects,
        title: "Indicator Position",
        description: "Place the status indicator (dot, spinner, aura, or avatar) on the left or right edge of each row in the Projects panel",
        keywords: &[
            "project",
            "projects",
            "panel",
            "indicator",
            "dot",
            "spinner",
            "aura",
            "avatar",
            "position",
            "side",
            "left",
            "right",
            "layout",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsFolderIconStyle,
        category: SettingCategory::Projects,
        title: "Project Folder Icon",
        description: "Choose whether project headers show a folder icon, expand/collapse chevron, or no icon",
        keywords: &[
            "project", "projects", "panel", "folder", "chevron", "arrow", "icon", "hidden",
            "expand", "collapse", "header",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsFolderIconPosition,
        category: SettingCategory::Projects,
        title: "Folder Icon Position",
        description: "Place the project folder or chevron icon on the left or right edge of each project header",
        keywords: &[
            "project", "projects", "panel", "folder", "chevron", "icon", "position", "side",
            "left", "right", "header",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsShowProjectPath,
        category: SettingCategory::Projects,
        title: "Show Project Path",
        description: "Show the folder path subtitle below each project name (turn off for compact single-row project headers)",
        keywords: &[
            "project", "projects", "panel", "path", "folder", "subtitle", "compact", "single",
            "row", "minimal", "header",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsShowProjectCount,
        category: SettingCategory::Projects,
        title: "Show Project Count",
        description: "Show the number of projects next to the PROJECTS panel header title",
        keywords: &[
            "project", "projects", "panel", "count", "number", "badge", "header", "minimal",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsRowLines,
        category: SettingCategory::Projects,
        title: "Rows per Agent Item",
        description: "Choose how many text lines each session displays (1 compact row, 2 standard rows, or 3 detailed rows)",
        keywords: &[
            "project", "projects", "panel", "rows", "lines", "compact", "dense", "minimal",
            "single", "double", "triple", "height", "layout",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsRowPadding,
        category: SettingCategory::Projects,
        title: "Session Row Padding",
        description: "Vertical padding in pixels inside each agent session row in the Projects panel (controls row height)",
        keywords: &[
            "project", "projects", "panel", "row", "session", "height", "padding", "vertical",
            "compact", "dense", "px",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsRowGap,
        category: SettingCategory::Projects,
        title: "Session Row Gap",
        description: "Vertical spacing in pixels between agent session rows in the Projects panel",
        keywords: &[
            "project", "projects", "panel", "row", "session", "gap", "spacing", "distance",
            "between", "margin", "px",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsFontSize,
        category: SettingCategory::Projects,
        title: "Font Size",
        description: "Base font size in pixels for project and session labels in the Projects panel",
        keywords: &[
            "project", "projects", "panel", "font", "size", "text", "scale", "px",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsShowStatusText,
        category: SettingCategory::Projects,
        title: "Show Status Text in Subtitle",
        description: "Show concise state labels like Working, Done, Waiting, or Failed with elapsed time in agent rows",
        keywords: &[
            "project", "projects", "panel", "status", "text", "subtitle", "working", "done",
            "failed", "elapsed",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsShowWorkingLabel,
        category: SettingCategory::Projects,
        title: "Show Status Labels",
        description: "Show \"Working\", \"Done\", \"Failed\", and \"Waiting\" labels next to elapsed time (turn off to display only time like \"now\" or \"4m\")",
        keywords: &[
            "project", "projects", "panel", "working", "done", "failed", "waiting", "status",
            "label", "labels", "text", "elapsed", "time", "now", "minimal",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsShowTime,
        category: SettingCategory::Projects,
        title: "Show Time",
        description: "Show elapsed and relative timestamps like \"now\", \"2m\", or \"5m ago\" in Projects panel rows",
        keywords: &[
            "project",
            "projects",
            "panel",
            "time",
            "timestamp",
            "elapsed",
            "now",
            "ago",
            "date",
            "clock",
            "minimal",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsShowTurnDiff,
        category: SettingCategory::Projects,
        title: "Show Turn Diff Stats",
        description: "Show compact +added -deleted counts on running sessions whose most recent turn edited files",
        keywords: &[
            "project", "projects", "panel", "diff", "stats", "added", "deleted", "changes",
            "edits", "turn", "finished", "unread",
        ],
    },
    SettingDescriptor {
        id: SettingId::ProjectsSortActiveFirst,
        category: SettingCategory::Projects,
        title: "Pin Active Agents to Top",
        description: "Sort agents waiting for approval, working, or with unread finished turns above idle and saved sessions within each project",
        keywords: &[
            "project", "projects", "panel", "sort", "order", "active", "working", "unread",
            "finished", "top",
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
