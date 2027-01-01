use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::f32::consts::TAU;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use aera_agent_chat::{
    AURA_BREATHE_DURATION_MS, AgentTurnOutcome, AuraFps, AuraStyle, AuraTransition,
    RemoteActiveSessionInfo, RemoteSessionLiveStatus, SUBAGENT_ROBOT_SVG, SavedAgentSession,
    SubagentSummary, SubagentWorkState, clean_saved_session_title, clean_saved_session_title_str,
    format_relative_time_at, next_synced_pulse_delta, render_agent_aura, render_agent_aura_ember,
    render_agent_aura_orb_styled, render_agent_avatar,
};
use gpui::{BorderStyle, Bounds, Corners, Edges, SharedString, point, quad, size, svg};

use super::project_popover::UnifiedRecentProject;
use super::*;
use crate::history::now_unix_seconds;
use crate::project_backend::expand_remote_tilde;
use crate::remote_acp::{encode_remote_storage_key, parse_remote_storage_key};
use crate::settings::{
    DEFAULT_PROJECTS_AVATAR_SIZE, DEFAULT_PROJECTS_FONT_SIZE, DEFAULT_PROJECTS_ROW_GAP,
    DEFAULT_PROJECTS_ROW_PADDING, MAX_PROJECTS_AVATAR_SIZE, MAX_PROJECTS_FONT_SIZE,
    MAX_PROJECTS_ROW_GAP, MAX_PROJECTS_ROW_PADDING, MIN_PROJECTS_AVATAR_SIZE,
    MIN_PROJECTS_FONT_SIZE, MIN_PROJECTS_ROW_GAP, MIN_PROJECTS_ROW_PADDING,
    PROJECTS_AVATAR_SIZE_STEP, PROJECTS_FONT_SIZE_STEP, PROJECTS_ROW_GAP_STEP,
    PROJECTS_ROW_PADDING_STEP, ProjectsAvatarPosition, ProjectsFolderIconStyle,
    ProjectsIdleIndicator, ProjectsIndicatorStyle, ProjectsPanelPreset, ProjectsRowLines,
};
use crate::widgets::IconTooltip;

pub(crate) const INITIAL_SAVED_SESSIONS_PER_PROJECT: usize = 5;
pub(crate) const SAVED_SESSIONS_PAGE_SIZE: usize = 5;
const PROJECTS_SETTINGS_POPUP_ITEM_COUNT: usize = 21;
const PROJECTS_SETTINGS_POPUP_WIDTH: f32 = 290.0;
const PROJECTS_SETTINGS_POPUP_MAX_BODY_H: f32 = 604.0;
const STATUS_INDICATOR_SIZE: f32 = 14.0;
const STATUS_RIPPLE_DURATION_MS: u64 = 1800;

fn cached_home_dir() -> Option<&'static str> {
    static HOME: OnceLock<Option<String>> = OnceLock::new();
    HOME.get_or_init(aera_ui::home_dir_string).as_deref()
}

#[derive(Clone, Debug)]
pub(crate) enum ProjectContextMenuTarget {
    Project {
        key: String,
    },
    Session {
        target: ProjectAgentTarget,
        current_title: SharedString,
        pin_key: SharedString,
        is_pinned: bool,
        in_pinned: bool,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct ProjectSessionContextMenu {
    pub(crate) project_kind: Arc<ProjectNodeKind>,
    pub(crate) target: ProjectContextMenuTarget,
    pub(crate) position: gpui::Point<gpui::Pixels>,
}

#[derive(Clone, Debug)]
pub(crate) struct ProjectsSettingsPopup {
    pub(crate) panel: PanelId,
    pub(crate) position: gpui::Point<gpui::Pixels>,
}

#[derive(Clone, Debug)]
struct DraggedProject {
    key: SharedString,
    name: SharedString,
    subtitle: SharedString,
    show_subtitle: bool,
    index: usize,
    row_width: f32,
    icon: Option<(Icon, f32)>,
    icon_on_right: bool,
    font_size: f32,
    sub_font_size: f32,
    badge_font_size: f32,
    single_line_h: f32,
    remote_status_color: Option<gpui::Rgba>,
    remote_host_name: Option<SharedString>,
}

struct DraggedProjectPreview {
    project: DraggedProject,
    theme: &'static Theme,
}

impl gpui::Render for DraggedProjectPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme;
        let project = &self.project;
        let (left_icon, right_icon) = if project.icon_on_right {
            (None, project.icon)
        } else {
            (project.icon, None)
        };
        let render_icon_slot = |(icon, icon_size): (Icon, f32)| {
            div()
                .w(aera_ui::rem_px(22.0))
                .h(aera_ui::rem_px(18.0))
                .rounded(px(4.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(crate::icons::render_icon(
                    icon,
                    icon_size,
                    theme.gutter_foreground,
                ))
        };

        div()
            .w(px(project.row_width))
            .when(left_icon.is_some(), |el| el.pl(px(0.0)).pr(px(6.0)))
            .when(left_icon.is_none(), |el| el.px(px(6.0)))
            .py(px(if project.show_subtitle { 5.0 } else { 4.0 }))
            .rounded(px(6.0))
            .bg(theme.card_bg())
            .border_1()
            .border_color(theme.accent.alpha(0.55))
            .shadow_md()
            .opacity(0.96)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when_some(left_icon, |row, ic| row.child(render_icon_slot(ic)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_size(aera_ui::rem_px(project.font_size))
                                            .when(!project.show_subtitle, |el| {
                                                el.line_height(aera_ui::rem_px(
                                                    project.single_line_h,
                                                ))
                                            })
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .overflow_hidden()
                                            .text_overflow(gpui::TextOverflow::Truncate(
                                                SharedString::new_static("…"),
                                            ))
                                            .whitespace_nowrap()
                                            .child(project.name.clone()),
                                    )
                                    .when_some(project.remote_status_color, |el, dot_color| {
                                        el.child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .flex_shrink_0()
                                                .rounded_full()
                                                .bg(dot_color),
                                        )
                                    })
                                    .when_some(
                                        project.remote_host_name.clone(),
                                        |el, host_name| {
                                            el.child(
                                                div()
                                                    .px(px(4.0))
                                                    .rounded(px(3.0))
                                                    .bg(theme.accent.alpha(0.14))
                                                    .text_size(aera_ui::rem_px(
                                                        project.badge_font_size,
                                                    ))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(theme.accent)
                                                    .flex_shrink_0()
                                                    .child("SSH"),
                                            )
                                            .when(
                                                !host_name.is_empty(),
                                                |el| {
                                                    el.child(
                                                        div()
                                                            .px(px(4.0))
                                                            .rounded(px(3.0))
                                                            .bg(theme.accent.alpha(0.14))
                                                            .text_size(aera_ui::rem_px(
                                                                project.badge_font_size,
                                                            ))
                                                            .font_weight(gpui::FontWeight::MEDIUM)
                                                            .text_color(theme.accent)
                                                            .flex_shrink_0()
                                                            .child(host_name),
                                                    )
                                                },
                                            )
                                        },
                                    ),
                            )
                            .when(project.show_subtitle, |col| {
                                col.child(
                                    div()
                                        .text_size(aera_ui::rem_px(project.sub_font_size))
                                        .text_color(theme.gutter_foreground)
                                        .overflow_hidden()
                                        .text_overflow(gpui::TextOverflow::Truncate(
                                            SharedString::new_static("…"),
                                        ))
                                        .whitespace_nowrap()
                                        .child(project.subtitle.clone()),
                                )
                            }),
                    ),
            )
            .when_some(right_icon, |row, ic| row.child(render_icon_slot(ic)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectSessionRenameTarget {
    Running(usize),
    Persistent(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectsTreeCacheKey {
    search_open: bool,
    search_revision: u64,
    agent_store_revision: u64,
    saved_cache_revision: u64,
    ui_revision: u64,
    state_fingerprint: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectsTreeRow {
    PinnedHeader,
    PinnedAgent {
        pinned_ix: usize,
        is_first_in_section: bool,
    },
    PinnedSubagent {
        pinned_ix: usize,
        sub_ix: usize,
    },
    PinnedDivider,
    ProjectHeader {
        group_ix: usize,
        is_first_section: bool,
    },
    ProjectEmptyHint {
        group_ix: usize,
    },
    ProjectAgent {
        group_ix: usize,
        agent_ix: usize,
        is_first_in_group: bool,
    },
    ProjectSubagent {
        group_ix: usize,
        agent_ix: usize,
        sub_ix: usize,
    },
    ProjectFooter {
        group_ix: usize,
    },
}

struct ProjectsTreeRenderContext {
    panel_id: PanelId,
    is_query_empty: bool,
    search_query_lower: Option<String>,
    active_agent_views: [Option<(usize, Option<String>)>; 3],
    suppress_hover: bool,
    scroll_width: f32,
    now: i64,
}

pub(crate) struct ProjectsTreeCache {
    pub(crate) key: ProjectsTreeCacheKey,
    pub(crate) total_projects: usize,
    pub(crate) pinned: Vec<PinnedAgentEntry>,
    pub(crate) groups: Vec<ProjectTreeGroup>,
    pub(crate) rows: Vec<ProjectsTreeRow>,
    pub(crate) row_keys: Vec<u64>,
    pub(crate) layout_fingerprint: u64,
    pub(crate) subtitle_minute_bucket: i64,
}

pub(crate) struct ProjectsPanelState {
    pub(crate) search_open: bool,
    pub(crate) search_input: Entity<TextInput>,
    pub(crate) collapsed_projects: HashSet<String>,
    pub(crate) expanded_subagent_parents: HashSet<String>,
    pub(crate) auto_expanded_subagent_parents: HashSet<String>,
    pub(crate) pinned_sessions: Vec<String>,
    pub(crate) project_order: Vec<String>,
    pub(crate) pinned_collapsed: bool,
    pub(crate) saved_limits: HashMap<String, usize>,
    pub(crate) saved_sessions_cache: Vec<SavedAgentSession>,
    pub(crate) saved_sessions_loaded: bool,
    pub(crate) saved_sessions_refresh_in_flight: bool,
    pub(crate) saved_sessions_refresh_queued: bool,
    pub(crate) agent_store_revision: u64,
    pub(crate) last_observed_saved_revision: u64,
    pub(crate) saved_cache_revision: u64,
    pub(crate) ui_revision: u64,
    pub(crate) tree_cache: Option<ProjectsTreeCache>,
    pub(crate) context_menu: Option<ProjectSessionContextMenu>,
    pub(crate) settings_popup: Option<ProjectsSettingsPopup>,
    pub(crate) settings_popup_list: gpui::ListState,
    pub(crate) renaming_target: Option<ProjectSessionRenameTarget>,
    pub(crate) renaming_in_pinned: bool,
    pub(crate) rename_input: Entity<TextInput>,
    pub(crate) rename_focus_sub: Option<gpui::Subscription>,
    pub(crate) tree_list_states: [gpui::ListState; 3],
    pub(crate) suppress_hover_on_scroll: bool,
    pub(crate) hovered_agent_row: Option<(bool, usize)>,
}

impl ProjectsPanelState {
    pub(crate) fn new(
        search_input: Entity<TextInput>,
        rename_input: Entity<TextInput>,
        pinned_sessions: Vec<String>,
        project_order: Vec<String>,
    ) -> Self {
        let mut deduped = Vec::with_capacity(pinned_sessions.len());
        for id in pinned_sessions {
            let trimmed = id.trim();
            if !trimmed.is_empty() && !deduped.iter().any(|existing: &String| existing == trimmed) {
                deduped.push(trimmed.to_string());
            }
        }
        let mut deduped_order = Vec::with_capacity(project_order.len());
        for key in project_order {
            let trimmed = key.trim();
            if !trimmed.is_empty()
                && !deduped_order
                    .iter()
                    .any(|existing: &String| existing == trimmed)
            {
                deduped_order.push(trimmed.to_string());
            }
        }
        Self {
            search_open: false,
            search_input,
            collapsed_projects: HashSet::new(),
            expanded_subagent_parents: HashSet::new(),
            auto_expanded_subagent_parents: HashSet::new(),
            pinned_sessions: deduped,
            project_order: deduped_order,
            pinned_collapsed: false,
            saved_limits: HashMap::new(),
            saved_sessions_cache: Vec::new(),
            saved_sessions_loaded: false,
            saved_sessions_refresh_in_flight: false,
            saved_sessions_refresh_queued: false,
            agent_store_revision: 0,
            last_observed_saved_revision: 0,
            saved_cache_revision: 0,
            ui_revision: 0,
            tree_cache: None,
            context_menu: None,
            settings_popup: None,
            settings_popup_list: gpui::ListState::new(
                PROJECTS_SETTINGS_POPUP_ITEM_COUNT,
                gpui::ListAlignment::Top,
                px(24.0),
            ),
            renaming_target: None,
            renaming_in_pinned: false,
            rename_input,
            rename_focus_sub: None,
            tree_list_states: std::array::from_fn(|_| {
                gpui::ListState::new(0, gpui::ListAlignment::Top, px(240.0))
            }),
            suppress_hover_on_scroll: false,
            hovered_agent_row: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProjectAgentStatus {
    NeedsApproval,
    Connecting,
    Reconnecting(u8),
    Streaming,
    FinishedUnread,
    Live,
    Error,
    Saved,
}

impl ProjectAgentStatus {
    const fn is_live(self) -> bool {
        !matches!(self, Self::Saved | Self::Error)
    }

    const fn has_aura(self) -> bool {
        matches!(self, Self::NeedsApproval | Self::Streaming)
    }

    const fn sort_rank(self) -> u8 {
        match self {
            Self::NeedsApproval => 0,
            Self::Reconnecting(_) => 1,
            Self::Connecting => 2,
            Self::Streaming => 3,
            Self::Error => 4,
            Self::FinishedUnread => 5,
            Self::Live => 6,
            Self::Saved => 7,
        }
    }

    const fn rollup_priority(self) -> Option<u8> {
        match self {
            Self::NeedsApproval => Some(0),
            Self::Streaming => Some(1),
            Self::Error => Some(2),
            Self::FinishedUnread => Some(3),
            Self::Reconnecting(_) => Some(4),
            Self::Connecting => Some(5),
            Self::Live | Self::Saved => None,
        }
    }

    const fn badge_label(self) -> Option<&'static str> {
        match self {
            Self::NeedsApproval => Some("Needs approval"),
            Self::Connecting
            | Self::Reconnecting(_)
            | Self::Streaming
            | Self::FinishedUnread
            | Self::Live
            | Self::Error
            | Self::Saved => None,
        }
    }

    const fn status_tooltip(self) -> Option<&'static str> {
        match self {
            Self::NeedsApproval => Some("Needs approval"),
            Self::Connecting => Some("Connecting…"),
            Self::Reconnecting(_) => Some("Reconnecting…"),
            Self::Streaming => Some("Working…"),
            Self::FinishedUnread => Some("Finished turn"),
            Self::Live => Some("Live session"),
            Self::Error => Some("Error"),
            Self::Saved => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectAgentTarget {
    Running(usize),
    RemoteLive(Arc<RemoteActiveSessionInfo>),
    Saved(Arc<SavedAgentSession>),
}

#[derive(Clone, Debug)]
pub(crate) struct ProjectAgentItem {
    pub(crate) dedup_key: String,
    pub(crate) pin_key: SharedString,
    pub(crate) is_pinned: bool,
    pub(crate) agent_name: SharedString,
    pub(crate) profile: Option<SharedString>,
    pub(crate) role_name: Option<SharedString>,
    pub(crate) title: SharedString,
    pub(crate) status: ProjectAgentStatus,
    pub(crate) is_remote: bool,
    pub(crate) host_label: Option<SharedString>,
    pub(crate) worktree_branch: Option<SharedString>,
    pub(crate) last_turn_at: i64,
    pub(crate) streaming_started_at: Option<i64>,
    pub(crate) sort_at: i64,
    pub(crate) activity_seq: u64,
    pub(crate) subtitle_prefix: SharedString,
    pub(crate) subtitle: SharedString,
    pub(crate) target: ProjectAgentTarget,
    pub(crate) subagents: Vec<SubagentSummary>,
}

#[derive(Clone, Debug)]
pub(crate) struct PinnedAgentEntry {
    pub(crate) project_name: SharedString,
    pub(crate) project_kind: Arc<ProjectNodeKind>,
    pub(crate) item: ProjectAgentItem,
}

#[derive(Clone, Debug)]
pub(crate) struct AssembledProjectsTree {
    pub(crate) pinned: Vec<PinnedAgentEntry>,
    pub(crate) groups: Vec<ProjectTreeGroup>,
}

fn build_subtitle_prefix(
    agent_name: &str,
    profile: Option<&str>,
    worktree_branch: Option<&str>,
) -> SharedString {
    if profile.is_none() && worktree_branch.is_none() {
        return SharedString::from(agent_name.to_string());
    }
    let mut s = String::with_capacity(
        agent_name.len()
            + profile.map_or(0, |p| p.len() + 3)
            + worktree_branch.map_or(0, |b| b.len() + 5),
    );
    s.push_str(agent_name);
    if let Some(p) = profile {
        s.push_str(" (");
        s.push_str(p);
        s.push(')');
    }
    if let Some(b) = worktree_branch {
        s.push_str(" · ");
        s.push_str(b);
    }
    SharedString::from(s)
}

const ELAPSED_MINUTES: [&str; 60] = [
    "0m", "1m", "2m", "3m", "4m", "5m", "6m", "7m", "8m", "9m", "10m", "11m", "12m", "13m", "14m",
    "15m", "16m", "17m", "18m", "19m", "20m", "21m", "22m", "23m", "24m", "25m", "26m", "27m",
    "28m", "29m", "30m", "31m", "32m", "33m", "34m", "35m", "36m", "37m", "38m", "39m", "40m",
    "41m", "42m", "43m", "44m", "45m", "46m", "47m", "48m", "49m", "50m", "51m", "52m", "53m",
    "54m", "55m", "56m", "57m", "58m", "59m",
];
const ELAPSED_HOURS: [&str; 24] = [
    "0h", "1h", "2h", "3h", "4h", "5h", "6h", "7h", "8h", "9h", "10h", "11h", "12h", "13h", "14h",
    "15h", "16h", "17h", "18h", "19h", "20h", "21h", "22h", "23h",
];
const ELAPSED_DAYS: [&str; 31] = [
    "0d", "1d", "2d", "3d", "4d", "5d", "6d", "7d", "8d", "9d", "10d", "11d", "12d", "13d", "14d",
    "15d", "16d", "17d", "18d", "19d", "20d", "21d", "22d", "23d", "24d", "25d", "26d", "27d",
    "28d", "29d", "30d",
];

fn format_elapsed_compact(started_at: i64, now: i64) -> std::borrow::Cow<'static, str> {
    let elapsed = (now - started_at).max(0);
    if elapsed < 60 {
        std::borrow::Cow::Borrowed("now")
    } else if elapsed < 3600 {
        let m = elapsed / 60;
        if let Ok(idx) = usize::try_from(m)
            && let Some(&s) = ELAPSED_MINUTES.get(idx)
        {
            std::borrow::Cow::Borrowed(s)
        } else {
            std::borrow::Cow::Owned(format!("{m}m"))
        }
    } else if elapsed < 86_400 {
        let h = elapsed / 3600;
        if let Ok(idx) = usize::try_from(h)
            && let Some(&s) = ELAPSED_HOURS.get(idx)
        {
            std::borrow::Cow::Borrowed(s)
        } else {
            std::borrow::Cow::Owned(format!("{h}h"))
        }
    } else {
        let d = elapsed / 86_400;
        if let Ok(idx) = usize::try_from(d)
            && let Some(&s) = ELAPSED_DAYS.get(idx)
        {
            std::borrow::Cow::Borrowed(s)
        } else {
            std::borrow::Cow::Owned(format!("{d}d"))
        }
    }
}

fn format_elapsed_shared(started_at: i64, now: i64) -> SharedString {
    match format_elapsed_compact(started_at, now) {
        std::borrow::Cow::Borrowed(s) => SharedString::new_static(s),
        std::borrow::Cow::Owned(s) => SharedString::from(s),
    }
}

const fn static_state_label(status: ProjectAgentStatus) -> Option<&'static str> {
    match status {
        ProjectAgentStatus::Streaming => Some("Working"),
        ProjectAgentStatus::NeedsApproval => Some("Waiting"),
        ProjectAgentStatus::FinishedUnread => Some("Done"),
        ProjectAgentStatus::Error => Some("Failed"),
        ProjectAgentStatus::Connecting => Some("Connecting…"),
        ProjectAgentStatus::Reconnecting(_) => Some("Reconnecting…"),
        ProjectAgentStatus::Live | ProjectAgentStatus::Saved => None,
    }
}

fn format_agent_subtitle(prefix: &SharedString, last_turn_at: i64, now: i64) -> SharedString {
    if last_turn_at <= 0 {
        return prefix.clone();
    }
    let rel = format_relative_time_at(last_turn_at, now);
    let mut s = String::with_capacity(prefix.len() + 5 + rel.len());
    s.push_str(prefix.as_ref());
    s.push_str(" · ");
    s.push_str(rel.as_ref());
    SharedString::from(s)
}

fn format_state_with_time(
    label: &'static str,
    since: i64,
    now: i64,
    show_label: bool,
    show_time: bool,
) -> SharedString {
    if show_time && since > 0 {
        let elapsed = format_elapsed_compact(since, now);
        if show_label {
            SharedString::from(format!("{label} · {elapsed}"))
        } else {
            SharedString::from(elapsed.into_owned())
        }
    } else if show_label {
        SharedString::from(label)
    } else {
        SharedString::from("")
    }
}

#[allow(clippy::too_many_arguments)]
fn format_agent_status_subtitle(
    prefix: &SharedString,
    status: ProjectAgentStatus,
    last_turn_at: i64,
    streaming_started_at: Option<i64>,
    now: i64,
    show_status_text: bool,
    show_state_labels: bool,
    show_time: bool,
) -> SharedString {
    if !show_status_text {
        return if show_time {
            format_agent_subtitle(prefix, last_turn_at, now)
        } else {
            prefix.clone()
        };
    }
    match status {
        ProjectAgentStatus::Streaming => {
            let since = streaming_started_at
                .filter(|&t| t > 0)
                .unwrap_or(last_turn_at);
            format_state_with_time("Working", since, now, show_state_labels, show_time)
        }
        ProjectAgentStatus::NeedsApproval => {
            format_state_with_time("Waiting", last_turn_at, now, show_state_labels, show_time)
        }
        ProjectAgentStatus::Connecting => SharedString::from("Connecting…"),
        ProjectAgentStatus::Reconnecting(_) => SharedString::from("Reconnecting…"),
        ProjectAgentStatus::FinishedUnread => {
            format_state_with_time("Done", last_turn_at, now, show_state_labels, show_time)
        }
        ProjectAgentStatus::Error => {
            format_state_with_time("Failed", last_turn_at, now, show_state_labels, show_time)
        }
        ProjectAgentStatus::Live | ProjectAgentStatus::Saved => {
            if show_time {
                format_agent_subtitle(prefix, last_turn_at, now)
            } else {
                prefix.clone()
            }
        }
    }
}

fn refresh_tree_subtitles(
    pinned: &mut [PinnedAgentEntry],
    groups: &mut [ProjectTreeGroup],
    now: i64,
    show_status_text: bool,
    show_working_label: bool,
    show_time: bool,
) {
    for entry in pinned {
        entry.item.subtitle = format_agent_status_subtitle(
            &entry.item.subtitle_prefix,
            entry.item.status,
            entry.item.last_turn_at,
            entry.item.streaming_started_at,
            now,
            show_status_text,
            show_working_label,
            show_time,
        );
    }
    for group in groups {
        for item in &mut group.agents {
            item.subtitle = format_agent_status_subtitle(
                &item.subtitle_prefix,
                item.status,
                item.last_turn_at,
                item.streaming_started_at,
                now,
                show_status_text,
                show_working_label,
                show_time,
            );
        }
    }
}

impl ProjectAgentItem {
    fn matches_query(&self, query_lower: &str) -> bool {
        contains_icase(self.title.as_ref(), query_lower)
            || contains_icase(self.agent_name.as_ref(), query_lower)
            || self
                .profile
                .as_deref()
                .is_some_and(|p| contains_icase(p, query_lower))
            || self
                .role_name
                .as_deref()
                .is_some_and(|r| contains_icase(r, query_lower))
            || self
                .host_label
                .as_deref()
                .is_some_and(|h| contains_icase(h, query_lower))
            || self
                .worktree_branch
                .as_deref()
                .is_some_and(|b| contains_icase(b, query_lower))
            || self.subagents.iter().any(|sub| {
                contains_icase(&sub.title, query_lower)
                    || sub
                        .model_label
                        .as_deref()
                        .is_some_and(|m| contains_icase(m, query_lower))
                    || sub
                        .description
                        .as_deref()
                        .is_some_and(|d| contains_icase(d, query_lower))
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectNodeKind {
    Local {
        path: String,
    },
    Remote {
        host_id: String,
        host_name: String,
        remote_path: String,
        storage_key: String,
        is_connected: bool,
    },
}

impl ProjectNodeKind {
    fn is_remote(&self) -> bool {
        matches!(self, Self::Remote { .. })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ProjectTreeSeed {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) subtitle: String,
    pub(crate) is_current: bool,
    pub(crate) kind: ProjectNodeKind,
}

impl ProjectTreeSeed {
    fn matches_query(&self, query_lower: &str) -> bool {
        if query_lower.is_empty() {
            return true;
        }
        contains_icase(&self.name, query_lower)
            || contains_icase(&self.subtitle, query_lower)
            || match &self.kind {
                ProjectNodeKind::Local { path } => contains_icase(path, query_lower),
                ProjectNodeKind::Remote {
                    host_name,
                    remote_path,
                    ..
                } => {
                    contains_icase(host_name, query_lower)
                        || contains_icase(remote_path, query_lower)
                }
            }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct RunningSessionSeed {
    pub(crate) id: usize,
    pub(crate) persistent_id: Option<String>,
    pub(crate) model_session_id: String,
    pub(crate) project_key: String,
    pub(crate) worktree_branch: Option<String>,
    pub(crate) agent_name: String,
    pub(crate) profile: Option<String>,
    pub(crate) role_name: Option<String>,
    pub(crate) title: String,
    pub(crate) status: ProjectAgentStatus,
    pub(crate) is_remote: bool,
    pub(crate) host_label: Option<String>,
    pub(crate) last_turn_at: i64,
    pub(crate) streaming_started_at: Option<i64>,
    pub(crate) sort_at: i64,
    pub(crate) activity_seq: u64,
    pub(crate) subagents: Vec<SubagentSummary>,
}

#[derive(Clone, Debug)]
pub(crate) struct RemoteLiveSeed {
    pub(crate) info: RemoteActiveSessionInfo,
    pub(crate) project_key: String,
    pub(crate) agent_name: String,
    pub(crate) profile: Option<String>,
    pub(crate) role_name: Option<String>,
    pub(crate) title: String,
    pub(crate) status: ProjectAgentStatus,
    pub(crate) host_label: Option<String>,
    pub(crate) last_turn_at: i64,
    pub(crate) sort_at: i64,
    pub(crate) subagents: Vec<SubagentSummary>,
}

#[derive(Clone, Debug)]
pub(crate) struct SavedSessionSeed<'a> {
    pub(crate) saved: &'a SavedAgentSession,
    pub(crate) project_key: String,
    pub(crate) worktree_branch: Option<String>,
    pub(crate) host_label: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct ProjectTreeGroup {
    pub(crate) key: String,
    pub(crate) name: SharedString,
    pub(crate) subtitle: SharedString,
    pub(crate) is_current: bool,
    pub(crate) kind: Arc<ProjectNodeKind>,
    pub(crate) collapsed: bool,
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) rollup_status: Option<ProjectAgentStatus>,
    pub(crate) agents: Vec<ProjectAgentItem>,
    pub(crate) remaining_saved_count: usize,
}

fn contains_icase(haystack: &str, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && query_lower.is_ascii() {
        let q = query_lower.as_bytes();
        haystack
            .as_bytes()
            .windows(q.len())
            .any(|w| w.eq_ignore_ascii_case(q))
    } else {
        haystack.to_lowercase().contains(query_lower)
    }
}

fn cmp_icase(a: &str, b: &str) -> std::cmp::Ordering {
    if a.is_ascii() && b.is_ascii() {
        for (ab, bb) in a.bytes().zip(b.bytes()) {
            let ord = ab.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        a.len().cmp(&b.len())
    } else {
        a.to_lowercase().cmp(&b.to_lowercase())
    }
}

fn normalize_profile_str(profile: &str) -> Option<&str> {
    let trimmed = profile.trim();
    (!trimmed.is_empty() && trimmed != "Default").then_some(trimmed)
}

fn normalize_profile(profile: &str) -> Option<String> {
    normalize_profile_str(profile).map(str::to_string)
}

fn saved_seed_matches_query(entry: &SavedSessionSeed<'_>, query_lower: &str) -> bool {
    let saved = entry.saved;
    if contains_icase(&saved.agent_name, query_lower)
        || normalize_profile_str(&saved.profile).is_some_and(|p| contains_icase(p, query_lower))
        || saved
            .role_name
            .as_deref()
            .is_some_and(|r| contains_icase(r, query_lower))
        || entry
            .host_label
            .as_deref()
            .is_some_and(|h| contains_icase(h, query_lower))
        || entry
            .worktree_branch
            .as_deref()
            .is_some_and(|b| contains_icase(b, query_lower))
        || saved.subagents.iter().any(|sub| {
            contains_icase(&sub.title, query_lower)
                || sub
                    .model_label
                    .as_deref()
                    .is_some_and(|m| contains_icase(m, query_lower))
                || sub
                    .description
                    .as_deref()
                    .is_some_and(|d| contains_icase(d, query_lower))
        })
    {
        return true;
    }
    if let Some(clean_title) = clean_saved_session_title_str(&saved.title) {
        contains_icase(clean_title, query_lower)
    } else {
        let short_id: String = saved.id.chars().take(8).collect();
        let fallback = format!("{} · {short_id}", saved.agent_name);
        contains_icase(&fallback, query_lower)
    }
}

fn saved_seed_into_item(entry: &SavedSessionSeed<'_>, is_pinned: bool) -> ProjectAgentItem {
    let saved = entry.saved;
    let title: SharedString = clean_saved_session_title_str(&saved.title).map_or_else(
        || {
            let short_id: String = saved.id.chars().take(8).collect();
            SharedString::from(format!("{} · {short_id}", saved.agent_name))
        },
        |t| SharedString::from(t.to_string()),
    );
    let profile = normalize_profile(&saved.profile).map(SharedString::from);
    let worktree_branch = entry.worktree_branch.clone().map(SharedString::from);
    let subtitle_prefix = build_subtitle_prefix(
        &saved.agent_name,
        profile.as_deref(),
        worktree_branch.as_deref(),
    );
    let subtitle = subtitle_prefix.clone();
    ProjectAgentItem {
        dedup_key: format!("saved:{}", saved.id),
        pin_key: SharedString::from(saved.id.clone()),
        is_pinned,
        agent_name: SharedString::from(saved.agent_name.clone()),
        profile,
        role_name: saved.role_name.clone().map(SharedString::from),
        title,
        status: ProjectAgentStatus::Saved,
        is_remote: saved.remote_host_id.is_some(),
        host_label: entry.host_label.clone().map(SharedString::from),
        worktree_branch,
        last_turn_at: saved.updated_at,
        streaming_started_at: None,
        sort_at: saved.updated_at,
        activity_seq: 0,
        subtitle_prefix,
        subtitle,
        target: ProjectAgentTarget::Saved(Arc::new(saved.clone())),
        subagents: saved.subagents.clone(),
    }
}

fn cmp_saved_seeds_desc(a: &SavedSessionSeed<'_>, b: &SavedSessionSeed<'_>) -> std::cmp::Ordering {
    b.saved
        .updated_at
        .cmp(&a.saved.updated_at)
        .then_with(|| a.saved.id.cmp(&b.saved.id))
}

fn sort_project_agents(items: &mut [ProjectAgentItem], active_first: bool) {
    items.sort_by(|a, b| {
        if active_first {
            let a_active = a.status.rollup_priority().is_some();
            let b_active = b.status.rollup_priority().is_some();
            match (a_active, b_active) {
                (true, false) => return std::cmp::Ordering::Less,
                (false, true) => return std::cmp::Ordering::Greater,
                (true, true) => {
                    let rank_ord = a.status.sort_rank().cmp(&b.status.sort_rank());
                    if rank_ord != std::cmp::Ordering::Equal {
                        return rank_ord;
                    }
                }
                (false, false) => {}
            }
        }
        b.sort_at
            .cmp(&a.sort_at)
            .then_with(|| a.status.sort_rank().cmp(&b.status.sort_rank()))
            .then_with(|| b.activity_seq.cmp(&a.activity_seq))
            .then_with(|| a.dedup_key.cmp(&b.dedup_key))
    });
}

fn reorder_project_keys(
    current: &[String],
    source_key: &str,
    target_key: &str,
) -> Option<Vec<String>> {
    if source_key == target_key {
        return None;
    }
    let from = current.iter().position(|k| k == source_key)?;
    let to = current.iter().position(|k| k == target_key)?;
    let mut next = current.to_vec();
    let moved = next.remove(from);
    next.insert(to, moved);
    Some(next)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn assemble_projects_tree(
    projects: Vec<ProjectTreeSeed>,
    running_sessions: Vec<RunningSessionSeed>,
    remote_live_sessions: Vec<RemoteLiveSeed>,
    saved_sessions: Vec<SavedSessionSeed<'_>>,
    collapsed_projects: &HashSet<String>,
    saved_limits: &HashMap<String, usize>,
    query_lower: &str,
) -> Vec<ProjectTreeGroup> {
    assemble_projects_tree_with_pinned(
        projects,
        running_sessions,
        remote_live_sessions,
        saved_sessions,
        collapsed_projects,
        saved_limits,
        &[],
        &[],
        query_lower,
        false,
    )
    .groups
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn assemble_projects_tree_with_pinned<'a>(
    projects: Vec<ProjectTreeSeed>,
    running_sessions: Vec<RunningSessionSeed>,
    remote_live_sessions: Vec<RemoteLiveSeed>,
    saved_sessions: Vec<SavedSessionSeed<'a>>,
    collapsed_projects: &HashSet<String>,
    saved_limits: &HashMap<String, usize>,
    pinned_sessions: &[String],
    project_order: &[String],
    query_lower: &str,
    sort_active_first: bool,
) -> AssembledProjectsTree {
    let pin_order: HashMap<&str, usize> = pinned_sessions
        .iter()
        .enumerate()
        .map(|(ix, key)| (key.as_str(), ix))
        .collect();

    let mut live_by_project: HashMap<String, Vec<(Option<usize>, ProjectAgentItem)>> =
        HashMap::new();
    let mut saved_by_project: HashMap<String, Vec<SavedSessionSeed<'a>>> = HashMap::new();
    let mut live_persistent_ids: HashSet<String> =
        HashSet::with_capacity(running_sessions.len() * 2 + remote_live_sessions.len());

    for sess in running_sessions {
        let dedup_key = format!("running:{}", sess.id);
        let pin_rank = if pin_order.is_empty() {
            None
        } else {
            sess.persistent_id
                .as_deref()
                .and_then(|pid| pin_order.get(pid).copied())
                .or_else(|| {
                    (!sess.model_session_id.is_empty())
                        .then(|| pin_order.get(sess.model_session_id.as_str()).copied())
                        .flatten()
                })
                .or_else(|| pin_order.get(dedup_key.as_str()).copied())
        };
        let pin_key = SharedString::from(
            sess.persistent_id
                .as_deref()
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    (!sess.model_session_id.is_empty()).then_some(sess.model_session_id.as_str())
                })
                .map_or_else(|| dedup_key.clone(), str::to_string),
        );

        if let Some(ref pid) = sess.persistent_id {
            live_persistent_ids.insert(pid.clone());
        }
        if !sess.model_session_id.is_empty() {
            live_persistent_ids.insert(sess.model_session_id);
        }
        let subtitle_prefix = build_subtitle_prefix(
            &sess.agent_name,
            sess.profile.as_deref(),
            sess.worktree_branch.as_deref(),
        );
        let subtitle = subtitle_prefix.clone();
        let item = ProjectAgentItem {
            dedup_key,
            pin_key,
            is_pinned: pin_rank.is_some(),
            agent_name: SharedString::from(sess.agent_name),
            profile: sess.profile.map(SharedString::from),
            role_name: sess.role_name.map(SharedString::from),
            title: SharedString::from(sess.title),
            status: sess.status,
            is_remote: sess.is_remote,
            host_label: sess.host_label.map(SharedString::from),
            worktree_branch: sess.worktree_branch.map(SharedString::from),
            last_turn_at: sess.last_turn_at,
            streaming_started_at: sess.streaming_started_at,
            sort_at: sess.sort_at,
            activity_seq: sess.activity_seq,
            subtitle_prefix,
            subtitle,
            target: ProjectAgentTarget::Running(sess.id),
            subagents: sess.subagents,
        };
        live_by_project
            .entry(sess.project_key)
            .or_default()
            .push((pin_rank, item));
    }

    for remote in remote_live_sessions {
        if !live_persistent_ids.insert(remote.info.session_id.clone()) {
            continue;
        }
        let dedup_key = format!("remote:{}:{}", remote.info.host_id, remote.info.session_id);
        let pin_rank = pin_order.get(remote.info.session_id.as_str()).copied();
        let pin_key = SharedString::from(remote.info.session_id.clone());
        let subtitle_prefix =
            build_subtitle_prefix(&remote.agent_name, remote.profile.as_deref(), None);
        let subtitle = subtitle_prefix.clone();
        let item = ProjectAgentItem {
            dedup_key,
            pin_key,
            is_pinned: pin_rank.is_some(),
            agent_name: SharedString::from(remote.agent_name),
            profile: remote.profile.map(SharedString::from),
            role_name: remote.role_name.map(SharedString::from),
            title: SharedString::from(remote.title),
            status: remote.status,
            is_remote: true,
            host_label: remote.host_label.map(SharedString::from),
            worktree_branch: None,
            last_turn_at: remote.last_turn_at,
            streaming_started_at: None,
            sort_at: remote.sort_at,
            activity_seq: 0,
            subtitle_prefix,
            subtitle,
            target: ProjectAgentTarget::RemoteLive(Arc::new(remote.info)),
            subagents: remote.subagents,
        };
        live_by_project
            .entry(remote.project_key)
            .or_default()
            .push((pin_rank, item));
    }

    let mut seen_saved_ids: HashSet<&'a str> = HashSet::with_capacity(saved_sessions.len());
    for mut entry in saved_sessions {
        let saved_id = entry.saved.id.as_str();
        if live_persistent_ids.contains(saved_id) || !seen_saved_ids.insert(saved_id) {
            continue;
        }
        let project_key = std::mem::take(&mut entry.project_key);
        saved_by_project.entry(project_key).or_default().push(entry);
    }

    let mut pinned_entries: Vec<(usize, PinnedAgentEntry)> = Vec::with_capacity(pin_order.len());
    let mut group_entries = Vec::with_capacity(projects.len());
    for project in projects {
        let mut live_items = live_by_project.remove(&project.key).unwrap_or_default();
        let mut saved_entries = saved_by_project.remove(&project.key).unwrap_or_default();

        let project_matches = project.matches_query(query_lower);
        if !query_lower.is_empty() && !project_matches {
            live_items.retain(|(_, item)| item.matches_query(query_lower));
            saved_entries.retain(|entry| saved_seed_matches_query(entry, query_lower));
            if live_items.is_empty() && saved_entries.is_empty() {
                continue;
            }
        }

        let project_name = SharedString::from(project.name);
        let project_kind = Arc::new(project.kind);

        // Collect pinned sessions before collapsing or truncating the project's list so pinned
        // chats stay accessible even when their parent project is collapsed or has many sessions.
        if !pin_order.is_empty() {
            for (pin_rank, item) in &live_items {
                if let Some(rank) = *pin_rank {
                    pinned_entries.push((
                        rank,
                        PinnedAgentEntry {
                            project_name: project_name.clone(),
                            project_kind: Arc::clone(&project_kind),
                            item: item.clone(),
                        },
                    ));
                }
            }
            for entry in &saved_entries {
                if let Some(&rank) = pin_order.get(entry.saved.id.as_str()) {
                    pinned_entries.push((
                        rank,
                        PinnedAgentEntry {
                            project_name: project_name.clone(),
                            project_kind: Arc::clone(&project_kind),
                            item: saved_seed_into_item(entry, true),
                        },
                    ));
                }
            }
        }

        let project_last_turn_at = live_items
            .iter()
            .map(|(_, item)| item.last_turn_at)
            .chain(saved_entries.iter().map(|entry| entry.saved.updated_at))
            .max()
            .unwrap_or(0);

        let rollup_status = live_items
            .iter()
            .filter_map(|(_, item)| item.status.rollup_priority().map(|p| (p, item.status)))
            .min_by_key(|(p, _)| *p)
            .map(|(_, st)| st);

        let has_any_agents = !live_items.is_empty() || !saved_entries.is_empty();
        let collapsed = if !query_lower.is_empty() && has_any_agents {
            false
        } else {
            collapsed_projects.contains(&project.key)
        };

        let (agents, remaining_saved_count) = if collapsed {
            (Vec::new(), 0)
        } else {
            let total_limit = saved_limits
                .get(&project.key)
                .copied()
                .unwrap_or(INITIAL_SAVED_SESSIONS_PER_PROJECT);
            let saved_limit = total_limit.saturating_sub(live_items.len());
            let remaining_saved_count = saved_entries.len().saturating_sub(saved_limit);

            if saved_limit == 0 {
                saved_entries.clear();
            } else if saved_entries.len() > saved_limit {
                saved_entries.select_nth_unstable_by(saved_limit, cmp_saved_seeds_desc);
                saved_entries.truncate(saved_limit);
            }

            let mut agents = Vec::with_capacity(live_items.len() + saved_entries.len());
            agents.extend(live_items.into_iter().map(|(_, item)| item));
            agents.extend(saved_entries.iter().map(|entry| {
                let is_pinned = pin_order.contains_key(entry.saved.id.as_str());
                saved_seed_into_item(entry, is_pinned)
            }));
            sort_project_agents(&mut agents, sort_active_first);
            (agents, remaining_saved_count)
        };

        group_entries.push((
            project_last_turn_at,
            ProjectTreeGroup {
                key: project.key,
                name: project_name,
                subtitle: SharedString::from(project.subtitle),
                is_current: project.is_current,
                kind: project_kind,
                collapsed,
                rollup_status,
                agents,
                remaining_saved_count,
            },
        ));
    }

    pinned_entries.sort_by_key(|(rank, _)| *rank);
    let pinned = pinned_entries.into_iter().map(|(_, entry)| entry).collect();

    let project_rank: HashMap<&str, usize> = project_order
        .iter()
        .enumerate()
        .map(|(ix, key)| (key.as_str(), ix))
        .collect();
    group_entries.sort_by(|a, b| {
        let ra = project_rank.get(a.1.key.as_str()).copied();
        let rb = project_rank.get(b.1.key.as_str()).copied();
        match (ra, rb) {
            (Some(ia), Some(ib)) => ia.cmp(&ib),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => {
                b.0.cmp(&a.0)
                    .then_with(|| cmp_icase(a.1.name.as_ref(), b.1.name.as_ref()))
                    .then_with(|| a.1.key.cmp(&b.1.key))
            }
        }
    });

    let groups = group_entries.into_iter().map(|(_, g)| g).collect();
    AssembledProjectsTree { pinned, groups }
}

impl AeraApp {
    pub(super) fn has_projects_panel_visible(&self) -> bool {
        PanelId::ALL.into_iter().any(|id| {
            let panel = self.workspace.panel(id);
            panel.visible && panel.content == Some(PanelContent::Projects)
        })
    }

    pub(super) fn refresh_projects_saved_sessions(&mut self, cx: &mut Context<Self>) {
        let Some(db) = self.db.clone() else {
            return;
        };
        if self.projects_panel.saved_sessions_refresh_in_flight {
            self.projects_panel.saved_sessions_refresh_queued = true;
            return;
        }
        self.projects_panel.saved_sessions_refresh_in_flight = true;
        self.projects_panel.saved_sessions_refresh_queued = false;

        cx.spawn(async move |this, cx| {
            let sessions = cx
                .background_executor()
                .spawn(async move { db.load_agent_sessions(&[]) })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.projects_panel.saved_sessions_cache = sessions;
                app.projects_panel.saved_sessions_loaded = true;
                app.projects_panel.saved_cache_revision =
                    app.projects_panel.saved_cache_revision.wrapping_add(1);
                app.projects_panel.saved_sessions_refresh_in_flight = false;
                if app.projects_panel.saved_sessions_refresh_queued {
                    app.projects_panel.saved_sessions_refresh_queued = false;
                    app.refresh_projects_saved_sessions(cx);
                }
                if app.has_projects_panel_visible() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn toggle_projects_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.projects_panel.search_open = !self.projects_panel.search_open;
        if self.projects_panel.search_open {
            let focus = self.projects_panel.search_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        } else {
            self.projects_panel
                .search_input
                .update(cx, |input, cx| input.set_value("", cx));
        }
        cx.notify();
    }

    fn toggle_project_collapsed(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.projects_panel.collapsed_projects.remove(key) {
            self.projects_panel
                .collapsed_projects
                .insert(key.to_string());
        }
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        cx.notify();
    }

    fn toggle_collapse_all_projects(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<String> = self
            .unified_recent_projects("")
            .into_iter()
            .map(|entry| match entry {
                UnifiedRecentProject::Local { path, .. } => path,
                UnifiedRecentProject::Remote { storage_key, .. } => storage_key,
            })
            .collect();
        let all_collapsed = !keys.is_empty()
            && keys
                .iter()
                .all(|k| self.projects_panel.collapsed_projects.contains(k));
        if all_collapsed {
            self.projects_panel.collapsed_projects.clear();
        } else {
            self.projects_panel.collapsed_projects.extend(keys);
            self.projects_panel.saved_limits.clear();
        }
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        cx.notify();
    }

    pub(super) fn show_more_saved_sessions(
        &mut self,
        project_key: &str,
        min_shown: usize,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .projects_panel
            .saved_limits
            .get(project_key)
            .copied()
            .unwrap_or(INITIAL_SAVED_SESSIONS_PER_PROJECT);
        self.projects_panel.saved_limits.insert(
            project_key.to_string(),
            current.max(min_shown) + SAVED_SESSIONS_PAGE_SIZE,
        );
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        cx.notify();
    }

    pub(super) fn collapse_saved_sessions(&mut self, project_key: &str, cx: &mut Context<Self>) {
        if self
            .projects_panel
            .saved_limits
            .remove(project_key)
            .is_some()
        {
            self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
            cx.notify();
        }
    }

    pub(crate) fn ensure_agent_panel_visible(&mut self, cx: &mut Context<Self>) -> PanelId {
        let target_existing = self
            .last_focused_agent_panel
            .filter(|&id| {
                self.workspace.panel(id).visible
                    && self.workspace.panel(id).content == Some(PanelContent::Agent)
            })
            .or_else(|| {
                PanelId::ALL.into_iter().find(|&id| {
                    self.workspace.panel(id).visible
                        && self.workspace.panel(id).content == Some(PanelContent::Agent)
                })
            })
            .or_else(|| {
                self.last_focused_agent_panel
                    .filter(|&id| self.workspace.panel(id).content == Some(PanelContent::Agent))
            })
            .or_else(|| {
                PanelId::ALL
                    .into_iter()
                    .find(|&id| self.workspace.panel(id).content == Some(PanelContent::Agent))
            });

        if let Some(id) = target_existing {
            if !self.workspace.panel(id).visible {
                self.workspace.toggle(id);
                self.workspace.save();
            }
            self.ensure_panel_entity(id, PanelContent::Agent, cx);
            self.last_focused_agent_panel = Some(id);
            return id;
        }

        let slot = [PanelId::Center, PanelId::Right, PanelId::Left]
            .into_iter()
            .find(|&id| self.workspace.panel(id).content.is_none())
            .or_else(|| {
                [PanelId::Right, PanelId::Center, PanelId::Left]
                    .into_iter()
                    .find(|&id| {
                        let content = self.workspace.panel(id).content;
                        content != Some(PanelContent::Projects)
                            && content != Some(PanelContent::Editor)
                    })
            })
            .or_else(|| {
                [PanelId::Center, PanelId::Right, PanelId::Left]
                    .into_iter()
                    .find(|&id| self.workspace.panel(id).content != Some(PanelContent::Projects))
            })
            .unwrap_or(PanelId::Center);

        self.select_panel_content(slot, PanelContent::Agent, cx);
        if !self.workspace.panel(slot).visible {
            self.workspace.toggle(slot);
        }
        self.last_focused_agent_panel = Some(slot);
        self.workspace.save();
        slot
    }

    /// Finds or opens an `Agent` panel slot distinct from `primary_panel` so a subagent
    /// can be viewed side-by-side next to its parent session.
    pub(crate) fn ensure_secondary_agent_panel_visible(
        &mut self,
        primary_panel: Option<PanelId>,
        cx: &mut Context<Self>,
    ) -> PanelId {
        let existing_other = PanelId::ALL.into_iter().find(|&id| {
            Some(id) != primary_panel
                && self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Agent)
        });
        if let Some(id) = existing_other {
            self.ensure_panel_entity(id, PanelContent::Agent, cx);
            return id;
        }
        let slot = [PanelId::Right, PanelId::Center, PanelId::Left]
            .into_iter()
            .find(|&id| Some(id) != primary_panel && self.workspace.panel(id).content.is_none())
            .or_else(|| {
                [PanelId::Right, PanelId::Center, PanelId::Left]
                    .into_iter()
                    .find(|&id| {
                        Some(id) != primary_panel
                            && self.workspace.panel(id).content != Some(PanelContent::Projects)
                            && self.workspace.panel(id).content != Some(PanelContent::Agent)
                    })
            });
        let Some(slot) = slot else {
            return self.ensure_agent_panel_visible(cx);
        };
        self.select_panel_content(slot, PanelContent::Agent, cx);
        if !self.workspace.panel(slot).visible {
            self.workspace.toggle(slot);
        }
        self.workspace.save();
        slot
    }

    pub(super) fn open_subagent_in_adjacent_panel(
        &mut self,
        root_session_id: usize,
        source_subagent_id: Option<&str>,
        target_subagent_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matches_source = |id: PanelId| {
            self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Agent)
                && self.slots[id].agent.as_ref().is_some_and(|ap| {
                    let ap_ref = ap.read(cx);
                    ap_ref.active_session_id() == Some(root_session_id)
                        && ap_ref.active_subagent_id() == source_subagent_id
                })
        };
        let primary_panel = self
            .last_focused_agent_panel
            .filter(|&id| matches_source(id))
            .or_else(|| PanelId::ALL.into_iter().find(|&id| matches_source(id)))
            .or_else(|| {
                PanelId::ALL.into_iter().find(|&id| {
                    self.workspace.panel(id).visible
                        && self.workspace.panel(id).content == Some(PanelContent::Agent)
                        && self.slots[id].agent.as_ref().is_some_and(|ap| {
                            ap.read(cx).active_session_id() == Some(root_session_id)
                        })
                })
            });
        let panel_id = self.ensure_secondary_agent_panel_visible(primary_panel, cx);
        self.last_focused_agent_panel = Some(panel_id);
        if let Some(agent_panel) = self.slots[panel_id].agent.clone() {
            agent_panel.update(cx, |panel, cx| {
                if let Some(sub_id) = target_subagent_id {
                    panel.open_subagent(root_session_id, sub_id, window, cx);
                } else {
                    panel.open_session(root_session_id, window, cx);
                }
            });
        }
        cx.notify();
    }

    pub(super) fn toggle_subagent_parent_expanded(
        &mut self,
        dedup_key: &str,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel
            .auto_expanded_subagent_parents
            .insert(dedup_key.to_string());
        if !self
            .projects_panel
            .expanded_subagent_parents
            .remove(dedup_key)
        {
            self.projects_panel
                .expanded_subagent_parents
                .insert(dedup_key.to_string());
        }
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_project_subagent_session(
        &mut self,
        kind: &ProjectNodeKind,
        root_target: ProjectAgentTarget,
        subagent_session_id: String,
        open_in_new_panel: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.context_menu = None;
        self.switch_workspace_to_project_kind(kind, cx);
        let root_session_id = match root_target {
            ProjectAgentTarget::Running(id) => Some(id),
            ProjectAgentTarget::Saved(saved) => Some(self.agent_store.update(cx, |store, cx| {
                store.restore_saved_session(&saved, window, cx)
            })),
            ProjectAgentTarget::RemoteLive(info) => self.agent_store.update(cx, |store, cx| {
                store.open_remote_active_session(&info, window, cx)
            }),
        };
        let Some(root_session_id) = root_session_id else {
            return;
        };
        if open_in_new_panel {
            self.open_subagent_in_adjacent_panel(
                root_session_id,
                None,
                Some(subagent_session_id),
                window,
                cx,
            );
            return;
        }
        let panel_id = self.ensure_agent_panel_visible(cx);
        if let Some(agent_panel) = self.slots[panel_id].agent.clone() {
            agent_panel.update(cx, |panel, cx| {
                panel.open_subagent(root_session_id, subagent_session_id, window, cx);
            });
        }
        cx.notify();
    }

    fn switch_workspace_to_project_kind(&mut self, kind: &ProjectNodeKind, cx: &mut Context<Self>) {
        match kind {
            ProjectNodeKind::Local { path } => {
                if self.is_conversations_str(path) {
                    if !self.is_in_conversations() {
                        self.open_conversations(cx);
                    }
                    return;
                }
                let current_local = self
                    .active_remote_project
                    .is_none()
                    .then(|| {
                        self.project_path
                            .as_ref()
                            .map(|p| p.to_string_lossy().to_string())
                    })
                    .flatten();
                if current_local.as_deref() != Some(path.as_str()) {
                    self.open_project(PathBuf::from(path), cx);
                }
            }
            ProjectNodeKind::Remote {
                host_id,
                remote_path,
                storage_key,
                ..
            } => {
                let current_remote = self
                    .active_remote_project
                    .as_ref()
                    .map(crate::remote_acp::RemoteProjectTarget::storage_key);
                if current_remote.as_deref() != Some(storage_key.as_str()) {
                    self.open_remote_project(host_id.clone(), remote_path, cx);
                }
            }
        }
    }

    pub(super) fn open_projects_settings_popup(
        &mut self,
        panel: PanelId,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_context_menu = None;
        self.history.context_menu = None;
        self.projects_panel.context_menu = None;
        self.project_popover.close();
        self.branch_popover.open = false;
        self.branch_popover.new_worktree_open = false;
        self.branch_popover.worktree_error = None;
        self.settings_ui.popup_open = false;
        self.close_all_agent_popovers(cx);
        self.projects_panel
            .settings_popup_list
            .reset(PROJECTS_SETTINGS_POPUP_ITEM_COUNT);
        self.projects_panel.settings_popup = Some(ProjectsSettingsPopup { panel, position });
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(crate) fn close_projects_settings_popup(&mut self, cx: &mut Context<Self>) {
        if self.projects_panel.settings_popup.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn open_project_context_menu(
        &mut self,
        project_kind: Arc<ProjectNodeKind>,
        project_key: String,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_context_menu = None;
        self.history.context_menu = None;
        self.projects_panel.settings_popup = None;
        self.close_all_agent_popovers(cx);
        self.projects_panel.context_menu = Some(ProjectSessionContextMenu {
            project_kind,
            target: ProjectContextMenuTarget::Project { key: project_key },
            position,
        });
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn open_project_session_context_menu(
        &mut self,
        project_kind: Arc<ProjectNodeKind>,
        target: ProjectAgentTarget,
        current_title: SharedString,
        pin_key: SharedString,
        is_pinned: bool,
        from_pinned_section: bool,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_context_menu = None;
        self.history.context_menu = None;
        self.projects_panel.settings_popup = None;
        self.close_all_agent_popovers(cx);
        self.projects_panel.context_menu = Some(ProjectSessionContextMenu {
            project_kind,
            target: ProjectContextMenuTarget::Session {
                target,
                current_title,
                pin_key,
                is_pinned,
                in_pinned: from_pinned_section,
            },
            position,
        });
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn persist_pinned_sessions(&self) {
        let Some(db) = self.db.as_ref() else {
            return;
        };
        let persistent: Vec<String> = self
            .projects_panel
            .pinned_sessions
            .iter()
            .filter(|k| !k.starts_with("running:"))
            .cloned()
            .collect();
        db.save_pinned_sessions(persistent);
    }

    fn persist_project_order(&self) {
        if let Some(db) = self.db.as_ref() {
            db.save_project_order(self.projects_panel.project_order.clone());
        }
    }

    pub(super) fn reorder_project_in_tree(
        &mut self,
        source_key: &str,
        target_key: &str,
        cx: &mut Context<Self>,
    ) {
        let current_keys: Vec<String> = if let Some(ref cache) = self.projects_panel.tree_cache {
            cache.groups.iter().map(|g| g.key.clone()).collect()
        } else {
            self.build_projects_tree_with_count(cx)
                .1
                .groups
                .into_iter()
                .map(|g| g.key)
                .collect()
        };
        let Some(next_order) = reorder_project_keys(&current_keys, source_key, target_key) else {
            return;
        };
        self.projects_panel.project_order = next_order;
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.persist_project_order();
        cx.notify();
    }

    pub(super) fn reset_project_order(&mut self, cx: &mut Context<Self>) {
        if self.projects_panel.project_order.is_empty() {
            return;
        }
        self.projects_panel.project_order.clear();
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        self.persist_project_order();
        cx.notify();
    }

    fn toggle_pinned_section_collapsed(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.pinned_collapsed = !self.projects_panel.pinned_collapsed;
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        cx.notify();
    }

    fn promote_ephemeral_pinned_sessions(&mut self, cx: &App) {
        if !self
            .projects_panel
            .pinned_sessions
            .iter()
            .any(|k| k.starts_with("running:"))
        {
            return;
        }
        let store = self.agent_store.read(cx);
        let mut changed = false;
        let mut dedup: HashSet<String> =
            HashSet::with_capacity(self.projects_panel.pinned_sessions.len());
        let mut updated = Vec::with_capacity(self.projects_panel.pinned_sessions.len());
        for key in &self.projects_panel.pinned_sessions {
            let resolved = if let Some(raw_id) = key.strip_prefix("running:")
                && let Ok(sid) = raw_id.parse::<usize>()
                && let Some(sess) = store.get(sid)
            {
                let promoted = sess
                    .persistent_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        let model_sid = sess.chat.read(cx).model.session_id.0.as_ref();
                        (!model_sid.is_empty()).then(|| model_sid.to_string())
                    });
                if let Some(pid) = promoted {
                    changed = true;
                    pid
                } else {
                    key.clone()
                }
            } else {
                key.clone()
            };
            if dedup.insert(resolved.clone()) {
                updated.push(resolved);
            } else {
                changed = true;
            }
        }
        if changed {
            self.projects_panel.pinned_sessions = updated;
            self.persist_pinned_sessions();
            self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        }
    }

    pub(crate) fn toggle_pin_project_session(
        &mut self,
        target: &ProjectAgentTarget,
        pin_key: &str,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.context_menu = None;
        let mut aliases: Vec<String> = Vec::with_capacity(4);
        if !pin_key.is_empty() {
            aliases.push(pin_key.to_string());
        }
        let canonical = match target {
            ProjectAgentTarget::Running(sid) => {
                let running_key = format!("running:{sid}");
                let store = self.agent_store.read(cx);
                let mut preferred = None;
                if let Some(sess) = store.get(*sid) {
                    if let Some(pid) = sess.persistent_id.as_deref().filter(|s| !s.is_empty()) {
                        preferred = Some(pid.to_string());
                        if !aliases.iter().any(|a| a == pid) {
                            aliases.push(pid.to_string());
                        }
                    }
                    let model_sid = sess.chat.read(cx).model.session_id.0.as_ref();
                    if !model_sid.is_empty() {
                        if preferred.is_none() {
                            preferred = Some(model_sid.to_string());
                        }
                        if !aliases.iter().any(|a| a == model_sid) {
                            aliases.push(model_sid.to_string());
                        }
                    }
                }
                if !aliases.iter().any(|a| a == &running_key) {
                    aliases.push(running_key.clone());
                }
                preferred.unwrap_or_else(|| {
                    if pin_key.is_empty() {
                        running_key
                    } else {
                        pin_key.to_string()
                    }
                })
            }
            ProjectAgentTarget::RemoteLive(info) => {
                if !aliases.iter().any(|a| a == &info.session_id) {
                    aliases.push(info.session_id.clone());
                }
                info.session_id.clone()
            }
            ProjectAgentTarget::Saved(saved) => {
                if !aliases.iter().any(|a| a == &saved.id) {
                    aliases.push(saved.id.clone());
                }
                saved.id.clone()
            }
        };

        let was_pinned = self
            .projects_panel
            .pinned_sessions
            .iter()
            .any(|existing| aliases.iter().any(|alias| alias == existing));
        if was_pinned {
            self.projects_panel
                .pinned_sessions
                .retain(|existing| !aliases.iter().any(|alias| alias == existing));
        } else if !canonical.is_empty() {
            self.projects_panel.pinned_sessions.push(canonical);
            self.projects_panel.pinned_collapsed = false;
        }
        self.persist_pinned_sessions();
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn remove_project_from_tree(
        &mut self,
        project_key: &str,
        kind: &ProjectNodeKind,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.collapsed_projects.remove(project_key);
        self.projects_panel.saved_limits.remove(project_key);
        let prev_order_len = self.projects_panel.project_order.len();
        self.projects_panel
            .project_order
            .retain(|k| k != project_key);
        if self.projects_panel.project_order.len() != prev_order_len {
            self.persist_project_order();
        }
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        match kind {
            ProjectNodeKind::Local { path } => {
                self.remove_recent_project(path, cx);
            }
            ProjectNodeKind::Remote {
                host_id,
                remote_path,
                ..
            } => {
                if let Some(id) = self
                    .remote_projects
                    .iter()
                    .find(|p| p.host_id == *host_id && p.remote_path == *remote_path)
                    .map(|p| p.id.clone())
                {
                    self.delete_remote_project_entry(&id, cx);
                } else {
                    self.project_popover
                        .recent_project_mru
                        .retain(|k| k != project_key);
                    self.persist_projects();
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn close_project_session_context_menu(&mut self, cx: &mut Context<Self>) {
        if self.projects_panel.context_menu.take().is_some() {
            cx.notify();
        }
    }

    fn is_project_session_renaming(&self, target: &ProjectAgentTarget, in_pinned: bool) -> bool {
        if self.projects_panel.renaming_in_pinned != in_pinned {
            return false;
        }
        match (&self.projects_panel.renaming_target, target) {
            (Some(ProjectSessionRenameTarget::Running(a)), ProjectAgentTarget::Running(b)) => {
                a == b
            }
            (
                Some(ProjectSessionRenameTarget::Persistent(a)),
                ProjectAgentTarget::RemoteLive(info),
            ) => a == &info.session_id,
            (Some(ProjectSessionRenameTarget::Persistent(a)), ProjectAgentTarget::Saved(saved)) => {
                a == &saved.id
            }
            _ => false,
        }
    }

    fn update_cached_saved_session_title(
        &mut self,
        persistent_id: &str,
        new_title: &str,
        cx: &App,
    ) {
        if let Some(entry) = self
            .projects_panel
            .saved_sessions_cache
            .iter_mut()
            .find(|s| s.id == persistent_id)
        {
            entry.title = new_title.to_string();
            entry.custom_title = Some(new_title.to_string());
            self.projects_panel.saved_cache_revision =
                self.projects_panel.saved_cache_revision.wrapping_add(1);
        }
        self.projects_panel.last_observed_saved_revision =
            self.agent_store.read(cx).saved_sessions_revision();
    }

    pub(super) fn begin_project_session_rename(
        &mut self,
        target: ProjectAgentTarget,
        initial_title: &str,
        in_pinned: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.context_menu = None;
        if self.projects_panel.renaming_target.is_some() {
            self.commit_project_session_rename(cx);
        }
        let rename_target = match target {
            ProjectAgentTarget::Running(id) => ProjectSessionRenameTarget::Running(id),
            ProjectAgentTarget::RemoteLive(info) => {
                ProjectSessionRenameTarget::Persistent(info.session_id.clone())
            }
            ProjectAgentTarget::Saved(saved) => {
                ProjectSessionRenameTarget::Persistent(saved.id.clone())
            }
        };
        self.projects_panel.rename_input.update(cx, |input, cx| {
            input.set_value(initial_title, cx);
            input.select_all_text(cx);
        });
        self.projects_panel.renaming_target = Some(rename_target);
        self.projects_panel.renaming_in_pinned = in_pinned;
        let focus = self.projects_panel.rename_input.focus_handle(cx);
        self.projects_panel.rename_focus_sub =
            Some(cx.on_focus_out(&focus, window, |this, _, _, cx| {
                this.projects_panel.rename_focus_sub = None;
                if this.projects_panel.renaming_target.is_some() {
                    this.commit_project_session_rename(cx);
                }
            }));
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn commit_project_session_rename(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.rename_focus_sub = None;
        let Some(target) = self.projects_panel.renaming_target.take() else {
            return;
        };
        let new_title = self
            .projects_panel
            .rename_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if new_title.is_empty() {
            cx.notify();
            return;
        }
        match target {
            ProjectSessionRenameTarget::Running(session_id) => {
                let persistent_id = self
                    .agent_store
                    .read(cx)
                    .get(session_id)
                    .and_then(|s| s.persistent_id.clone());
                let renamed = self.agent_store.update(cx, |store, cx| {
                    store.rename_session(session_id, &new_title, cx)
                });
                if renamed {
                    if let Some(pid) = persistent_id {
                        self.update_cached_saved_session_title(&pid, &new_title, cx);
                    }
                    self.projects_panel.ui_revision =
                        self.projects_panel.ui_revision.wrapping_add(1);
                }
            }
            ProjectSessionRenameTarget::Persistent(id) => {
                let renamed = self.agent_store.update(cx, |store, cx| {
                    store.rename_session_by_persistent_id(&id, &new_title, cx)
                });
                if renamed {
                    self.update_cached_saved_session_title(&id, &new_title, cx);
                    self.projects_panel.ui_revision =
                        self.projects_panel.ui_revision.wrapping_add(1);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn cancel_project_session_rename(&mut self, cx: &mut Context<Self>) {
        self.projects_panel.rename_focus_sub = None;
        if self.projects_panel.renaming_target.take().is_some() {
            cx.notify();
        }
    }

    fn delete_saved_project_session(&mut self, saved_id: &str, cx: &mut Context<Self>) {
        self.agent_store.update(cx, |store, cx| {
            store.delete_saved_session(saved_id, cx);
        });
        self.projects_panel
            .saved_sessions_cache
            .retain(|s| s.id != saved_id);
        let prev_pinned_len = self.projects_panel.pinned_sessions.len();
        self.projects_panel
            .pinned_sessions
            .retain(|id| id != saved_id);
        if self.projects_panel.pinned_sessions.len() != prev_pinned_len {
            self.persist_pinned_sessions();
            self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        }
        self.projects_panel.saved_cache_revision =
            self.projects_panel.saved_cache_revision.wrapping_add(1);
        self.projects_panel.last_observed_saved_revision =
            self.agent_store.read(cx).saved_sessions_revision();
        self.refresh_projects_saved_sessions(cx);
        cx.notify();
    }

    fn start_new_agent_in_project(
        &mut self,
        kind: &ProjectNodeKind,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_workspace_to_project_kind(kind, cx);
        let panel_id = self.ensure_agent_panel_visible(cx);
        if let Some(agent_panel) = self.slots[panel_id].agent.clone() {
            agent_panel.update(cx, AgentPanel::return_to_picker);
        }
        cx.notify();
    }

    pub(super) fn open_project_agent_session(
        &mut self,
        kind: &ProjectNodeKind,
        target: ProjectAgentTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.projects_panel.context_menu = None;
        self.switch_workspace_to_project_kind(kind, cx);
        let panel_id = self.ensure_agent_panel_visible(cx);
        let Some(agent_panel) = self.slots[panel_id].agent.clone() else {
            return;
        };
        match target {
            ProjectAgentTarget::Running(session_id) => {
                self.agent_store.update(cx, |store, cx| {
                    store.mark_session_read(session_id, cx);
                });
                agent_panel.update(cx, |panel, cx| panel.open_session(session_id, window, cx));
            }
            ProjectAgentTarget::RemoteLive(info) => {
                agent_panel.update(cx, |panel, cx| {
                    panel.open_remote_active_session(&info, window, cx);
                });
            }
            ProjectAgentTarget::Saved(saved) => {
                let session_id = self.agent_store.update(cx, |store, cx| {
                    store.restore_saved_session(&saved, window, cx)
                });
                agent_panel.update(cx, |panel, cx| panel.open_session(session_id, window, cx));
            }
        }
        cx.notify();
    }

    fn resolve_local_project_key_and_branch(
        raw_cwd: &str,
        known_local_keys: &HashSet<String>,
        current_local_key: Option<&str>,
        worktree_map: &HashMap<&Path, Option<&str>>,
    ) -> Option<(String, Option<String>)> {
        if known_local_keys.contains(raw_cwd) {
            return Some((raw_cwd.to_string(), None));
        }
        if let Some(current_key) = current_local_key
            && let Some(branch) = worktree_map.get(Path::new(raw_cwd))
        {
            return Some((current_key.to_string(), branch.map(str::to_string)));
        }
        None
    }

    fn resolve_remote_project_key_fast(
        &self,
        host_id: &str,
        raw_cwd: &str,
        known_remote_keys: &HashSet<String>,
        remote_expanded_to_key: &HashMap<(String, String), String>,
    ) -> Option<String> {
        if known_remote_keys.contains(raw_cwd) {
            return Some(raw_cwd.to_string());
        }
        let remote_home = self
            .remote_host_meta
            .get(host_id)
            .and_then(|m| m.remote_home.as_deref());
        let expanded = if let Some((_, r_cwd)) = parse_remote_storage_key(raw_cwd) {
            expand_remote_tilde(&r_cwd, remote_home)
        } else {
            expand_remote_tilde(raw_cwd, remote_home)
        };
        if let Some(storage_key) = remote_expanded_to_key.get(&(host_id.to_string(), expanded)) {
            return Some(storage_key.clone());
        }
        let encoded = encode_remote_storage_key(host_id, raw_cwd);
        known_remote_keys.contains(&encoded).then_some(encoded)
    }

    fn projects_tree_state_fingerprint(&self, cx: &App) -> u64 {
        let mut h = DefaultHasher::new();
        self.project_path.hash(&mut h);
        self.conversations_path.hash(&mut h);
        if let Some(ref remote) = self.active_remote_project {
            true.hash(&mut h);
            remote.host_id.hash(&mut h);
            remote.remote_path.hash(&mut h);
        } else {
            false.hash(&mut h);
        }
        self.project_popover.recent_projects.hash(&mut h);
        self.project_popover.recent_project_mru.hash(&mut h);
        self.remote_projects.len().hash(&mut h);
        for p in &self.remote_projects {
            p.host_id.hash(&mut h);
            p.remote_path.hash(&mut h);
        }
        self.remote_hosts.len().hash(&mut h);
        for host in &self.remote_hosts {
            host.id.hash(&mut h);
            host.name.hash(&mut h);
        }
        self.remote_host_meta.len().hash(&mut h);
        let mut meta_xor: u64 = 0;
        for (host_id, meta) in &self.remote_host_meta {
            let mut mh = DefaultHasher::new();
            host_id.hash(&mut mh);
            meta.remote_home.hash(&mut mh);
            std::mem::discriminant(&meta.state).hash(&mut mh);
            meta_xor ^= mh.finish();
        }
        meta_xor.hash(&mut h);
        self.branch_popover.metadata.worktrees.len().hash(&mut h);
        for wt in &self.branch_popover.metadata.worktrees {
            wt.path.hash(&mut h);
            wt.branch.hash(&mut h);
            wt.is_main.hash(&mut h);
        }
        self.projects_panel.saved_sessions_loaded.hash(&mut h);
        self.projects_panel.saved_sessions_cache.len().hash(&mut h);
        if let Some(first) = self.projects_panel.saved_sessions_cache.first() {
            first.id.hash(&mut h);
            first.updated_at.hash(&mut h);
        }
        if let Some(last) = self.projects_panel.saved_sessions_cache.last() {
            last.id.hash(&mut h);
            last.updated_at.hash(&mut h);
        }
        let store_ref = self.agent_store.read(cx);
        store_ref.sessions().len().hash(&mut h);
        for sess in store_ref.sessions() {
            sess.subagents_revision(cx).hash(&mut h);
            sess.has_unread_turn().hash(&mut h);
            sess.last_turn_outcome().hash(&mut h);
            sess.streaming_started_at().hash(&mut h);
        }
        store_ref.saved_sessions().len().hash(&mut h);
        for id in PanelId::ALL {
            let slot_active = (self.workspace.panel(id).visible
                && self.workspace.panel(id).content == Some(PanelContent::Agent))
            .then(|| {
                self.slots[id]
                    .agent
                    .as_ref()
                    .and_then(|ap| ap.read(cx).active_session_id())
            })
            .flatten();
            slot_active.hash(&mut h);
        }
        self.settings.ui_zoom.to_bits().hash(&mut h);
        std::mem::discriminant(&self.settings.projects_indicator_style).hash(&mut h);
        std::mem::discriminant(&self.settings.projects_aura_style).hash(&mut h);
        std::mem::discriminant(&self.settings.projects_aura_transition).hash(&mut h);
        std::mem::discriminant(&self.settings.projects_aura_fps).hash(&mut h);
        std::mem::discriminant(&self.settings.projects_idle_indicator).hash(&mut h);
        self.settings.projects_avatar_size.to_bits().hash(&mut h);
        std::mem::discriminant(&self.settings.projects_avatar_position).hash(&mut h);
        std::mem::discriminant(&self.settings.projects_folder_icon).hash(&mut h);
        std::mem::discriminant(&self.settings.projects_folder_icon_position).hash(&mut h);
        self.settings.projects_show_project_path.hash(&mut h);
        self.settings.projects_show_project_count.hash(&mut h);
        std::mem::discriminant(&self.settings.projects_row_lines).hash(&mut h);
        self.settings.projects_row_padding.to_bits().hash(&mut h);
        self.settings.projects_row_gap.to_bits().hash(&mut h);
        self.settings.projects_font_size.to_bits().hash(&mut h);
        self.settings.projects_show_status_text.hash(&mut h);
        self.settings.projects_show_working_label.hash(&mut h);
        self.settings.projects_show_time.hash(&mut h);
        self.settings.projects_show_turn_diff.hash(&mut h);
        self.settings.projects_sort_active_first.hash(&mut h);
        self.projects_panel.project_order.hash(&mut h);
        h.finish()
    }

    fn projects_tree_cache_key(&self, cx: &App) -> ProjectsTreeCacheKey {
        let search_revision = if self.projects_panel.search_open {
            self.projects_panel.search_input.read(cx).content_revision()
        } else {
            0
        };
        ProjectsTreeCacheKey {
            search_open: self.projects_panel.search_open,
            search_revision,
            agent_store_revision: self.projects_panel.agent_store_revision,
            saved_cache_revision: self.projects_panel.saved_cache_revision,
            ui_revision: self.projects_panel.ui_revision,
            state_fingerprint: self.projects_tree_state_fingerprint(cx),
        }
    }

    fn projects_tree_layout_fingerprint(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.settings.ui_zoom.to_bits().hash(&mut h);
        self.settings.projects_avatar_size.to_bits().hash(&mut h);
        self.settings.projects_show_project_path.hash(&mut h);
        std::mem::discriminant(&self.settings.projects_row_lines).hash(&mut h);
        self.settings.projects_row_padding.to_bits().hash(&mut h);
        self.settings.projects_row_gap.to_bits().hash(&mut h);
        self.settings.projects_font_size.to_bits().hash(&mut h);
        self.settings.projects_show_status_text.hash(&mut h);
        self.settings.projects_show_working_label.hash(&mut h);
        self.settings.projects_show_time.hash(&mut h);
        h.finish()
    }

    fn estimated_projects_row_height(&self) -> gpui::Pixels {
        let zoom = if self.settings.ui_zoom.is_finite() {
            self.settings.ui_zoom.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let font_size = self
            .settings
            .projects_font_size
            .clamp(MIN_PROJECTS_FONT_SIZE, MAX_PROJECTS_FONT_SIZE);
        let row_py = self
            .settings
            .projects_row_padding
            .clamp(MIN_PROJECTS_ROW_PADDING, MAX_PROJECTS_ROW_PADDING);
        let row_gap = self
            .settings
            .projects_row_gap
            .clamp(MIN_PROJECTS_ROW_GAP, MAX_PROJECTS_ROW_GAP);
        let lines = match self.settings.projects_row_lines {
            ProjectsRowLines::One => 1.0,
            ProjectsRowLines::Two => 1.85,
            ProjectsRowLines::Three => 2.65,
        };
        let h = ((font_size + 2.0) * lines * zoom + row_py * 2.0 + row_gap).clamp(20.0, 120.0);
        px(h)
    }

    fn flatten_projects_tree_rows(
        &self,
        pinned: &[PinnedAgentEntry],
        groups: &[ProjectTreeGroup],
        search_query_lower: Option<&str>,
    ) -> (Vec<ProjectsTreeRow>, Vec<u64>) {
        let is_query_empty = search_query_lower.is_none();
        let mut rows = Vec::with_capacity(
            pinned.len().saturating_add(2)
                + groups.iter().map(|g| 2 + g.agents.len()).sum::<usize>(),
        );
        let mut row_keys = Vec::with_capacity(rows.capacity());

        let has_pinned = !pinned.is_empty();
        if has_pinned {
            let collapsed = is_query_empty && self.projects_panel.pinned_collapsed;
            rows.push(ProjectsTreeRow::PinnedHeader);
            let mut h = DefaultHasher::new();
            0_u8.hash(&mut h);
            collapsed.hash(&mut h);
            row_keys.push(h.finish());

            if !collapsed {
                for (pinned_ix, entry) in pinned.iter().enumerate() {
                    let is_first = pinned_ix == 0;
                    rows.push(ProjectsTreeRow::PinnedAgent {
                        pinned_ix,
                        is_first_in_section: is_first,
                    });
                    let mut ah = DefaultHasher::new();
                    1_u8.hash(&mut ah);
                    entry.item.dedup_key.hash(&mut ah);
                    is_first.hash(&mut ah);
                    row_keys.push(ah.finish());

                    if item_subagents_expanded(
                        &entry.item,
                        &self.projects_panel.expanded_subagent_parents,
                        search_query_lower,
                    ) {
                        for (sub_ix, sub) in entry.item.subagents.iter().enumerate() {
                            rows.push(ProjectsTreeRow::PinnedSubagent { pinned_ix, sub_ix });
                            let mut sh = DefaultHasher::new();
                            2_u8.hash(&mut sh);
                            entry.item.dedup_key.hash(&mut sh);
                            sub.session_id.hash(&mut sh);
                            sub_has_subtitle(sub).hash(&mut sh);
                            row_keys.push(sh.finish());
                        }
                    }
                }
            }

            if !groups.is_empty() {
                rows.push(ProjectsTreeRow::PinnedDivider);
                row_keys.push(3_u64);
            }
        }

        for (group_ix, group) in groups.iter().enumerate() {
            let is_first_section = !has_pinned && group_ix == 0;
            rows.push(ProjectsTreeRow::ProjectHeader {
                group_ix,
                is_first_section,
            });
            let mut gh = DefaultHasher::new();
            4_u8.hash(&mut gh);
            group.key.hash(&mut gh);
            is_first_section.hash(&mut gh);
            row_keys.push(gh.finish());

            if group.collapsed {
                continue;
            }

            if group.agents.is_empty() {
                rows.push(ProjectsTreeRow::ProjectEmptyHint { group_ix });
                let mut eh = DefaultHasher::new();
                5_u8.hash(&mut eh);
                group.key.hash(&mut eh);
                row_keys.push(eh.finish());
            } else {
                for (agent_ix, item) in group.agents.iter().enumerate() {
                    let is_first = agent_ix == 0;
                    rows.push(ProjectsTreeRow::ProjectAgent {
                        group_ix,
                        agent_ix,
                        is_first_in_group: is_first,
                    });
                    let mut ah = DefaultHasher::new();
                    6_u8.hash(&mut ah);
                    group.key.hash(&mut ah);
                    item.dedup_key.hash(&mut ah);
                    is_first.hash(&mut ah);
                    row_keys.push(ah.finish());

                    if item_subagents_expanded(
                        item,
                        &self.projects_panel.expanded_subagent_parents,
                        search_query_lower,
                    ) {
                        for (sub_ix, sub) in item.subagents.iter().enumerate() {
                            rows.push(ProjectsTreeRow::ProjectSubagent {
                                group_ix,
                                agent_ix,
                                sub_ix,
                            });
                            let mut sh = DefaultHasher::new();
                            7_u8.hash(&mut sh);
                            group.key.hash(&mut sh);
                            item.dedup_key.hash(&mut sh);
                            sub.session_id.hash(&mut sh);
                            sub_has_subtitle(sub).hash(&mut sh);
                            row_keys.push(sh.finish());
                        }
                    }
                }

                let can_show_less = self
                    .projects_panel
                    .saved_limits
                    .get(&group.key)
                    .copied()
                    .is_some_and(|limit| limit > INITIAL_SAVED_SESSIONS_PER_PROJECT);
                if group.remaining_saved_count > 0 || can_show_less {
                    rows.push(ProjectsTreeRow::ProjectFooter { group_ix });
                    let mut fh = DefaultHasher::new();
                    8_u8.hash(&mut fh);
                    group.key.hash(&mut fh);
                    (group.remaining_saved_count > 0).hash(&mut fh);
                    can_show_less.hash(&mut fh);
                    row_keys.push(fh.finish());
                }
            }
        }

        (rows, row_keys)
    }

    pub(super) fn prepare_projects_panel_for_render(&mut self, cx: &mut Context<Self>) {
        self.promote_ephemeral_pinned_sessions(cx);
        let saved_rev = self.agent_store.read(cx).saved_sessions_revision();
        if saved_rev != self.projects_panel.last_observed_saved_revision {
            self.projects_panel.last_observed_saved_revision = saved_rev;
            self.refresh_projects_saved_sessions(cx);
        }

        let key = self.projects_tree_cache_key(cx);
        let now = now_unix_seconds();
        let minute_bucket = now / 60;
        if let Some(cache) = self.projects_panel.tree_cache.as_mut()
            && cache.key == key
        {
            if cache.subtitle_minute_bucket != minute_bucket {
                refresh_tree_subtitles(
                    &mut cache.pinned,
                    &mut cache.groups,
                    now,
                    self.settings.projects_show_status_text,
                    self.settings.projects_show_working_label,
                    self.settings.projects_show_time,
                );
                cache.subtitle_minute_bucket = minute_bucket;
            }
            return;
        }
        let prev_search = self
            .projects_panel
            .tree_cache
            .as_ref()
            .map(|c| (c.key.search_open, c.key.search_revision));
        let prev_search_changed = prev_search
            .is_some_and(|(open, rev)| open != key.search_open || rev != key.search_revision);
        let prev_layout_fp = self
            .projects_panel
            .tree_cache
            .as_ref()
            .map_or(0, |c| c.layout_fingerprint);
        let prev_row_keys = self
            .projects_panel
            .tree_cache
            .as_ref()
            .map_or_default(|c| c.row_keys.clone());

        let (total_projects, assembled) = self.build_projects_tree_with_count(cx);
        // Auto-expand live sessions the first time they gain subagents (respects manual collapse),
        // keyed by stable `pin_key` so expand state survives running <-> saved transitions.
        for item in assembled
            .pinned
            .iter()
            .map(|p| &p.item)
            .chain(assembled.groups.iter().flat_map(|g| g.agents.iter()))
        {
            if matches!(item.target, ProjectAgentTarget::Running(_))
                && !item.subagents.is_empty()
                && self
                    .projects_panel
                    .auto_expanded_subagent_parents
                    .insert(item.pin_key.to_string())
            {
                self.projects_panel
                    .expanded_subagent_parents
                    .insert(item.pin_key.to_string());
            }
        }
        if self.projects_panel.auto_expanded_subagent_parents.len() > 256
            || self.projects_panel.expanded_subagent_parents.len() > 256
        {
            let live_keys: HashSet<&str> = assembled
                .pinned
                .iter()
                .map(|p| p.item.pin_key.as_ref())
                .chain(
                    assembled
                        .groups
                        .iter()
                        .flat_map(|g| g.agents.iter().map(|i| i.pin_key.as_ref())),
                )
                .collect();
            self.projects_panel
                .expanded_subagent_parents
                .retain(|k| live_keys.contains(k.as_str()));
            self.projects_panel
                .auto_expanded_subagent_parents
                .retain(|k| live_keys.contains(k.as_str()));
        }
        let search_query_lower = if self.projects_panel.search_open {
            let q = self
                .projects_panel
                .search_input
                .read(cx)
                .value()
                .trim()
                .to_lowercase();
            (!q.is_empty()).then_some(q)
        } else {
            None
        };
        let (rows, row_keys) = self.flatten_projects_tree_rows(
            &assembled.pinned,
            &assembled.groups,
            search_query_lower.as_deref(),
        );
        let layout_fingerprint = self.projects_tree_layout_fingerprint();
        let estimated_row_height = self.estimated_projects_row_height();
        for list_state in &self.projects_panel.tree_list_states {
            sync_projects_tree_list_state(
                list_state,
                &prev_row_keys,
                prev_layout_fp,
                prev_search_changed,
                &row_keys,
                layout_fingerprint,
                estimated_row_height,
            );
        }
        self.projects_panel.tree_cache = Some(ProjectsTreeCache {
            key,
            total_projects,
            pinned: assembled.pinned,
            groups: assembled.groups,
            rows,
            row_keys,
            layout_fingerprint,
            subtitle_minute_bucket: minute_bucket,
        });
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn build_projects_tree(&self, cx: &App) -> Vec<ProjectTreeGroup> {
        self.build_projects_tree_with_count(cx).1.groups
    }

    fn build_projects_tree_with_count(&self, cx: &App) -> (usize, AssembledProjectsTree) {
        let query_lower = if self.projects_panel.search_open {
            self.projects_panel
                .search_input
                .read(cx)
                .value()
                .trim()
                .to_lowercase()
        } else {
            String::new()
        };

        let current_local_str = self
            .active_remote_project
            .is_none()
            .then(|| {
                self.project_path
                    .as_ref()
                    .map(|p| p.to_string_lossy().to_string())
            })
            .flatten();
        let current_remote_key = self
            .active_remote_project
            .as_ref()
            .map(crate::remote_acp::RemoteProjectTarget::storage_key);
        let home = cached_home_dir();

        let entries = self.unified_recent_projects("");
        let total_projects = entries.len();
        let mut projects = Vec::with_capacity(total_projects);
        let mut known_local_keys = HashSet::with_capacity(total_projects);
        let mut known_remote_keys = HashSet::new();
        let mut remote_expanded_to_key: HashMap<(String, String), String> = HashMap::new();

        for entry in entries {
            match entry {
                UnifiedRecentProject::Local { path, name } => {
                    let is_current = current_local_str.as_deref() == Some(path.as_str());
                    let subtitle = if let Some(h) = home
                        && let Some(rest) = path.strip_prefix(h)
                    {
                        format!("~{rest}")
                    } else {
                        path.clone()
                    };
                    known_local_keys.insert(path.clone());
                    projects.push(ProjectTreeSeed {
                        key: path.clone(),
                        name,
                        subtitle,
                        is_current,
                        kind: ProjectNodeKind::Local { path },
                    });
                }
                UnifiedRecentProject::Remote {
                    host_id,
                    host_name,
                    remote_path,
                    storage_key,
                    name,
                    ..
                } => {
                    let is_current = current_remote_key.as_deref() == Some(storage_key.as_str());
                    let is_connected = self.is_remote_host_connected(&host_id);
                    let subtitle = format!("{host_name}:{remote_path}");
                    let remote_home = self
                        .remote_host_meta
                        .get(&host_id)
                        .and_then(|m| m.remote_home.as_deref());
                    let expanded = expand_remote_tilde(&remote_path, remote_home);
                    remote_expanded_to_key
                        .entry((host_id.clone(), expanded))
                        .or_insert_with(|| storage_key.clone());
                    known_remote_keys.insert(storage_key.clone());
                    projects.push(ProjectTreeSeed {
                        key: storage_key.clone(),
                        name,
                        subtitle,
                        is_current,
                        kind: ProjectNodeKind::Remote {
                            host_id,
                            host_name,
                            remote_path,
                            storage_key,
                            is_connected,
                        },
                    });
                }
            }
        }

        let worktree_map: HashMap<&Path, Option<&str>> =
            if current_local_str.is_some() && !self.branch_popover.metadata.worktrees.is_empty() {
                self.branch_popover
                    .metadata
                    .worktrees
                    .iter()
                    .map(|wt| {
                        (
                            wt.path.as_path(),
                            (!wt.is_main).then_some(wt.branch.as_str()),
                        )
                    })
                    .collect()
            } else {
                HashMap::new()
            };

        let store_ref = self.agent_store.read(cx);
        let now = now_unix_seconds();

        let mut running_sessions = Vec::with_capacity(store_ref.sessions().len());
        for sess in store_ref.sessions() {
            let raw_cwd = sess.cwd.to_string_lossy();
            let (project_key, worktree_branch, is_remote, host_label) =
                if let Some(ref hid) = sess.remote_host_id {
                    let Some(resolved) = self.resolve_remote_project_key_fast(
                        hid,
                        raw_cwd.as_ref(),
                        &known_remote_keys,
                        &remote_expanded_to_key,
                    ) else {
                        continue;
                    };
                    let host = sess
                        .remote_host_label
                        .as_ref()
                        .map(ToString::to_string)
                        .or_else(|| store_ref.remote_host_label(hid).map(str::to_string));
                    (resolved, None, true, host)
                } else {
                    let Some((key, branch)) = Self::resolve_local_project_key_and_branch(
                        raw_cwd.as_ref(),
                        &known_local_keys,
                        current_local_str.as_deref(),
                        &worktree_map,
                    ) else {
                        continue;
                    };
                    (key, branch, false, None)
                };

            let is_currently_viewed = PanelId::ALL.iter().any(|&pid| {
                self.workspace.panel(pid).visible
                    && self.workspace.panel(pid).content == Some(PanelContent::Agent)
                    && self.slots[pid].agent.as_ref().is_some_and(|ap| {
                        let ap_ref = ap.read(cx);
                        ap_ref.active_session_id() == Some(sess.id)
                            && ap_ref.active_subagent_id().is_none()
                    })
            });
            let status = if sess.needs_attention(cx) {
                ProjectAgentStatus::NeedsApproval
            } else if let Some(attempt) = sess.reconnecting_attempt(cx) {
                ProjectAgentStatus::Reconnecting(attempt)
            } else if sess.connecting_tick(cx).is_some() {
                ProjectAgentStatus::Connecting
            } else if sess.is_streaming(cx) || sess.has_running_subagents(cx) {
                ProjectAgentStatus::Streaming
            } else if sess.last_turn_outcome() == Some(AgentTurnOutcome::Failed) {
                ProjectAgentStatus::Error
            } else if sess.last_turn_outcome() == Some(AgentTurnOutcome::Finished)
                && sess.has_unread_turn()
                && !is_currently_viewed
            {
                ProjectAgentStatus::FinishedUnread
            } else {
                ProjectAgentStatus::Live
            };
            let subagents = sess.subagent_summaries(cx);

            let (model_session_id, has_turn) = {
                let model = &sess.chat.read(cx).model;
                (
                    model.session_id.0.to_string(),
                    model.non_loading_item_count() > 0,
                )
            };
            let last_turn_at = if has_turn { sess.updated_at } else { 0 };
            let sort_at = sess.updated_at;
            running_sessions.push(RunningSessionSeed {
                id: sess.id,
                persistent_id: sess.persistent_id.clone(),
                model_session_id,
                project_key,
                worktree_branch,
                agent_name: sess.agent_name.to_string(),
                profile: normalize_profile(&sess.profile),
                role_name: sess.role_name.as_ref().map(ToString::to_string),
                title: sess.title(cx).to_string(),
                status,
                is_remote,
                host_label,
                last_turn_at,
                streaming_started_at: sess.streaming_started_at(),
                sort_at,
                activity_seq: sess.activity_seq(),
                subagents,
            });
        }

        let cached_saved: &[SavedAgentSession] = if self.projects_panel.saved_sessions_loaded
            || !self.projects_panel.saved_sessions_cache.is_empty()
        {
            &self.projects_panel.saved_sessions_cache
        } else {
            store_ref.saved_sessions()
        };

        let mut remote_active_iter = store_ref.remote_active_sessions().peekable();
        let saved_by_id: HashMap<&str, &SavedAgentSession> = if remote_active_iter.peek().is_some()
        {
            cached_saved.iter().map(|s| (s.id.as_str(), s)).collect()
        } else {
            HashMap::new()
        };

        let mut remote_live_sessions = Vec::new();
        for info in remote_active_iter {
            let project_key = if known_remote_keys.contains(&info.storage_key) {
                info.storage_key.clone()
            } else if let Some(resolved) = self.resolve_remote_project_key_fast(
                &info.host_id,
                &info.remote_cwd,
                &known_remote_keys,
                &remote_expanded_to_key,
            ) {
                resolved
            } else {
                continue;
            };
            let saved_meta = saved_by_id
                .get(info.session_id.as_str())
                .copied()
                .or_else(|| store_ref.saved_session_meta(&info.session_id));
            let (agent_name, profile) =
                store_ref.resolve_remote_agent_label_with_meta(info, saved_meta);
            let title = store_ref
                .custom_title_for(&info.session_id)
                .map(str::to_string)
                .or_else(|| saved_meta.and_then(|m| clean_saved_session_title(&m.title)))
                .unwrap_or_else(|| {
                    let short_id: String = info.session_id.chars().take(8).collect();
                    format!("{agent_name} · {short_id}")
                });
            let status = if info.status == RemoteSessionLiveStatus::NeedsAttention
                || info.pending_permissions > 0
            {
                ProjectAgentStatus::NeedsApproval
            } else if info.status == RemoteSessionLiveStatus::Connecting {
                ProjectAgentStatus::Connecting
            } else if info.status == RemoteSessionLiveStatus::Streaming {
                ProjectAgentStatus::Streaming
            } else {
                ProjectAgentStatus::Live
            };
            let host_label = if info.host_label.is_empty() {
                Some(info.host_id.clone())
            } else {
                Some(info.host_label.clone())
            };
            let last_turn_at = saved_meta.map_or(0, |m| m.updated_at);
            let sort_at = if info.status.is_busy() || info.pending_permissions > 0 {
                saved_meta.map_or(now, |m| m.updated_at)
            } else {
                last_turn_at
            };
            remote_live_sessions.push(RemoteLiveSeed {
                info: info.clone(),
                project_key,
                agent_name,
                profile,
                role_name: saved_meta.and_then(|m| m.role_name.clone()),
                title,
                status,
                host_label,
                last_turn_at,
                sort_at,
                subagents: saved_meta.map_or_default(|m| m.subagents.clone()),
            });
        }

        let mut saved_seeds = Vec::with_capacity(cached_saved.len());
        for saved in cached_saved {
            let (project_key, worktree_branch, host_label) =
                if let Some(ref hid) = saved.remote_host_id {
                    let Some(resolved) = self.resolve_remote_project_key_fast(
                        hid,
                        &saved.cwd,
                        &known_remote_keys,
                        &remote_expanded_to_key,
                    ) else {
                        continue;
                    };
                    let host = store_ref.remote_host_label(hid).map(str::to_string);
                    (resolved, None, host)
                } else if let Some((hid, r_cwd)) = parse_remote_storage_key(&saved.cwd) {
                    let Some(resolved) = self.resolve_remote_project_key_fast(
                        &hid,
                        &r_cwd,
                        &known_remote_keys,
                        &remote_expanded_to_key,
                    ) else {
                        continue;
                    };
                    let host = store_ref.remote_host_label(&hid).map(str::to_string);
                    (resolved, None, host)
                } else {
                    let Some((key, branch)) = Self::resolve_local_project_key_and_branch(
                        &saved.cwd,
                        &known_local_keys,
                        current_local_str.as_deref(),
                        &worktree_map,
                    ) else {
                        continue;
                    };
                    (key, branch, None)
                };

            saved_seeds.push(SavedSessionSeed {
                saved,
                project_key,
                worktree_branch,
                host_label,
            });
        }

        let mut assembled = assemble_projects_tree_with_pinned(
            projects,
            running_sessions,
            remote_live_sessions,
            saved_seeds,
            &self.projects_panel.collapsed_projects,
            &self.projects_panel.saved_limits,
            &self.projects_panel.pinned_sessions,
            &self.projects_panel.project_order,
            &query_lower,
            self.settings.projects_sort_active_first,
        );
        refresh_tree_subtitles(
            &mut assembled.pinned,
            &mut assembled.groups,
            now,
            self.settings.projects_show_status_text,
            self.settings.projects_show_working_label,
            self.settings.projects_show_time,
        );
        (total_projects, assembled)
    }

    pub(super) fn cycle_agent_session(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.agent_store.read(cx).sessions().is_empty() {
            return;
        }
        let panel_id = self.ensure_agent_panel_visible(cx);
        let Some(agent_panel) = self.slots[panel_id].agent.clone() else {
            return;
        };
        let active_id = agent_panel.update(cx, |panel, cx| {
            if forward {
                panel.next_session(window, cx);
            } else {
                panel.prev_session(window, cx);
            }
            panel.active_session_id()
        });
        if let Some(sid) = active_id {
            self.agent_store.update(cx, |store, cx| {
                store.mark_session_read(sid, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn restart_project_session(
        &mut self,
        session_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewing_panels: Vec<PanelId> = PanelId::ALL
            .into_iter()
            .filter(|&pid| {
                self.workspace.panel(pid).content == Some(PanelContent::Agent)
                    && self.slots[pid]
                        .agent
                        .as_ref()
                        .is_some_and(|ap| ap.read(cx).active_session_id() == Some(session_id))
            })
            .collect();
        let new_id = self.agent_store.update(cx, |store, cx| {
            store.restart_session(session_id, window, cx)
        });
        if let Some(new_id) = new_id {
            for pid in viewing_panels {
                if let Some(ap) = self.slots[pid].agent.clone() {
                    ap.update(cx, |panel, cx| {
                        panel.open_session(new_id, window, cx);
                    });
                }
            }
        }
        self.projects_panel.hovered_agent_row = None;
        self.projects_panel.ui_revision = self.projects_panel.ui_revision.wrapping_add(1);
        cx.notify();
    }

    pub(super) fn render_projects_header_extra(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let project_count = self.projects_panel.tree_cache.as_ref().map_or_else(
            || self.project_popover.recent_projects.len() + self.remote_projects.len(),
            |c| c.total_projects,
        );
        let can_cycle = self.agent_store.read(cx).sessions().len() > 1;
        let cycle_color = if can_cycle {
            theme.gutter_foreground
        } else {
            theme.gutter_foreground.alpha(0.35)
        };
        let search_color = if self.projects_panel.search_open {
            theme.accent
        } else {
            theme.gutter_foreground
        };
        let settings_color = if self
            .projects_panel
            .settings_popup
            .as_ref()
            .is_some_and(|p| p.panel == panel_id)
        {
            theme.accent
        } else {
            theme.gutter_foreground
        };

        div()
            .id(("projects-header-extra", panel_id.index()))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_projects_settings_popup(panel_id, ev.position, window, cx);
                }),
            )
            .child(if self.settings.projects_show_project_count {
                div()
                    .text_xs()
                    .text_color(theme.gutter_foreground)
                    .child(project_count.to_string())
            } else {
                div()
            })
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        IconButton::new(
                            ("projects-prev-session", panel_id.index()),
                            Icon::ChevronLeft,
                            cycle_color,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.cycle_agent_session(false, window, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(20.0, 22.0, 5.0)
                        .tooltip(
                            if cfg!(target_os = "macos") {
                                "Previous session (⌘⇧.)"
                            } else {
                                "Previous session (Ctrl+Shift+.)"
                            },
                            theme,
                        ),
                    )
                    .child(
                        IconButton::new(
                            ("projects-next-session", panel_id.index()),
                            Icon::ChevronRight,
                            cycle_color,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.cycle_agent_session(true, window, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(20.0, 22.0, 5.0)
                        .tooltip(
                            if cfg!(target_os = "macos") {
                                "Next session (⌘.)"
                            } else {
                                "Next session (Ctrl+.)"
                            },
                            theme,
                        ),
                    )
                    .child(
                        IconButton::new(
                            ("projects-collapse-all", panel_id.index()),
                            Icon::CollapseAll,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(|this, _, _, cx| {
                                this.toggle_collapse_all_projects(cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0)
                        .tooltip("Collapse / Expand all", theme),
                    )
                    .child(
                        IconButton::new(
                            ("projects-search", panel_id.index()),
                            Icon::Search,
                            search_color,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.toggle_projects_search(window, cx);
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0)
                        .tooltip("Filter projects & agents", theme),
                    )
                    .child(
                        IconButton::new(
                            ("projects-panel-settings", panel_id.index()),
                            Icon::Settings,
                            settings_color,
                            theme,
                            cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                                if this
                                    .projects_panel
                                    .settings_popup
                                    .as_ref()
                                    .is_some_and(|p| p.panel == panel_id)
                                {
                                    this.close_projects_settings_popup(cx);
                                } else {
                                    let pos = ev.position();
                                    this.open_projects_settings_popup(
                                        panel_id,
                                        gpui::point(pos.x, pos.y + px(14.0)),
                                        window,
                                        cx,
                                    );
                                }
                            }),
                        )
                        .icon_size(13.0)
                        .frame(22.0, 22.0, 5.0)
                        .tooltip("Projects panel settings", theme),
                    )
                    .child(
                        IconButton::new(
                            ("projects-open-folder", panel_id.index()),
                            Icon::Plus,
                            theme.gutter_foreground,
                            theme,
                            cx.listener(|this, _, window, cx| {
                                this.open_project_popover(
                                    super::remote::ProjectPopoverTab::Local,
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .icon_size(13.5)
                        .frame(22.0, 22.0, 5.0)
                        .tooltip("Open Project…", theme),
                    ),
            )
    }

    fn render_projects_search_bar(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        if !self.projects_panel.search_open {
            return None;
        }
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.22);
        Some(
            div()
                .w_full()
                .px_2()
                .py_1p5()
                .border_b_1()
                .border_color(border_color)
                .child(
                    div()
                        .w_full()
                        .h(px(28.0))
                        .px_2()
                        .rounded(px(6.0))
                        .bg(theme.row_alt_bg())
                        .border_1()
                        .border_color(border_color)
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .child(crate::icons::render_icon(
                            Icon::Search,
                            12.0,
                            theme.gutter_foreground,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.projects_panel.search_input.clone()),
                        )
                        .child(
                            IconButton::new(
                                ("projects-search-close", panel_id.index()),
                                Icon::Close,
                                theme.fold_placeholder_foreground,
                                theme,
                                cx.listener(|this, _, window, cx| {
                                    this.toggle_projects_search(window, cx);
                                }),
                            )
                            .icon_size(11.0)
                            .frame(18.0, 18.0, 4.0),
                        ),
                ),
        )
    }

    pub(super) fn render_projects_panel(
        &self,
        panel_id: PanelId,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let is_empty = self
            .projects_panel
            .tree_cache
            .as_ref()
            .is_none_or(|cache| cache.rows.is_empty());
        let search_bar = self.render_projects_search_bar(panel_id, cx);
        let is_query_empty = !self.projects_panel.search_open
            || self
                .projects_panel
                .search_input
                .read(cx)
                .value()
                .trim()
                .is_empty();

        let body = if is_empty {
            let msg = if is_query_empty {
                "No projects yet"
            } else {
                "No matching projects or agents"
            };
            div()
                .flex_1()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .px_4()
                .child(crate::icons::render_icon(
                    Icon::FolderOpen,
                    28.0,
                    theme.gutter_foreground.alpha(0.45),
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.gutter_foreground)
                        .child(msg),
                )
                .when(is_query_empty, |empty| {
                    let has_conversations = self.conversations_path.is_some();
                    empty.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .when(has_conversations, |row| {
                                row.child(
                                    div()
                                        .id(("projects-empty-conversations", panel_id.index()))
                                        .px_2p5()
                                        .py_1()
                                        .rounded(px(6.0))
                                        .bg(theme.accent.alpha(0.16))
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.accent)
                                        .cursor(CursorStyle::PointingHand)
                                        .hover(|s| s.bg(theme.accent.alpha(0.24)))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.open_conversations(cx);
                                        }))
                                        .child("Open Conversations"),
                                )
                            })
                            .child(
                                div()
                                    .id(("projects-empty-open", panel_id.index()))
                                    .px_2p5()
                                    .py_1()
                                    .rounded(px(6.0))
                                    .bg(if has_conversations {
                                        theme.row_alt_bg()
                                    } else {
                                        theme.accent.alpha(0.14)
                                    })
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(if has_conversations {
                                        theme.foreground
                                    } else {
                                        theme.accent
                                    })
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(|s| {
                                        if has_conversations {
                                            s.bg(theme.button_hover_bg())
                                        } else {
                                            s.bg(theme.accent.alpha(0.22))
                                        }
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_project_popover(
                                            super::remote::ProjectPopoverTab::Local,
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child("Open Project…"),
                            ),
                    )
                })
                .into_any_element()
        } else {
            let active_agent_views: [Option<(usize, Option<String>)>; 3] = PanelId::ALL.map(|id| {
                (self.workspace.panel(id).visible
                    && self.workspace.panel(id).content == Some(PanelContent::Agent))
                .then(|| {
                    self.slots[id].agent.as_ref().and_then(|ap| {
                        let ap_ref = ap.read(cx);
                        let sid = ap_ref.active_session_id()?;
                        let sub = ap_ref.active_subagent_id().map(ToString::to_string);
                        Some((sid, sub))
                    })
                })
                .flatten()
            });
            let suppress_hover = self.projects_panel.suppress_hover_on_scroll;
            let search_query_lower = if self.projects_panel.search_open {
                let q = self
                    .projects_panel
                    .search_input
                    .read(cx)
                    .value()
                    .trim()
                    .to_lowercase();
                (!q.is_empty()).then_some(q)
            } else {
                None
            };
            let list_state = self.projects_panel.tree_list_states[panel_id.index()].clone();
            let scroll_width = f32::from(list_state.viewport_bounds().size.width);
            let render_ctx = std::rc::Rc::new(ProjectsTreeRenderContext {
                panel_id,
                is_query_empty,
                search_query_lower,
                active_agent_views,
                suppress_hover,
                scroll_width,
                now: now_unix_seconds(),
            });
            let app_entity = cx.entity().clone();
            let app_entity_for_bar = app_entity.clone();
            let list_state_for_bar = list_state.clone();
            let list_state_for_scroll = list_state.clone();

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    div()
                        .id(("projects-tree-scroll", panel_id.index()))
                        .debug_selector(|| "projects-tree-scroll".to_string())
                        .size_full()
                        .on_scroll(cx.listener(|this, _, _, cx| {
                            if !this.projects_panel.suppress_hover_on_scroll
                                || this.projects_panel.hovered_agent_row.is_some()
                            {
                                this.projects_panel.suppress_hover_on_scroll = true;
                                this.projects_panel.hovered_agent_row = None;
                                cx.notify();
                            }
                        }))
                        .on_mouse_move(cx.listener(|this, _, _, cx| {
                            if this.projects_panel.suppress_hover_on_scroll {
                                this.projects_panel.suppress_hover_on_scroll = false;
                                cx.notify();
                            }
                        }))
                        .child(
                            gpui::list(list_state, move |ix, _window, cx| {
                                let render_ctx = std::rc::Rc::clone(&render_ctx);
                                app_entity.update(cx, |this, cx| {
                                    this.render_projects_virtual_row(ix, &render_ctx, cx)
                                })
                            })
                            .size_full()
                            .px_1p5()
                            .py_1p5(),
                        ),
                )
                .child(
                    OverlayScrollbar::custom(
                        ("projects-panel-scrollbar", panel_id.index()),
                        theme.foreground.alpha(0.30).into(),
                        move || {
                            let max_y = list_state_for_bar.max_offset_for_scrollbar().y.max(px(0.));
                            let raw_y = -list_state_for_bar.scroll_px_offset_for_scrollbar().y;
                            let cur_y = if f32::from(raw_y).is_finite() {
                                raw_y.clamp(px(0.), max_y)
                            } else {
                                px(0.)
                            };
                            (f32::from(max_y), f32::from(cur_y))
                        },
                    )
                    .on_scroll(move |next_y, _window, cx| {
                        let max_y = list_state_for_scroll
                            .max_offset_for_scrollbar()
                            .y
                            .max(px(0.));
                        let target_y = if next_y >= f32::from(max_y) - 0.5 {
                            px(-1_000_000.)
                        } else {
                            px(-next_y)
                        };
                        list_state_for_scroll.set_offset_from_scrollbar(point(px(0.), target_y));
                        cx.notify(app_entity_for_bar.entity_id());
                    }),
                )
                .into_any_element()
        };

        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(theme.panel_bg())
            .when_some(search_bar, gpui::ParentElement::child)
            .child(body)
    }

    fn render_projects_virtual_row(
        &self,
        ix: usize,
        ctx: &ProjectsTreeRenderContext,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(cache) = self.projects_panel.tree_cache.as_ref() else {
            return div().into_any_element();
        };
        let Some(row) = cache.rows.get(ix) else {
            return div().into_any_element();
        };
        let row_gap = self
            .settings
            .projects_row_gap
            .clamp(MIN_PROJECTS_ROW_GAP, MAX_PROJECTS_ROW_GAP);

        match *row {
            ProjectsTreeRow::PinnedHeader => self
                .render_pinned_header_row(
                    ctx.panel_id,
                    cache.pinned.len(),
                    ctx.is_query_empty,
                    ctx.suppress_hover,
                    cx,
                )
                .into_any_element(),
            ProjectsTreeRow::PinnedAgent {
                pinned_ix,
                is_first_in_section,
            } => {
                let Some(entry) = cache.pinned.get(pinned_ix) else {
                    return div().into_any_element();
                };
                let row_id = ctx.panel_id.index() * 10_000 + pinned_ix;
                let top_gap = if is_first_in_section { 2.0 } else { row_gap };
                div()
                    .w_full()
                    .pt(px(top_gap))
                    .child(self.render_project_agent_row(
                        row_id,
                        &entry.project_kind,
                        &entry.item,
                        Some(&entry.project_name),
                        true,
                        ctx.search_query_lower.as_deref(),
                        &ctx.active_agent_views,
                        ctx.suppress_hover,
                        ctx.now,
                        cx,
                    ))
                    .into_any_element()
            }
            ProjectsTreeRow::PinnedSubagent { pinned_ix, sub_ix } => {
                let Some(entry) = cache.pinned.get(pinned_ix) else {
                    return div().into_any_element();
                };
                let Some(sub) = entry.item.subagents.get(sub_ix) else {
                    return div().into_any_element();
                };
                let row_id = ctx.panel_id.index() * 10_000 + pinned_ix;
                self.render_project_subagent_row(
                    row_id,
                    sub_ix,
                    &entry.project_kind,
                    &entry.item,
                    sub,
                    true,
                    &ctx.active_agent_views,
                    ctx.suppress_hover,
                    cx,
                )
                .into_any_element()
            }
            ProjectsTreeRow::PinnedDivider => div()
                .w_full()
                .pt(px(6.0))
                .pb(px(2.0))
                .child(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .bg(self.theme.header_border.alpha(0.7)),
                )
                .into_any_element(),
            ProjectsTreeRow::ProjectHeader {
                group_ix,
                is_first_section,
            } => {
                let Some(group) = cache.groups.get(group_ix) else {
                    return div().into_any_element();
                };
                let header = self.render_project_header_row(
                    ctx.panel_id,
                    group_ix,
                    group,
                    ctx.search_query_lower.as_deref(),
                    ctx.suppress_hover,
                    ctx.scroll_width,
                    cx,
                );
                if is_first_section {
                    header.into_any_element()
                } else {
                    div().w_full().pt(px(4.0)).child(header).into_any_element()
                }
            }
            ProjectsTreeRow::ProjectEmptyHint { .. } => div()
                .w_full()
                .pt(px(2.0))
                .pl(px(28.0))
                .pr(px(8.0))
                .py(px(4.0))
                .text_size(aera_ui::rem_px(11.0))
                .text_color(self.theme.gutter_foreground.alpha(0.75))
                .child("No agent sessions yet")
                .into_any_element(),
            ProjectsTreeRow::ProjectAgent {
                group_ix,
                agent_ix,
                is_first_in_group,
            } => {
                let Some(group) = cache.groups.get(group_ix) else {
                    return div().into_any_element();
                };
                let Some(item) = group.agents.get(agent_ix) else {
                    return div().into_any_element();
                };
                let row_id_base = ctx.panel_id.index() * 10_000 + group_ix;
                let top_gap = if is_first_in_group { 2.0 } else { row_gap };
                div()
                    .w_full()
                    .pt(px(top_gap))
                    .child(self.render_project_agent_row(
                        row_id_base * 1000 + agent_ix,
                        &group.kind,
                        item,
                        None,
                        false,
                        ctx.search_query_lower.as_deref(),
                        &ctx.active_agent_views,
                        ctx.suppress_hover,
                        ctx.now,
                        cx,
                    ))
                    .into_any_element()
            }
            ProjectsTreeRow::ProjectSubagent {
                group_ix,
                agent_ix,
                sub_ix,
            } => {
                let Some(group) = cache.groups.get(group_ix) else {
                    return div().into_any_element();
                };
                let Some(item) = group.agents.get(agent_ix) else {
                    return div().into_any_element();
                };
                let Some(sub) = item.subagents.get(sub_ix) else {
                    return div().into_any_element();
                };
                let row_id_base = ctx.panel_id.index() * 10_000 + group_ix;
                self.render_project_subagent_row(
                    row_id_base * 1000 + agent_ix,
                    sub_ix,
                    &group.kind,
                    item,
                    sub,
                    false,
                    &ctx.active_agent_views,
                    ctx.suppress_hover,
                    cx,
                )
                .into_any_element()
            }
            ProjectsTreeRow::ProjectFooter { group_ix } => {
                let Some(group) = cache.groups.get(group_ix) else {
                    return div().into_any_element();
                };
                self.render_project_footer_row(
                    ctx.panel_id,
                    group_ix,
                    group,
                    row_gap,
                    ctx.suppress_hover,
                    cx,
                )
                .into_any_element()
            }
        }
    }

    fn render_pinned_header_row(
        &self,
        panel_id: PanelId,
        pinned_count: usize,
        is_query_empty: bool,
        suppress_hover: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let collapsed = is_query_empty && self.projects_panel.pinned_collapsed;
        let chevron = if collapsed {
            Icon::ChevronRight
        } else {
            Icon::ChevronDown
        };

        div()
            .id(("projects-pinned-header", panel_id.index()))
            .debug_selector(|| "projects-pinned-header".to_string())
            .group("projects-pinned-header")
            .w_full()
            .px(px(6.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .when(!suppress_hover, |el| {
                el.hover(|s| s.bg(theme.button_hover_bg().alpha(0.6)))
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_pinned_section_collapsed(cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .w(px(18.0))
                            .h(px(18.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(crate::icons::render_icon(
                                Icon::Pin,
                                12.5,
                                theme.accent.alpha(0.9),
                            )),
                    )
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(
                                self.settings
                                    .projects_font_size
                                    .clamp(MIN_PROJECTS_FONT_SIZE, MAX_PROJECTS_FONT_SIZE),
                            ))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.foreground.alpha(0.92))
                            .child("Pinned"),
                    )
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(
                                (self
                                    .settings
                                    .projects_font_size
                                    .clamp(MIN_PROJECTS_FONT_SIZE, MAX_PROJECTS_FONT_SIZE)
                                    - 2.0)
                                    .clamp(8.0, 18.0),
                            ))
                            .text_color(theme.gutter_foreground)
                            .child(pinned_count.to_string()),
                    ),
            )
            .child(
                div()
                    .w(px(18.0))
                    .h(px(18.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(0.7)
                    .when(!suppress_hover, |el| {
                        el.group_hover("projects-pinned-header", |s| s.opacity(1.0))
                    })
                    .child(crate::icons::render_icon(
                        chevron,
                        11.0,
                        theme.gutter_foreground,
                    )),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_project_header_row(
        &self,
        panel_id: PanelId,
        group_ix: usize,
        group: &ProjectTreeGroup,
        search_query_lower: Option<&str>,
        suppress_hover: bool,
        scroll_w: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let row_id_base = panel_id.index() * 10_000 + group_ix;
        let key_for_toggle = group.key.clone();
        let key_for_menu = group.key.clone();
        let kind_for_menu = Arc::clone(&group.kind);
        let kind_for_new = Arc::clone(&group.kind);
        let is_conversations = self.is_conversations_str(&group.key);
        let folder_icon_style = self.settings.projects_folder_icon;
        let folder_icon_on_right =
            self.settings.projects_folder_icon_position == ProjectsAvatarPosition::Right;
        let show_project_path = self.settings.projects_show_project_path;
        let font_size = self
            .settings
            .projects_font_size
            .clamp(MIN_PROJECTS_FONT_SIZE, MAX_PROJECTS_FONT_SIZE);
        let sub_font_size = (font_size - 2.0).clamp(8.0, 18.0);
        let badge_font_size = (font_size - 3.0).clamp(7.5, 16.0);
        let single_line_h = (font_size + 2.0).max(12.0);
        let folder_icon: Option<(Icon, f32)> = if is_conversations {
            Some((Icon::Agent, 14.0))
        } else {
            match folder_icon_style {
                ProjectsFolderIconStyle::Folder => {
                    if group.collapsed {
                        Some((Icon::Folder, 14.0))
                    } else {
                        Some((Icon::FolderOpen, 14.0))
                    }
                }
                ProjectsFolderIconStyle::Chevron => {
                    if group.collapsed {
                        Some((Icon::ChevronRight, 12.0))
                    } else {
                        Some((Icon::ChevronDown, 12.0))
                    }
                }
                ProjectsFolderIconStyle::Hidden => None,
            }
        };
        let (left_folder_icon, right_folder_icon) = if folder_icon_on_right {
            (None, folder_icon)
        } else {
            (folder_icon, None)
        };
        let folder_icon_color = theme.gutter_foreground;
        let remote_status_color = match group.kind.as_ref() {
            ProjectNodeKind::Remote { host_id, .. } => self.remote_host_status_color(host_id),
            ProjectNodeKind::Local { .. } => None,
        };
        let remote_host_name = match group.kind.as_ref() {
            ProjectNodeKind::Remote { host_name, .. } => Some(host_name.clone()),
            ProjectNodeKind::Local { .. } => None,
        };

        let drag_enabled = search_query_lower.is_none();
        let accent = theme.accent;

        div()
            .id(("project-tree-row", row_id_base))
            .debug_selector(move || format!("project-tree-row-{group_ix}"))
            .group("project-tree-row")
            .w_full()
            .when(left_folder_icon.is_some(), |el| el.pl(px(0.0)).pr(px(6.0)))
            .when(left_folder_icon.is_none(), |el| el.px(px(6.0)))
            .py(px(if show_project_path { 5.0 } else { 4.0 }))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .when(drag_enabled, |el| {
                let ui_zoom = if self.settings.ui_zoom.is_finite() {
                    self.settings.ui_zoom.clamp(0.5, 4.0)
                } else {
                    1.0
                };
                let row_pad_x = 6.0 * ui_zoom;
                let row_width = if scroll_w.is_finite() && scroll_w > 0.0 {
                    (scroll_w - row_pad_x * 2.0).max(120.0)
                } else {
                    240.0
                };
                let drag_key = SharedString::from(group.key.clone());
                let drag_payload = DraggedProject {
                    key: drag_key.clone(),
                    name: group.name.clone(),
                    subtitle: group.subtitle.clone(),
                    show_subtitle: show_project_path,
                    index: group_ix,
                    row_width,
                    icon: folder_icon,
                    icon_on_right: folder_icon_on_right,
                    font_size,
                    sub_font_size,
                    badge_font_size,
                    single_line_h,
                    remote_status_color,
                    remote_host_name: remote_host_name.clone().map(SharedString::from),
                };
                let can_drop_key = drag_key.clone();
                let drag_over_key = drag_key.clone();
                let drop_target_key = drag_key;
                el.on_drag(drag_payload, move |dragged, _, _, cx| {
                    cx.new(|_| DraggedProjectPreview {
                        project: dragged.clone(),
                        theme,
                    })
                })
                .can_drop(move |dragged, _, _| {
                    dragged
                        .downcast_ref::<DraggedProject>()
                        .is_some_and(|d| d.key != can_drop_key)
                })
                .drag_over::<DraggedProject>(move |style, dragged, _, _| {
                    if dragged.key == drag_over_key {
                        style
                    } else if dragged.index > group_ix {
                        style.border_t_2().border_color(accent.alpha(0.85))
                    } else {
                        style.border_b_2().border_color(accent.alpha(0.85))
                    }
                })
                .on_drop(cx.listener(
                    move |this, dragged: &DraggedProject, _, cx| {
                        this.reorder_project_in_tree(&dragged.key, &drop_target_key, cx);
                    },
                ))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_project_collapsed(&key_for_toggle, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_project_context_menu(
                        Arc::clone(&kind_for_menu),
                        key_for_menu.clone(),
                        ev.position,
                        window,
                        cx,
                    );
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .when_some(left_folder_icon, |row, (icon, icon_size)| {
                        row.child(
                            div()
                                .w(aera_ui::rem_px(22.0))
                                .h(aera_ui::rem_px(18.0))
                                .rounded(px(4.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(0.75)
                                .when(!suppress_hover, |el| {
                                    el.group_hover("project-tree-row", |s| s.opacity(1.0))
                                })
                                .child(crate::icons::render_icon(
                                    icon,
                                    icon_size,
                                    folder_icon_color,
                                )),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .justify_center()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_size(aera_ui::rem_px(font_size))
                                            .when(!show_project_path, |el| {
                                                el.line_height(aera_ui::rem_px(single_line_h))
                                            })
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(if group.is_current {
                                                theme.foreground
                                            } else {
                                                theme.foreground.alpha(0.92)
                                            })
                                            .overflow_hidden()
                                            .text_overflow(gpui::TextOverflow::Truncate(
                                                SharedString::new_static("…"),
                                            ))
                                            .whitespace_nowrap()
                                            .child(group.name.clone()),
                                    )
                                    .when_some(remote_status_color, |el, dot_color| {
                                        el.child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .flex_shrink_0()
                                                .rounded_full()
                                                .bg(dot_color),
                                        )
                                    })
                                    .when_some(remote_host_name, |el, host_name| {
                                        el.child(
                                            div()
                                                .px(px(4.0))
                                                .rounded(px(3.0))
                                                .bg(theme.accent.alpha(0.14))
                                                .text_size(aera_ui::rem_px(badge_font_size))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.accent)
                                                .flex_shrink_0()
                                                .child("SSH"),
                                        )
                                        .when(
                                            !host_name.is_empty(),
                                            |el| {
                                                el.child(
                                                    div()
                                                        .px(px(4.0))
                                                        .rounded(px(3.0))
                                                        .bg(theme.accent.alpha(0.14))
                                                        .text_size(aera_ui::rem_px(badge_font_size))
                                                        .font_weight(gpui::FontWeight::MEDIUM)
                                                        .text_color(theme.accent)
                                                        .flex_shrink_0()
                                                        .child(host_name),
                                                )
                                            },
                                        )
                                    }),
                            )
                            .when(show_project_path, |col| {
                                col.child(
                                    div()
                                        .text_size(aera_ui::rem_px(sub_font_size))
                                        .text_color(theme.gutter_foreground)
                                        .overflow_hidden()
                                        .text_overflow(gpui::TextOverflow::Truncate(
                                            SharedString::new_static("…"),
                                        ))
                                        .whitespace_nowrap()
                                        .child(group.subtitle.clone()),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id(("project-new-agent", row_id_base))
                            .w(px(20.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(0.0)
                            .when(!suppress_hover, |el| {
                                el.group_hover("project-tree-row", |s| s.opacity(1.0))
                                    .hover(|s| s.bg(theme.button_hover_bg()))
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.start_new_agent_in_project(&kind_for_new, window, cx);
                            }))
                            .child(crate::icons::render_icon(
                                Icon::Plus,
                                12.0,
                                theme.gutter_foreground,
                            )),
                    )
                    .when_some(right_folder_icon, |row, (icon, icon_size)| {
                        row.child(
                            div()
                                .w(px(18.0))
                                .h(px(18.0))
                                .rounded(px(4.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(0.75)
                                .when(!suppress_hover, |el| {
                                    el.group_hover("project-tree-row", |s| s.opacity(1.0))
                                })
                                .child(crate::icons::render_icon(
                                    icon,
                                    icon_size,
                                    folder_icon_color,
                                )),
                        )
                    }),
            )
    }

    fn render_project_footer_row(
        &self,
        panel_id: PanelId,
        group_ix: usize,
        group: &ProjectTreeGroup,
        row_gap: f32,
        suppress_hover: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let row_id_base = panel_id.index() * 10_000 + group_ix;
        let shown_count = group.agents.len();
        let remaining = group.remaining_saved_count;
        let can_show_less = self
            .projects_panel
            .saved_limits
            .get(&group.key)
            .copied()
            .is_some_and(|limit| limit > INITIAL_SAVED_SESSIONS_PER_PROJECT);
        let font_size = self
            .settings
            .projects_font_size
            .clamp(MIN_PROJECTS_FONT_SIZE, MAX_PROJECTS_FONT_SIZE);
        let footer_font_size = (font_size - 1.5).clamp(8.5, 18.0);
        let footer_ml = if self.settings.projects_folder_icon == ProjectsFolderIconStyle::Hidden {
            6.0
        } else {
            20.0
        };
        let key_for_more = group.key.clone();
        let key_for_less = group.key.clone();
        div().w_full().pt(px(row_gap)).child(
            div()
                .ml(px(footer_ml))
                .flex()
                .items_center()
                .gap(px(6.0))
                .when(remaining > 0, |row| {
                    row.child(
                        div()
                            .id(("project-show-more", row_id_base))
                            .px(px(6.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .cursor(if suppress_hover {
                                CursorStyle::Arrow
                            } else {
                                CursorStyle::PointingHand
                            })
                            .text_size(aera_ui::rem_px(footer_font_size))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.gutter_foreground)
                            .when(!suppress_hover, |el| {
                                el.hover(move |s| {
                                    s.bg(theme.button_hover_bg().alpha(0.55))
                                        .text_color(theme.accent)
                                })
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.show_more_saved_sessions(&key_for_more, shown_count, cx);
                            }))
                            .child(crate::icons::render_icon(
                                Icon::ChevronDown,
                                11.0,
                                theme.gutter_foreground,
                            ))
                            .child(format!("{remaining} left")),
                    )
                })
                .when(can_show_less, |row| {
                    row.child(
                        div()
                            .id(("project-show-less", row_id_base))
                            .px(px(6.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .cursor(if suppress_hover {
                                CursorStyle::Arrow
                            } else {
                                CursorStyle::PointingHand
                            })
                            .text_size(aera_ui::rem_px(footer_font_size))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.gutter_foreground)
                            .when(!suppress_hover, |el| {
                                el.hover(move |s| {
                                    s.bg(theme.button_hover_bg().alpha(0.55))
                                        .text_color(theme.foreground)
                                })
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.collapse_saved_sessions(&key_for_less, cx);
                            }))
                            .child(crate::icons::render_icon(
                                Icon::ChevronUp,
                                11.0,
                                theme.gutter_foreground,
                            ))
                            .child("Less"),
                    )
                }),
        )
    }

    fn status_color(&self, status: ProjectAgentStatus) -> gpui::Rgba {
        match status {
            ProjectAgentStatus::NeedsApproval | ProjectAgentStatus::Error => {
                self.theme.diff_deleted_gutter
            }
            ProjectAgentStatus::Connecting | ProjectAgentStatus::Reconnecting(_) => {
                self.theme.diff_modified_gutter
            }
            ProjectAgentStatus::Streaming => self.theme.accent,
            ProjectAgentStatus::FinishedUnread | ProjectAgentStatus::Live => {
                self.theme.diff_added_gutter
            }
            ProjectAgentStatus::Saved => self.theme.gutter_foreground.alpha(0.55),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_project_status_indicator(
        row_id: usize,
        orb_identity: u64,
        in_pinned: bool,
        is_subagent: bool,
        status: ProjectAgentStatus,
        dot_color: gpui::Rgba,
        indicator_size: f32,
        indicator_style: ProjectsIndicatorStyle,
        aura_style: AuraStyle,
        aura_transition: AuraTransition,
        aura_fps: AuraFps,
        idle_indicator: ProjectsIdleIndicator,
        chat_theme: &aera_agent_chat::ChatTheme,
        theme: &'static Theme,
    ) -> gpui::AnyElement {
        let use_aura_orb = indicator_style == ProjectsIndicatorStyle::Aura
            && matches!(
                status,
                ProjectAgentStatus::Streaming
                    | ProjectAgentStatus::NeedsApproval
                    | ProjectAgentStatus::FinishedUnread
                    | ProjectAgentStatus::Live
            )
            && !(status == ProjectAgentStatus::Live
                && idle_indicator != ProjectsIdleIndicator::Hidden);
        let indicator: gpui::AnyElement = if use_aura_orb {
            let aura_active = status.has_aura();
            let orb_key = (orb_identity & !(3_u64 << 62))
                | (u64::from(in_pinned) << 62)
                | (u64::from(is_subagent) << 63);
            let show_unread_dot = status == ProjectAgentStatus::FinishedUnread;
            let el = div()
                .relative()
                .w(px(indicator_size))
                .h(px(indicator_size))
                .flex_shrink_0()
                .when(show_unread_dot, |el| {
                    let ember_dia = (14.0 * chat_theme.zoom()).min(indicator_size);
                    el.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(render_agent_aura_ember(
                                ember_dia,
                                dot_color,
                                chat_theme.is_dark,
                            )),
                    )
                })
                .child(render_agent_aura_orb_styled(
                    orb_key,
                    indicator_size,
                    aura_active,
                    aura_style,
                    aura_transition,
                    aura_fps,
                    chat_theme,
                ))
                .into_any_element();
            if status == ProjectAgentStatus::Live {
                // Hidden idle state only stays mounted to let a disperse/fadeout finish cleanly;
                // skip attaching a hover tooltip over an invisible settled slot.
                return el;
            }
            el
        } else {
            let Some(mode) = StatusDotMode::from_status(status, indicator_style, idle_indicator)
            else {
                return div()
                    .w(px(indicator_size))
                    .h(px(indicator_size))
                    .flex_shrink_0()
                    .into_any_element();
            };
            let color = if mode == StatusDotMode::MutedDot {
                theme.gutter_foreground.alpha(0.42)
            } else {
                dot_color
            };
            ProjectStatusDotElement {
                color,
                mode,
                size: indicator_size,
            }
            .into_any_element()
        };
        if let Some(tip) = status.status_tooltip() {
            let dot_id = match (in_pinned, is_subagent) {
                (true, true) => ("pinned-subagent-status-dot", row_id),
                (false, true) => ("project-subagent-status-dot", row_id),
                (true, false) => ("pinned-agent-status-dot", row_id),
                (false, false) => ("project-agent-status-dot", row_id),
            };
            div()
                .id(dot_id)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .tooltip(move |_, cx| IconTooltip::new(SharedString::from(tip), theme, cx))
                .child(indicator)
                .into_any_element()
        } else {
            indicator
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_project_avatar_indicator(
        &self,
        row_id: usize,
        in_pinned: bool,
        target: &ProjectAgentTarget,
        status: ProjectAgentStatus,
        avatar_size: f32,
        dot_color: gpui::Rgba,
        dot_border: gpui::Rgba,
        cx: &App,
    ) -> gpui::AnyElement {
        let store = self.agent_store.read(cx);
        let chat_theme = store.theme();
        let avatar = match target {
            ProjectAgentTarget::Running(sid) => store
                .sessions()
                .iter()
                .find(|s| s.id == *sid)
                .and_then(|sess| sess.agent_avatar(cx)),
            ProjectAgentTarget::RemoteLive(info) => store.agent_avatar(&info.agent_id),
            ProjectAgentTarget::Saved(saved) => store.agent_avatar(&saved.agent_id),
        };
        let show_aura = status.has_aura();
        let corner_color: Option<gpui::Rgba> = match status {
            ProjectAgentStatus::Saved => None,
            ProjectAgentStatus::Live => match self.settings.projects_idle_indicator {
                ProjectsIdleIndicator::Hidden => None,
                ProjectsIdleIndicator::MutedDot => Some(self.theme.gutter_foreground.alpha(0.55)),
                ProjectsIdleIndicator::GreenDot => Some(self.theme.diff_added_gutter),
            },
            _ => Some(dot_color),
        };
        let is_saved = status == ProjectAgentStatus::Saved;
        let corner_size = (avatar_size * 0.36).clamp(5.0, 13.0);
        let corner_border = (avatar_size * 0.06).clamp(1.0, 1.5);
        let avatar_el = div()
            .relative()
            .w(px(avatar_size))
            .h(px(avatar_size))
            .flex_shrink_0()
            .when(show_aura, |d| {
                let aura_prefix = if in_pinned {
                    format!("proj-pin-aura-{row_id}")
                } else {
                    format!("proj-aura-{row_id}")
                };
                d.child(render_agent_aura(aura_prefix, avatar_size, chat_theme))
            })
            .child(
                div()
                    .w(px(avatar_size))
                    .h(px(avatar_size))
                    .rounded_full()
                    .overflow_hidden()
                    .when(is_saved, |d| d.opacity(0.45))
                    .child(render_agent_avatar(avatar, avatar_size, chat_theme)),
            )
            .when_some(corner_color, |d, color| {
                d.child(
                    div()
                        .absolute()
                        .right(px(-1.0))
                        .bottom(px(-1.0))
                        .w(px(corner_size))
                        .h(px(corner_size))
                        .rounded_full()
                        .bg(color)
                        .border(px(corner_border))
                        .border_color(dot_border),
                )
            });

        if let Some(tip) = status.status_tooltip() {
            let theme = self.theme;
            let dot_id = if in_pinned {
                ("pinned-agent-avatar-status", row_id)
            } else {
                ("project-agent-avatar-status", row_id)
            };
            div()
                .id(dot_id)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .tooltip(move |_, cx| IconTooltip::new(SharedString::from(tip), theme, cx))
                .child(avatar_el)
                .into_any_element()
        } else {
            avatar_el.into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_project_agent_row(
        &self,
        row_id: usize,
        project_kind: &Arc<ProjectNodeKind>,
        item: &ProjectAgentItem,
        pinned_project_name: Option<&SharedString>,
        from_pinned_section: bool,
        search_query_lower: Option<&str>,
        active_agent_views: &[Option<(usize, Option<String>)>; 3],
        suppress_hover: bool,
        now: i64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let dot_color = self.status_color(item.status);
        let status_label = item.status.badge_label();
        let target = item.target.clone();
        let target_for_menu = item.target.clone();
        let title_for_menu = item.title.clone();
        let pin_key_for_menu = item.pin_key.clone();
        let is_pinned = item.is_pinned;
        let kind_for_open = Arc::clone(project_kind);
        let kind_for_menu = Arc::clone(project_kind);
        let is_renaming = self.is_project_session_renaming(&item.target, from_pinned_section);
        let has_subagents = !item.subagents.is_empty();
        let is_subagents_expanded = item_subagents_expanded(
            item,
            &self.projects_panel.expanded_subagent_parents,
            search_query_lower,
        );
        let is_active_in_agent_panel = match item.target {
            ProjectAgentTarget::Running(sid) => active_agent_views
                .iter()
                .any(|slot| matches!(slot, Some((active_sid, None)) if *active_sid == sid)),
            _ => false,
        };
        let row_id_pair = if from_pinned_section {
            ("pinned-agent-row", row_id)
        } else {
            ("project-agent-row", row_id)
        };
        let pinned_project_label = pinned_project_name.cloned();

        let indicator_style = self.settings.projects_indicator_style;
        let idle_indicator = self.settings.projects_idle_indicator;
        let indicator_on_right =
            self.settings.projects_avatar_position == ProjectsAvatarPosition::Right;
        let row_lines = self.settings.projects_row_lines;
        let show_status_text = self.settings.projects_show_status_text;
        let show_time = self.settings.projects_show_time;
        let turn_diff = self
            .settings
            .projects_show_turn_diff
            .then(|| {
                if let ProjectAgentTarget::Running(sid) = item.target {
                    self.agent_store
                        .read(cx)
                        .get(sid)
                        .and_then(|sess| sess.last_turn_diff_labels(cx))
                } else {
                    None
                }
            })
            .flatten();
        let zoom = if self.settings.ui_zoom.is_finite() {
            self.settings.ui_zoom.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let indicator_size = (self
            .settings
            .projects_avatar_size
            .clamp(MIN_PROJECTS_AVATAR_SIZE, MAX_PROJECTS_AVATAR_SIZE)
            * zoom)
            .round();
        let row_py = self
            .settings
            .projects_row_padding
            .clamp(MIN_PROJECTS_ROW_PADDING, MAX_PROJECTS_ROW_PADDING);
        let font_size = self
            .settings
            .projects_font_size
            .clamp(MIN_PROJECTS_FONT_SIZE, MAX_PROJECTS_FONT_SIZE);
        let sub_font_size = (font_size - 2.0).clamp(8.0, 18.0);
        let badge_font_size = (font_size - 3.0).clamp(7.5, 16.0);
        let single_line_h = (font_size + 2.0).max(12.0);
        let dot_border = if is_active_in_agent_panel {
            theme.row_selected_bg()
        } else {
            theme.panel_bg()
        };
        let slot_h = (single_line_h * zoom).round();
        let slot_w = if !indicator_on_right && indicator_style != ProjectsIndicatorStyle::Avatar {
            (22.0 * zoom).round()
        } else {
            indicator_size
        };
        let indicator_el: gpui::AnyElement = if item.status == ProjectAgentStatus::Saved
            && indicator_style != ProjectsIndicatorStyle::Avatar
        {
            div()
                .w(px(slot_w))
                .h(px(slot_h))
                .flex_shrink_0()
                .into_any_element()
        } else {
            let inner = if indicator_style == ProjectsIndicatorStyle::Avatar {
                self.render_project_avatar_indicator(
                    row_id,
                    from_pinned_section,
                    &item.target,
                    item.status,
                    indicator_size,
                    dot_color,
                    dot_border,
                    cx,
                )
            } else {
                let chat_theme = self.agent_store.read(cx).theme();
                let orb_identity = {
                    use std::hash::{Hash as _, Hasher as _};
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    item.dedup_key.hash(&mut h);
                    h.finish()
                };
                Self::render_project_status_indicator(
                    row_id,
                    orb_identity,
                    from_pinned_section,
                    false,
                    item.status,
                    dot_color,
                    indicator_size,
                    indicator_style,
                    self.settings.projects_aura_style,
                    self.settings.projects_aura_transition,
                    self.settings.projects_aura_fps,
                    idle_indicator,
                    chat_theme,
                    theme,
                )
            };
            // Keep the row height fixed to text line height so larger indicators never stretch cells.
            div()
                .relative()
                .w(px(slot_w))
                .h(px(slot_h))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .absolute()
                        .w(px(indicator_size))
                        .h(px(indicator_size))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(inner),
                )
                .into_any_element()
        };
        let (left_indicator, right_avatar) = if indicator_on_right {
            (None, Some(indicator_el))
        } else {
            (Some(indicator_el), None)
        };

        let right_subagent_chevron = has_subagents.then(|| {
            let expand_key_for_toggle = item.pin_key.to_string();
            let chevron_icon = if is_subagents_expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            div()
                .id((
                    if from_pinned_section {
                        "pinned-subagent-chevron"
                    } else {
                        "project-subagent-chevron"
                    },
                    row_id,
                ))
                .w(px(16.0))
                .h(px(16.0))
                .rounded(px(4.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor(if suppress_hover {
                    CursorStyle::Arrow
                } else {
                    CursorStyle::PointingHand
                })
                .when(!suppress_hover, |el| {
                    el.hover(move |s| s.bg(theme.button_hover_bg().alpha(0.75)))
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_subagent_parent_expanded(&expand_key_for_toggle, cx);
                }))
                .child(crate::icons::render_icon(
                    chevron_icon,
                    11.0,
                    theme.gutter_foreground,
                ))
        });

        let running_hover_id = match item.target {
            ProjectAgentTarget::Running(sid) => Some(sid),
            _ => None,
        };
        let is_row_hovered = !suppress_hover
            && !is_renaming
            && running_hover_id.is_some()
            && self.projects_panel.hovered_agent_row == Some((from_pinned_section, row_id));
        let show_hover_action = is_row_hovered
            && running_hover_id.is_some()
            && item.status == ProjectAgentStatus::Streaming;

        let parent_row = div()
            .id(row_id_pair)
            .debug_selector(move || {
                if from_pinned_section {
                    format!("pinned-agent-row-{row_id}")
                } else {
                    format!("project-agent-row-{row_id}")
                }
            })
            .relative()
            .w_full()
            .pl(px(if indicator_on_right { 6.0 } else { 0.0 }))
            .pr(px(if has_subagents { 4.0 } else { 6.0 }))
            .py(px(row_py))
            .rounded(px(6.0))
            .bg(if is_active_in_agent_panel {
                theme.row_selected_bg()
            } else {
                gpui::transparent_black().into()
            })
            .when(!suppress_hover && !is_active_in_agent_panel, |el| {
                el.hover(move |s| s.bg(theme.button_hover_bg().alpha(0.55)))
            })
            .when(
                running_hover_id.is_some() && item.status == ProjectAgentStatus::Streaming,
                |el| {
                    el.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        let key = (from_pinned_section, row_id);
                        if *hovered {
                            if this.projects_panel.hovered_agent_row != Some(key) {
                                this.projects_panel.hovered_agent_row = Some(key);
                                cx.notify();
                            }
                        } else if this.projects_panel.hovered_agent_row == Some(key) {
                            this.projects_panel.hovered_agent_row = None;
                            cx.notify();
                        }
                    }))
                },
            )
            .flex()
            .items_center()
            .justify_between()
            .gap_1p5()
            .on_click(cx.listener(move |this, _, window, cx| {
                if is_renaming {
                    this.commit_project_session_rename(cx);
                    return;
                }
                this.open_project_agent_session(&kind_for_open, target.clone(), window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_project_session_context_menu(
                        Arc::clone(&kind_for_menu),
                        target_for_menu.clone(),
                        title_for_menu.clone(),
                        pin_key_for_menu.clone(),
                        is_pinned,
                        from_pinned_section,
                        ev.position,
                        window,
                        cx,
                    );
                }),
            )
            .when_some(left_indicator, |row, ind| {
                row.child(
                    div()
                        .when(indicator_style == ProjectsIndicatorStyle::Avatar, |d| {
                            d.mr(px(4.0))
                        })
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(ind),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .when(row_lines != ProjectsRowLines::One, |col| col.gap(px(1.0)))
                    .child(if is_renaming {
                        let rename_id = if from_pinned_section {
                            ("pinned-session-rename", row_id)
                        } else {
                            ("project-session-rename", row_id)
                        };
                        div()
                            .id(rename_id)
                            .debug_selector(move || {
                                if from_pinned_section {
                                    format!("pinned-session-rename-{row_id}")
                                } else {
                                    format!("project-session-rename-{row_id}")
                                }
                            })
                            .w_full()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(theme.row_alt_bg())
                            .border_1()
                            .border_color(theme.accent.alpha(0.65))
                            .text_size(aera_ui::rem_px(font_size))
                            .text_color(theme.foreground)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_mouse_down(MouseButton::Right, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(self.projects_panel.rename_input.clone())
                            .into_any_element()
                    } else {
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(aera_ui::rem_px(font_size))
                            .when(row_lines == ProjectsRowLines::One, |el| {
                                el.line_height(aera_ui::rem_px(single_line_h))
                            })
                            .font_weight(if item.status.is_live() {
                                gpui::FontWeight::MEDIUM
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(if item.status == ProjectAgentStatus::Saved {
                                theme.foreground.alpha(0.45)
                            } else {
                                theme.foreground
                            })
                            .overflow_hidden()
                            .text_overflow(gpui::TextOverflow::Truncate(SharedString::new_static(
                                "…",
                            )))
                            .whitespace_nowrap()
                            .child(item.title.clone())
                            .into_any_element()
                    })
                    .when_some(
                        match row_lines {
                            ProjectsRowLines::One => None,
                            ProjectsRowLines::Two => {
                                let has_special_status = show_status_text
                                    && !matches!(
                                        item.status,
                                        ProjectAgentStatus::Live | ProjectAgentStatus::Saved
                                    );
                                let line_text = if has_special_status {
                                    item.subtitle.clone()
                                } else if let Some(role_name) = item.role_name.as_deref() {
                                    let rel = (show_time && item.last_turn_at > 0)
                                        .then(|| format_relative_time_at(item.last_turn_at, now));
                                    let mut s = item.subtitle_prefix.to_string();
                                    s.push_str(" · ");
                                    s.push_str(role_name);
                                    if let Some(r) = rel {
                                        s.push_str(" · ");
                                        s.push_str(r.as_ref());
                                    }
                                    SharedString::from(s)
                                } else {
                                    item.subtitle.clone()
                                };
                                Some(if let Some(proj_name) = pinned_project_label {
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .max_w(px(110.0))
                                                .text_size(aera_ui::rem_px(sub_font_size))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.foreground.alpha(0.72))
                                                .overflow_hidden()
                                                .text_overflow(gpui::TextOverflow::Truncate(
                                                    SharedString::new_static("…"),
                                                ))
                                                .whitespace_nowrap()
                                                .child(proj_name),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(aera_ui::rem_px(sub_font_size))
                                                .text_color(theme.gutter_foreground)
                                                .child("·"),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .text_size(aera_ui::rem_px(sub_font_size))
                                                .text_color(theme.gutter_foreground)
                                                .overflow_hidden()
                                                .text_overflow(gpui::TextOverflow::Truncate(
                                                    SharedString::new_static("…"),
                                                ))
                                                .whitespace_nowrap()
                                                .child(line_text),
                                        )
                                        .into_any_element()
                                } else {
                                    div()
                                        .text_size(aera_ui::rem_px(sub_font_size))
                                        .text_color(theme.gutter_foreground)
                                        .overflow_hidden()
                                        .text_overflow(gpui::TextOverflow::Truncate(
                                            SharedString::new_static("…"),
                                        ))
                                        .whitespace_nowrap()
                                        .child(line_text)
                                        .into_any_element()
                                })
                            }
                            ProjectsRowLines::Three => {
                                let agent_part = if let Some(prof) = item.profile.as_deref() {
                                    format!("{} ({prof})", item.agent_name)
                                } else {
                                    item.agent_name.to_string()
                                };
                                let has_special_status = show_status_text
                                    && !matches!(
                                        item.status,
                                        ProjectAgentStatus::Live | ProjectAgentStatus::Saved
                                    );
                                let where_when = if has_special_status {
                                    match (
                                        item.worktree_branch.as_deref(),
                                        item.subtitle.is_empty(),
                                    ) {
                                        (Some(branch), true) => Some(branch.to_string()),
                                        (Some(branch), false) => {
                                            Some(format!("{branch} · {}", item.subtitle))
                                        }
                                        (None, true) => None,
                                        (None, false) => Some(item.subtitle.to_string()),
                                    }
                                } else {
                                    let rel = (show_time && item.last_turn_at > 0)
                                        .then(|| format_relative_time_at(item.last_turn_at, now));
                                    match (item.worktree_branch.as_deref(), rel) {
                                        (Some(branch), Some(r)) => Some(format!("{branch} · {r}")),
                                        (Some(branch), None) => Some(branch.to_string()),
                                        (None, Some(r)) => Some(r.into_owned()),
                                        (None, None) => None,
                                    }
                                };
                                let role_name = item.role_name.clone();
                                Some(
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.0))
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .when_some(
                                                    pinned_project_label,
                                                    |row, proj_name| {
                                                        row.child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .max_w(px(110.0))
                                                                .text_size(aera_ui::rem_px(
                                                                    sub_font_size,
                                                                ))
                                                                .font_weight(
                                                                    gpui::FontWeight::MEDIUM,
                                                                )
                                                                .text_color(
                                                                    theme.foreground.alpha(0.72),
                                                                )
                                                                .overflow_hidden()
                                                                .text_overflow(
                                                                    gpui::TextOverflow::Truncate(
                                                                        SharedString::new_static(
                                                                            "…",
                                                                        ),
                                                                    ),
                                                                )
                                                                .whitespace_nowrap()
                                                                .child(proj_name),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .text_size(aera_ui::rem_px(
                                                                    sub_font_size,
                                                                ))
                                                                .text_color(theme.gutter_foreground)
                                                                .child("·"),
                                                        )
                                                    },
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_size(aera_ui::rem_px(sub_font_size))
                                                        .text_color(theme.gutter_foreground)
                                                        .child(agent_part),
                                                )
                                                .when_some(role_name, |row, role| {
                                                    row.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_size(aera_ui::rem_px(
                                                                sub_font_size,
                                                            ))
                                                            .text_color(theme.gutter_foreground)
                                                            .child("·"),
                                                    )
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .text_size(aera_ui::rem_px(
                                                                sub_font_size,
                                                            ))
                                                            .text_color(theme.gutter_foreground)
                                                            .overflow_hidden()
                                                            .text_overflow(
                                                                gpui::TextOverflow::Truncate(
                                                                    SharedString::new_static("…"),
                                                                ),
                                                            )
                                                            .whitespace_nowrap()
                                                            .child(role),
                                                    )
                                                }),
                                        )
                                        .when_some(where_when, |col, line| {
                                            col.child(
                                                div()
                                                    .text_size(aera_ui::rem_px(sub_font_size))
                                                    .text_color(theme.gutter_foreground)
                                                    .overflow_hidden()
                                                    .text_overflow(gpui::TextOverflow::Truncate(
                                                        SharedString::new_static("…"),
                                                    ))
                                                    .whitespace_nowrap()
                                                    .child(line),
                                            )
                                        })
                                        .into_any_element(),
                                )
                            }
                        },
                        gpui::ParentElement::child,
                    ),
            )
            .when_some(
                show_hover_action.then_some(running_hover_id).flatten(),
                |row, sid| {
                    let id_prefix = if from_pinned_section {
                        "pinned-agent-row-stop"
                    } else {
                        "project-agent-row-stop"
                    };
                    let btn_h = single_line_h.min(18.0);
                    let stop_size = (btn_h * 0.62).clamp(7.0, 10.0);
                    let stop_radius = (stop_size * 0.2).clamp(1.5, 2.0);
                    let btn_w = (stop_size + 10.0).clamp(16.0, 22.0);
                    row.child(
                        div()
                            .id((id_prefix, row_id))
                            .w(px(btn_w))
                            .h(px(btn_h))
                            .rounded(px(4.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .opacity(0.85)
                            .hover(|s| s.opacity(1.0))
                            .tooltip(move |_, cx| {
                                IconTooltip::new(SharedString::from("Stop turn"), theme, cx)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(chat) =
                                    this.agent_store.read(cx).get(sid).map(|s| s.chat.clone())
                                {
                                    chat.update(cx, |cv, cx| {
                                        cv.cancel_turn(cx);
                                    });
                                }
                            }))
                            .child(
                                div()
                                    .w(px(stop_size))
                                    .h(px(stop_size))
                                    .rounded(px(stop_radius))
                                    .bg(theme.diff_deleted_gutter),
                            ),
                    )
                },
            )
            .when_some(turn_diff, |row, (added_label, deleted_label)| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .text_size(aera_ui::rem_px(sub_font_size))
                        .line_height(aera_ui::rem_px(single_line_h))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .whitespace_nowrap()
                        .when_some(added_label, |d, label| {
                            d.child(div().text_color(theme.diff_added_gutter).child(label))
                        })
                        .when_some(deleted_label, |d, label| {
                            d.child(div().text_color(theme.diff_deleted_gutter).child(label))
                        }),
                )
            })
            .when_some(
                (row_lines == ProjectsRowLines::One
                    && status_label.is_none()
                    && (show_status_text || show_time)
                    && !show_hover_action)
                    .then(|| {
                        let time_color = theme.gutter_foreground.alpha(0.8);
                        if !show_status_text {
                            let since = if item.status == ProjectAgentStatus::Streaming {
                                item.streaming_started_at
                                    .filter(|&t| t > 0)
                                    .unwrap_or(item.last_turn_at)
                            } else {
                                item.last_turn_at
                            };
                            return (since > 0).then(|| {
                                (
                                    None,
                                    Some(format_elapsed_shared(since, now)),
                                    time_color,
                                    time_color,
                                )
                            });
                        }
                        let show_label = self.settings.projects_show_working_label;
                        match item.status {
                            ProjectAgentStatus::Streaming
                            | ProjectAgentStatus::FinishedUnread
                            | ProjectAgentStatus::Error => {
                                let since = if item.status == ProjectAgentStatus::Streaming {
                                    item.streaming_started_at
                                        .filter(|&t| t > 0)
                                        .unwrap_or(item.last_turn_at)
                                } else {
                                    item.last_turn_at
                                };
                                let state = show_label
                                    .then(|| static_state_label(item.status))
                                    .flatten();
                                let time = (show_time && since > 0)
                                    .then(|| format_elapsed_shared(since, now));
                                if state.is_none() && time.is_none() {
                                    return None;
                                }
                                let color = if show_label {
                                    dot_color.alpha(0.92)
                                } else {
                                    time_color
                                };
                                Some((state, time, color, time_color))
                            }
                            ProjectAgentStatus::Connecting
                            | ProjectAgentStatus::Reconnecting(_) => {
                                let state = static_state_label(item.status)?;
                                Some((Some(state), None, theme.gutter_foreground, time_color))
                            }
                            ProjectAgentStatus::NeedsApproval
                            | ProjectAgentStatus::Live
                            | ProjectAgentStatus::Saved => {
                                if show_time && item.last_turn_at > 0 {
                                    Some((
                                        None,
                                        Some(format_elapsed_shared(item.last_turn_at, now)),
                                        time_color,
                                        time_color,
                                    ))
                                } else {
                                    None
                                }
                            }
                        }
                    })
                    .flatten(),
                |row, (state_part, time_part, color, time_color)| {
                    let el = div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .text_size(aera_ui::rem_px(sub_font_size))
                        .line_height(aera_ui::rem_px(single_line_h))
                        .whitespace_nowrap();
                    let el = match (state_part, time_part) {
                        (Some(state), Some(time)) => el
                            .child(div().text_color(color).child(state))
                            .child(div().text_color(time_color).child(" · "))
                            .child(div().text_color(time_color).child(time)),
                        (Some(state), None) => el.child(div().text_color(color).child(state)),
                        (None, Some(time)) => el.child(div().text_color(time_color).child(time)),
                        (None, None) => el,
                    };
                    row.child(el)
                },
            )
            .when_some(status_label, |row, label| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .px(px(6.0))
                        .py(px(1.5))
                        .rounded_full()
                        .bg(dot_color.alpha(0.14))
                        .border_1()
                        .border_color(dot_color.alpha(0.32))
                        .text_size(aera_ui::rem_px(sub_font_size))
                        .line_height(aera_ui::rem_px((sub_font_size + 2.0).max(11.0)))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(dot_color)
                        .child(label),
                )
            })
            .when(
                status_label.is_none()
                    && item.is_remote
                    && (from_pinned_section || !project_kind.is_remote()),
                |row| {
                    row.child(
                        div()
                            .flex_shrink_0()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(theme.gutter_foreground.alpha(0.12))
                            .text_size(aera_ui::rem_px(badge_font_size))
                            .text_color(theme.gutter_foreground)
                            .child(
                                item.host_label
                                    .clone()
                                    .unwrap_or_else(|| SharedString::from("Remote")),
                            ),
                    )
                },
            )
            .when_some(right_avatar, |row, ind| {
                row.child(
                    div()
                        .ml(px(4.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(ind),
                )
            })
            .when_some(right_subagent_chevron, gpui::ParentElement::child);

        div().w_full().child(parent_row)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_project_subagent_row(
        &self,
        row_id: usize,
        sub_ix: usize,
        project_kind: &Arc<ProjectNodeKind>,
        item: &ProjectAgentItem,
        sub: &SubagentSummary,
        from_pinned_section: bool,
        active_agent_views: &[Option<(usize, Option<String>)>; 3],
        suppress_hover: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme;
        let zoom = if self.settings.ui_zoom.is_finite() {
            self.settings.ui_zoom.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let font_size = self
            .settings
            .projects_font_size
            .clamp(MIN_PROJECTS_FONT_SIZE, MAX_PROJECTS_FONT_SIZE);
        let sub_font_size = (font_size - 2.0).clamp(8.0, 18.0);
        let indicator_style = self.settings.projects_indicator_style;
        let idle_indicator = self.settings.projects_idle_indicator;
        let running_root_id = match item.target {
            ProjectAgentTarget::Running(sid) => Some(sid),
            _ => None,
        };
        let sub_row_id = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            from_pinned_section.hash(&mut h);
            row_id.hash(&mut h);
            sub_ix.hash(&mut h);
            sub.session_id.hash(&mut h);
            usize::try_from(h.finish()).unwrap_or(row_id.wrapping_mul(1009).wrapping_add(sub_ix))
        };
        let is_sub_selected = running_root_id.is_some_and(|root_sid| {
            active_agent_views.iter().any(|slot| {
                matches!(slot, Some((s, Some(active_sub))) if *s == root_sid && active_sub == &sub.session_id)
            })
        });
        let sub_status: Option<(ProjectAgentStatus, gpui::Rgba)> =
            if sub.has_pending_approval || sub.state.is_requires_action() {
                Some((
                    ProjectAgentStatus::NeedsApproval,
                    self.status_color(ProjectAgentStatus::NeedsApproval),
                ))
            } else if sub.state.is_running() {
                Some((
                    ProjectAgentStatus::Streaming,
                    self.status_color(ProjectAgentStatus::Streaming),
                ))
            } else if sub.state.is_error() {
                Some((ProjectAgentStatus::Error, theme.diff_deleted_gutter))
            } else {
                None
            };
        let kind_open = Arc::clone(project_kind);
        let target_open = item.target.clone();
        let sub_sid_open = sub.session_id.clone();
        let sub_sid_stop = sub.session_id.clone();
        let can_stop = running_root_id.is_some() && sub.can_cancel && sub.state.is_active();
        let group_name = if from_pinned_section {
            SharedString::from(format!("pinned-subagent-tree-row-{sub_row_id}"))
        } else {
            SharedString::from(format!("project-subagent-tree-row-{sub_row_id}"))
        };
        let indent_px = 8.0 + f32::from(u16::try_from(sub.depth.min(8)).unwrap_or(8)) * 12.0;

        let sub_model = sub
            .model_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let sub_desc = sub
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let sub_subtitle: Option<String> = match (sub_model, sub_desc) {
            (Some(model), Some(desc)) => Some(format!("{model} · {desc}")),
            (Some(model), None) => Some(model.to_string()),
            (None, Some(desc)) => Some(desc.to_string()),
            (None, None) => None,
        };
        let tooltip_sub = sub.clone();

        let row_el = div()
            .id((
                if from_pinned_section {
                    "pinned-subagent-row"
                } else {
                    "project-subagent-row"
                },
                sub_row_id,
            ))
            .group(group_name.clone())
            .w_full()
            .pl(px(indent_px))
            .pr(px(6.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(if is_sub_selected {
                theme.row_selected_bg()
            } else {
                gpui::transparent_black().into()
            })
            .when(!suppress_hover && !is_sub_selected, |el| {
                el.hover(move |s| s.bg(theme.button_hover_bg().alpha(0.55)))
            })
            .cursor(if suppress_hover {
                CursorStyle::Arrow
            } else {
                CursorStyle::PointingHand
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .tooltip(move |_, cx| {
                let mut parts = vec![tooltip_sub.title.as_str()];
                if let Some(model) = tooltip_sub
                    .model_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    parts.push(model);
                }
                if let Some(desc) = tooltip_sub
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    parts.push(desc);
                }
                let err_owned;
                if let Some(err) = tooltip_sub.state.error_message() {
                    err_owned = format!("Error: {err}");
                    parts.push(&err_owned);
                } else if tooltip_sub.state != SubagentWorkState::Unconfirmed {
                    parts.push(tooltip_sub.state.short_label());
                }
                if let Some(ref cwd) = tooltip_sub.cwd {
                    parts.push(cwd.as_str());
                }
                IconTooltip::new(SharedString::from(parts.join(" · ")), theme, cx)
            })
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                this.open_project_subagent_session(
                    &kind_open,
                    target_open.clone(),
                    sub_sid_open.clone(),
                    ev.modifiers().shift,
                    window,
                    cx,
                );
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        svg()
                            .data(SUBAGENT_ROBOT_SVG)
                            .size(px(13.0))
                            .flex_shrink_0()
                            .text_color(if is_sub_selected {
                                theme.foreground.alpha(0.9)
                            } else {
                                theme.gutter_foreground.alpha(0.85)
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_size(aera_ui::rem_px(font_size))
                                    .font_weight(if sub_status.is_some() || is_sub_selected {
                                        gpui::FontWeight::MEDIUM
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .text_color(if is_sub_selected || sub_status.is_some() {
                                        theme.foreground
                                    } else {
                                        theme.foreground.alpha(0.82)
                                    })
                                    .overflow_hidden()
                                    .text_overflow(gpui::TextOverflow::Truncate(
                                        SharedString::new_static("…"),
                                    ))
                                    .whitespace_nowrap()
                                    .child(sub.title.clone()),
                            )
                            .when_some(sub_subtitle, |col, subtitle| {
                                col.child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .text_size(aera_ui::rem_px(sub_font_size))
                                        .text_color(theme.gutter_foreground)
                                        .overflow_hidden()
                                        .text_overflow(gpui::TextOverflow::Truncate(
                                            SharedString::new_static("…"),
                                        ))
                                        .whitespace_nowrap()
                                        .child(subtitle),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .when(can_stop, |el| {
                        let Some(root_sid) = running_root_id else {
                            return el;
                        };
                        el.child(
                            div()
                                .id((
                                    if from_pinned_section {
                                        "pinned-subagent-row-stop"
                                    } else {
                                        "project-subagent-row-stop"
                                    },
                                    sub_row_id,
                                ))
                                .w(px(18.0))
                                .h(px(18.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .opacity(0.0)
                                .group_hover(group_name.clone(), |s| s.opacity(0.9))
                                .hover(move |s| {
                                    s.opacity(1.0).bg(theme.diff_deleted_gutter.alpha(0.18))
                                })
                                .tooltip(move |_, cx| {
                                    IconTooltip::new(SharedString::from("Stop subagent"), theme, cx)
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    if let Some(chat) = this
                                        .agent_store
                                        .read(cx)
                                        .get(root_sid)
                                        .map(|s| s.chat.clone())
                                    {
                                        chat.update(cx, |cv, cx| {
                                            cv.cancel_subagent(&sub_sid_stop, cx);
                                        });
                                    }
                                }))
                                .child(
                                    div()
                                        .w(px(7.0))
                                        .h(px(7.0))
                                        .rounded(px(1.5))
                                        .bg(theme.diff_deleted_gutter),
                                ),
                        )
                    })
                    .when_some(sub_status, |el, (st, color)| {
                        let chat_theme = self.agent_store.read(cx).theme();
                        let sub_indicator_size = (self
                            .settings
                            .projects_avatar_size
                            .clamp(MIN_PROJECTS_AVATAR_SIZE, 20.0)
                            * zoom)
                            .round();
                        let sub_orb_identity = {
                            use std::hash::{Hash as _, Hasher as _};
                            let mut h = std::collections::hash_map::DefaultHasher::new();
                            sub.session_id.hash(&mut h);
                            h.finish()
                        };
                        el.child(Self::render_project_status_indicator(
                            sub_row_id,
                            sub_orb_identity,
                            from_pinned_section,
                            true,
                            st,
                            color,
                            sub_indicator_size,
                            indicator_style,
                            self.settings.projects_aura_style,
                            self.settings.projects_aura_transition,
                            self.settings.projects_aura_fps,
                            idle_indicator,
                            chat_theme,
                            theme,
                        ))
                    }),
            );

        div().w_full().min_w_0().pl(px(14.5)).child(
            div()
                .w_full()
                .min_w_0()
                .pl(px(4.0))
                .pt(px(1.0))
                .border_l_1()
                .border_color(theme.gutter_foreground.alpha(0.32))
                .child(row_el),
        )
    }

    pub(crate) fn render_project_session_context_menu(
        &self,
        menu: &ProjectSessionContextMenu,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.28);
        let hover_bg = theme.button_hover_bg();
        let danger_color = theme.diff_deleted_gutter;
        let position = menu.position;
        let project_kind = menu.project_kind.clone();

        let menu_item =
            |id: &'static str,
             label: &'static str,
             color: gpui::Rgba,
             on_click: Box<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>| {
                div()
                    .id(id)
                    .debug_selector(move || id.to_string())
                    .w_full()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .text_size(aera_ui::rem_px(12.0))
                    .text_color(color)
                    .hover(move |s| s.bg(hover_bg))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on_click(this, window, cx);
                    }))
            };

        let mut card = div()
            .id("project-session-context-menu-card")
            .debug_selector(|| "project-session-context-menu-card".to_string())
            .w(px(186.0))
            .p(px(4.0))
            .rounded(px(8.0))
            .bg(theme.card_bg())
            .border_1()
            .border_color(border_color)
            .shadow_lg()
            .occlude()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        match &menu.target {
            ProjectContextMenuTarget::Project { key } => {
                let new_kind = project_kind.clone();
                let remove_kind = project_kind.clone();
                let remove_key = key.clone();
                let copy_path = match project_kind.as_ref() {
                    ProjectNodeKind::Local { path } => path.clone(),
                    ProjectNodeKind::Remote { remote_path, .. } => remote_path.clone(),
                };
                let is_conv_target = self.is_conversations_str(key);
                card = card.child(menu_item(
                    "project-ctx-new-agent-session",
                    "New Agent Session",
                    theme.foreground,
                    Box::new(move |this, window, cx| {
                        this.close_project_session_context_menu(cx);
                        this.project_popover.close();
                        this.start_new_agent_in_project(&new_kind, window, cx);
                    }),
                ));
                card = card.child(menu_item(
                    "project-ctx-copy-project-path",
                    "Copy Path",
                    theme.foreground,
                    Box::new(move |this, _, cx| {
                        cx.write_clipboard(
                            gpui::ClipboardKind::Standard,
                            ClipboardItem::new_string(copy_path.clone()),
                        );
                        this.close_project_session_context_menu(cx);
                    }),
                ));
                if !self.projects_panel.project_order.is_empty() {
                    card = card.child(menu_item(
                        "project-ctx-reset-project-order",
                        "Reset Project Order",
                        theme.foreground,
                        Box::new(move |this, _, cx| {
                            this.close_project_session_context_menu(cx);
                            this.reset_project_order(cx);
                        }),
                    ));
                }
                if !is_conv_target {
                    card = card
                        .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(border_color))
                        .child(menu_item(
                            "project-ctx-remove-project",
                            "Remove from Projects",
                            danger_color,
                            Box::new(move |this, _, cx| {
                                this.close_project_session_context_menu(cx);
                                this.remove_project_from_tree(&remove_key, &remove_kind, cx);
                            }),
                        ));
                }
            }
            ProjectContextMenuTarget::Session {
                target: session_target,
                current_title: rename_title,
                pin_key,
                is_pinned,
                in_pinned,
            } => {
                let pin_label = if *is_pinned {
                    "Unpin Session"
                } else {
                    "Pin Session"
                };
                let pin_target = session_target.clone();
                let pin_key = pin_key.clone();
                let in_pinned = *in_pinned;
                let pin_menu_item = menu_item(
                    "project-ctx-toggle-pin-session",
                    pin_label,
                    theme.foreground,
                    Box::new(move |this, _, cx| {
                        this.toggle_pin_project_session(&pin_target, &pin_key, cx);
                    }),
                );
                match session_target {
                    ProjectAgentTarget::Running(session_id) => {
                        let session_id = *session_id;
                        let (copy_id, remote_kill) = {
                            let store = self.agent_store.read(cx);
                            let sess = store.get(session_id)?;
                            let model_sid = sess.chat.read(cx).model.session_id.0.as_ref();
                            let remote_sid = sess
                                .persistent_id
                                .clone()
                                .or_else(|| (!model_sid.is_empty()).then(|| model_sid.to_string()));
                            let copy_id = remote_sid
                                .clone()
                                .unwrap_or_else(|| sess.short_id.to_string());
                            let remote_kill = sess.remote_host_id.clone().zip(remote_sid);
                            (copy_id, remote_kill)
                        };
                        let open_kind = project_kind;
                        let rename_title = rename_title.clone();
                        card = card
                            .child(menu_item(
                                "project-ctx-open-session",
                                "Open Session",
                                theme.foreground,
                                Box::new(move |this, window, cx| {
                                    this.open_project_agent_session(
                                        &open_kind,
                                        ProjectAgentTarget::Running(session_id),
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                            .child(pin_menu_item)
                            .child(menu_item(
                                "project-ctx-rename-session",
                                "Rename Session",
                                theme.foreground,
                                Box::new(move |this, window, cx| {
                                    this.begin_project_session_rename(
                                        ProjectAgentTarget::Running(session_id),
                                        &rename_title,
                                        in_pinned,
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                            .child(menu_item(
                                "project-ctx-restart-session",
                                "Restart Session",
                                theme.foreground,
                                Box::new(move |this, window, cx| {
                                    this.close_project_session_context_menu(cx);
                                    this.restart_project_session(session_id, window, cx);
                                }),
                            ))
                            .child(menu_item(
                                "project-ctx-copy-session-id",
                                "Copy Session ID",
                                theme.foreground,
                                Box::new(move |this, _, cx| {
                                    cx.write_clipboard(
                                        gpui::ClipboardKind::Standard,
                                        ClipboardItem::new_string(copy_id.clone()),
                                    );
                                    this.close_project_session_context_menu(cx);
                                }),
                            ))
                            .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(border_color))
                            .child(menu_item(
                                "project-ctx-close-session",
                                "Close Session",
                                danger_color,
                                Box::new(move |this, _, cx| {
                                    this.close_project_session_context_menu(cx);
                                    this.agent_store.update(cx, |store, cx| {
                                        store.close_session(session_id, cx);
                                    });
                                }),
                            ))
                            .when_some(remote_kill, |c, (host_id, remote_sid)| {
                                c.child(menu_item(
                                    "project-ctx-stop-remote-session",
                                    "Stop Remote Agent",
                                    danger_color,
                                    Box::new(move |this, _, cx| {
                                        this.close_project_session_context_menu(cx);
                                        this.agent_store.update(cx, |store, cx| {
                                            store.kill_remote_session(&host_id, &remote_sid, cx);
                                        });
                                    }),
                                ))
                            });
                    }
                    ProjectAgentTarget::RemoteLive(info) => {
                        let info_for_open = info.clone();
                        let info_for_rename = info.clone();
                        let open_kind = project_kind;
                        let copy_id = info.session_id.clone();
                        let host_id = info.host_id.clone();
                        let remote_sid = info.session_id.clone();
                        let rename_title = rename_title.clone();
                        card = card
                            .child(menu_item(
                                "project-ctx-attach-remote-session",
                                "Attach Session",
                                theme.foreground,
                                Box::new(move |this, window, cx| {
                                    this.open_project_agent_session(
                                        &open_kind,
                                        ProjectAgentTarget::RemoteLive(info_for_open.clone()),
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                            .child(pin_menu_item)
                            .child(menu_item(
                                "project-ctx-rename-session",
                                "Rename Session",
                                theme.foreground,
                                Box::new(move |this, window, cx| {
                                    this.begin_project_session_rename(
                                        ProjectAgentTarget::RemoteLive(info_for_rename.clone()),
                                        &rename_title,
                                        in_pinned,
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                            .child(menu_item(
                                "project-ctx-copy-session-id",
                                "Copy Session ID",
                                theme.foreground,
                                Box::new(move |this, _, cx| {
                                    cx.write_clipboard(
                                        gpui::ClipboardKind::Standard,
                                        ClipboardItem::new_string(copy_id.clone()),
                                    );
                                    this.close_project_session_context_menu(cx);
                                }),
                            ))
                            .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(border_color))
                            .child(menu_item(
                                "project-ctx-stop-remote-session",
                                "Stop Remote Agent",
                                danger_color,
                                Box::new(move |this, _, cx| {
                                    this.close_project_session_context_menu(cx);
                                    this.agent_store.update(cx, |store, cx| {
                                        store.kill_remote_session(&host_id, &remote_sid, cx);
                                    });
                                }),
                            ));
                    }
                    ProjectAgentTarget::Saved(saved) => {
                        let saved_for_open = saved.clone();
                        let saved_for_rename = saved.clone();
                        let open_kind = project_kind;
                        let copy_id = saved.id.clone();
                        let delete_id = saved.id.clone();
                        let rename_title = rename_title.clone();
                        card = card
                            .child(menu_item(
                                "project-ctx-open-session",
                                "Open Session",
                                theme.foreground,
                                Box::new(move |this, window, cx| {
                                    this.open_project_agent_session(
                                        &open_kind,
                                        ProjectAgentTarget::Saved(saved_for_open.clone()),
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                            .child(pin_menu_item)
                            .child(menu_item(
                                "project-ctx-rename-session",
                                "Rename Session",
                                theme.foreground,
                                Box::new(move |this, window, cx| {
                                    this.begin_project_session_rename(
                                        ProjectAgentTarget::Saved(saved_for_rename.clone()),
                                        &rename_title,
                                        in_pinned,
                                        window,
                                        cx,
                                    );
                                }),
                            ))
                            .child(menu_item(
                                "project-ctx-copy-session-id",
                                "Copy Session ID",
                                theme.foreground,
                                Box::new(move |this, _, cx| {
                                    cx.write_clipboard(
                                        gpui::ClipboardKind::Standard,
                                        ClipboardItem::new_string(copy_id.clone()),
                                    );
                                    this.close_project_session_context_menu(cx);
                                }),
                            ))
                            .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(border_color))
                            .child(menu_item(
                                "project-ctx-delete-saved-session",
                                "Delete Session",
                                danger_color,
                                Box::new(move |this, _, cx| {
                                    this.close_project_session_context_menu(cx);
                                    this.delete_saved_project_session(&delete_id, cx);
                                }),
                            ));
                    }
                }
            }
        }

        Some(
            div()
                .id("project-session-context-menu-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_project_session_context_menu(cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.close_project_session_context_menu(cx);
                    }),
                )
                .child(gpui::deferred(
                    gpui::anchored()
                        .anchor(gpui::Anchor::TopLeft)
                        .position(position)
                        .snap_to_window_with_margin(px(8.0))
                        .child(card),
                ))
                .into_any_element(),
        )
    }

    /// Renders a virtualized, hover-free quick-settings popup anchored near the `PROJECTS` header.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn render_projects_settings_popup(
        &self,
        popup: &ProjectsSettingsPopup,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let panel_state = self.workspace.panel(popup.panel);
        if !panel_state.visible || panel_state.content != Some(PanelContent::Projects) {
            return None;
        }
        let theme = self.theme;
        let border_color = theme.gutter_foreground.alpha(0.28);
        let position = popup.position;
        let viewport_h = f32::from(window.viewport_size().height);
        let body_h = if viewport_h.is_finite() && viewport_h > 0.0 {
            (viewport_h - 76.0).clamp(96.0, PROJECTS_SETTINGS_POPUP_MAX_BODY_H)
        } else {
            PROJECTS_SETTINGS_POPUP_MAX_BODY_H
        };

        let settings = self.settings.clone();
        let active_preset = ProjectsPanelPreset::matching(&settings);
        let app_entity = cx.entity().clone();
        let list_state = self.projects_panel.settings_popup_list.clone();

        let segmented_row =
            |section_id: &'static str,
             label: &'static str,
             options: Vec<(&'static str, bool, Box<dyn Fn(&mut App)>)>| {
                let mut pills = div()
                    .w_full()
                    .flex()
                    .items_center()
                    .p(px(2.0))
                    .rounded(px(6.0))
                    .bg(theme.panel_bg())
                    .gap(px(2.0));
                for (idx, (opt_label, active, on_click)) in options.into_iter().enumerate() {
                    pills = pills.child(
                        div()
                            .id((section_id, idx))
                            .flex_1()
                            .h(px(24.0))
                            .px(px(6.0))
                            .rounded(px(4.0))
                            .when(active, |el| el.bg(theme.accent.alpha(0.18)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .on_click(move |_, _, cx| {
                                on_click(cx);
                            })
                            .child(
                                div()
                                    .text_size(aera_ui::rem_px(11.0))
                                    .font_weight(if active {
                                        gpui::FontWeight::SEMIBOLD
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .text_color(if active {
                                        theme.accent
                                    } else {
                                        theme.foreground.alpha(0.76)
                                    })
                                    .whitespace_nowrap()
                                    .child(opt_label),
                            ),
                    );
                }
                div()
                    .w_full()
                    .px(px(8.0))
                    .pt(px(6.0))
                    .pb(px(2.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(aera_ui::rem_px(10.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.gutter_foreground)
                            .child(label),
                    )
                    .child(pills)
                    .into_any_element()
            };

        let toggle_row = |id: &'static str,
                          label: &'static str,
                          enabled: bool,
                          on_click: Box<dyn Fn(&mut App)>| {
            div()
                .id(id)
                .w_full()
                .px(px(8.0))
                .py(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .cursor(CursorStyle::PointingHand)
                .on_click(move |_, _, cx| {
                    on_click(cx);
                })
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground.alpha(0.9))
                        .child(label),
                )
                .child(
                    div()
                        .w(px(30.0))
                        .h(px(16.0))
                        .rounded_full()
                        .bg(if enabled {
                            theme.accent
                        } else {
                            theme.gutter_foreground.alpha(0.28)
                        })
                        .flex()
                        .items_center()
                        .px(px(2.0))
                        .when(enabled, gpui::Styled::justify_end)
                        .child(
                            div()
                                .w(px(12.0))
                                .h(px(12.0))
                                .rounded_full()
                                .bg(theme.card_bg()),
                        ),
                )
                .into_any_element()
        };

        let stepper_row = move |id_prefix: &'static str,
                                label: &'static str,
                                value: f32,
                                min_val: f32,
                                max_val: f32,
                                default_val: f32,
                                on_dec: Box<dyn Fn(&mut App)>,
                                on_inc: Box<dyn Fn(&mut App)>,
                                on_reset: Box<dyn Fn(&mut App)>| {
            let can_dec = value > min_val;
            let can_inc = value < max_val;
            let is_custom = (value - default_val).abs() > 0.1;
            let btn_bg = theme.panel_bg();
            div()
                .w_full()
                .px(px(8.0))
                .py(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.foreground.alpha(0.9))
                        .child(label),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .p(px(2.0))
                        .rounded(px(6.0))
                        .bg(btn_bg)
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-dec")))
                                .w(px(22.0))
                                .h(px(22.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(if can_dec {
                                    theme.foreground
                                } else {
                                    theme.gutter_foreground.alpha(0.4)
                                })
                                .when(can_dec, |el| {
                                    el.cursor(CursorStyle::PointingHand)
                                        .on_click(move |_, _, cx| on_dec(cx))
                                })
                                .child("−"),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-value")))
                                .min_w(px(40.0))
                                .h(px(22.0))
                                .px(px(4.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(aera_ui::rem_px(11.0))
                                .font_weight(if is_custom {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .text_color(if is_custom {
                                    theme.accent
                                } else {
                                    theme.foreground.alpha(0.84)
                                })
                                .when(is_custom, |el| {
                                    el.cursor(CursorStyle::PointingHand)
                                        .on_click(move |_, _, cx| on_reset(cx))
                                })
                                .child(format!("{value:.0} px")),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("{id_prefix}-inc")))
                                .w(px(22.0))
                                .h(px(22.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_xs()
                                .text_color(if can_inc {
                                    theme.foreground
                                } else {
                                    theme.gutter_foreground.alpha(0.4)
                                })
                                .when(can_inc, |el| {
                                    el.cursor(CursorStyle::PointingHand)
                                        .on_click(move |_, _, cx| on_inc(cx))
                                })
                                .child("+"),
                        ),
                )
                .into_any_element()
        };

        let virtual_body = gpui::list(list_state, move |ix, _window, _cx| match ix {
            0 => {
                let options = ProjectsPanelPreset::ALL
                    .into_iter()
                    .map(|preset| {
                        let entity = app_entity.clone();
                        (
                            preset.label(),
                            active_preset == Some(preset),
                            Box::new(move |cx: &mut App| {
                                entity.update(cx, |this, cx| {
                                    this.apply_projects_panel_preset(preset, cx);
                                });
                            }) as Box<dyn Fn(&mut App)>,
                        )
                    })
                    .collect();
                segmented_row("projects-popup-preset", "Preset", options)
            }
            1 => {
                let options = ProjectsIndicatorStyle::ALL
                    .into_iter()
                    .map(|style| {
                        let entity = app_entity.clone();
                        (
                            style.label(),
                            settings.projects_indicator_style == style,
                            Box::new(move |cx: &mut App| {
                                entity.update(cx, |this, cx| {
                                    this.set_projects_indicator_style(style, cx);
                                });
                            }) as Box<dyn Fn(&mut App)>,
                        )
                    })
                    .collect();
                segmented_row("projects-popup-indicator", "Indicator", options)
            }
            2 => {
                let options = AuraStyle::ALL
                    .into_iter()
                    .map(|style| {
                        let entity = app_entity.clone();
                        (
                            style.label(),
                            settings.projects_aura_style == style,
                            Box::new(move |cx: &mut App| {
                                entity.update(cx, |this, cx| {
                                    this.set_projects_aura_style(style, cx);
                                });
                            }) as Box<dyn Fn(&mut App)>,
                        )
                    })
                    .collect();
                segmented_row("projects-popup-aura-style", "Aura Animation", options)
            }
            3 => {
                let options = AuraTransition::ALL
                    .into_iter()
                    .map(|effect| {
                        let entity = app_entity.clone();
                        (
                            effect.label(),
                            settings.projects_aura_transition == effect,
                            Box::new(move |cx: &mut App| {
                                entity.update(cx, |this, cx| {
                                    this.set_projects_aura_transition(effect, cx);
                                });
                            }) as Box<dyn Fn(&mut App)>,
                        )
                    })
                    .collect();
                segmented_row("projects-popup-aura-transition", "Aura Effect", options)
            }
            4 => {
                let options = AuraFps::ALL
                    .into_iter()
                    .map(|fps| {
                        let entity = app_entity.clone();
                        (
                            fps.label(),
                            settings.projects_aura_fps == fps,
                            Box::new(move |cx: &mut App| {
                                entity.update(cx, |this, cx| {
                                    this.set_projects_aura_fps(fps, cx);
                                });
                            }) as Box<dyn Fn(&mut App)>,
                        )
                    })
                    .collect();
                segmented_row("projects-popup-aura-fps", "Aura FPS", options)
            }
            5 => {
                let entity_dec = app_entity.clone();
                let entity_inc = app_entity.clone();
                let entity_reset = app_entity.clone();
                stepper_row(
                    "projects-popup-avatar",
                    "Size",
                    settings.projects_avatar_size,
                    MIN_PROJECTS_AVATAR_SIZE,
                    MAX_PROJECTS_AVATAR_SIZE,
                    DEFAULT_PROJECTS_AVATAR_SIZE,
                    Box::new(move |cx: &mut App| {
                        entity_dec.update(cx, |this, cx| {
                            this.step_projects_avatar_size(-PROJECTS_AVATAR_SIZE_STEP, cx);
                        });
                    }),
                    Box::new(move |cx: &mut App| {
                        entity_inc.update(cx, |this, cx| {
                            this.step_projects_avatar_size(PROJECTS_AVATAR_SIZE_STEP, cx);
                        });
                    }),
                    Box::new(move |cx: &mut App| {
                        entity_reset.update(cx, AeraApp::reset_projects_avatar_size);
                    }),
                )
            }
            6 => {
                let options = ProjectsAvatarPosition::ALL
                    .into_iter()
                    .map(|pos| {
                        let entity = app_entity.clone();
                        (
                            pos.label(),
                            settings.projects_avatar_position == pos,
                            Box::new(move |cx: &mut App| {
                                entity.update(cx, |this, cx| {
                                    this.set_projects_avatar_position(pos, cx);
                                });
                            }) as Box<dyn Fn(&mut App)>,
                        )
                    })
                    .collect();
                segmented_row("projects-popup-avatar-position", "Position", options)
            }
            7 => {
                let options = ProjectsFolderIconStyle::ALL
                    .into_iter()
                    .map(|style| {
                        let entity = app_entity.clone();
                        (
                            style.label(),
                            settings.projects_folder_icon == style,
                            Box::new(move |cx: &mut App| {
                                entity.update(cx, |this, cx| {
                                    this.set_projects_folder_icon(style, cx);
                                });
                            }) as Box<dyn Fn(&mut App)>,
                        )
                    })
                    .collect();
                segmented_row("projects-popup-folder-icon", "Folder Icon", options)
            }
            8 => {
                let options = ProjectsAvatarPosition::ALL
                    .into_iter()
                    .map(|pos| {
                        let entity = app_entity.clone();
                        (
                            pos.label(),
                            settings.projects_folder_icon_position == pos,
                            Box::new(move |cx: &mut App| {
                                entity.update(cx, |this, cx| {
                                    this.set_projects_folder_icon_position(pos, cx);
                                });
                            }) as Box<dyn Fn(&mut App)>,
                        )
                    })
                    .collect();
                segmented_row(
                    "projects-popup-folder-icon-pos",
                    "Folder Icon Position",
                    options,
                )
            }
            9 => {
                let entity = app_entity.clone();
                toggle_row(
                    "projects-popup-show-project-path",
                    "Show Project Path",
                    settings.projects_show_project_path,
                    Box::new(move |cx: &mut App| {
                        entity.update(cx, AeraApp::toggle_projects_show_project_path);
                    }),
                )
            }
            10 => {
                let entity = app_entity.clone();
                toggle_row(
                    "projects-popup-show-project-count",
                    "Show Project Count",
                    settings.projects_show_project_count,
                    Box::new(move |cx: &mut App| {
                        entity.update(cx, AeraApp::toggle_projects_show_project_count);
                    }),
                )
            }
            11 => {
                let options = ProjectsIdleIndicator::ALL
                    .into_iter()
                    .map(|idle| {
                        let entity = app_entity.clone();
                        (
                            idle.label(),
                            settings.projects_idle_indicator == idle,
                            Box::new(move |cx: &mut App| {
                                entity.update(cx, |this, cx| {
                                    this.set_projects_idle_indicator(idle, cx);
                                });
                            }) as Box<dyn Fn(&mut App)>,
                        )
                    })
                    .collect();
                segmented_row("projects-popup-idle", "Idle Sessions", options)
            }
            12 => {
                let options = ProjectsRowLines::ALL
                    .into_iter()
                    .map(|lines| {
                        let entity = app_entity.clone();
                        (
                            lines.label(),
                            settings.projects_row_lines == lines,
                            Box::new(move |cx: &mut App| {
                                entity.update(cx, |this, cx| {
                                    this.set_projects_row_lines(lines, cx);
                                });
                            }) as Box<dyn Fn(&mut App)>,
                        )
                    })
                    .collect();
                segmented_row("projects-popup-rows", "Rows", options)
            }
            13 => {
                let entity_dec = app_entity.clone();
                let entity_inc = app_entity.clone();
                let entity_reset = app_entity.clone();
                stepper_row(
                    "projects-popup-row-padding",
                    "Row Padding",
                    settings.projects_row_padding,
                    MIN_PROJECTS_ROW_PADDING,
                    MAX_PROJECTS_ROW_PADDING,
                    DEFAULT_PROJECTS_ROW_PADDING,
                    Box::new(move |cx: &mut App| {
                        entity_dec.update(cx, |this, cx| {
                            this.step_projects_row_padding(-PROJECTS_ROW_PADDING_STEP, cx);
                        });
                    }),
                    Box::new(move |cx: &mut App| {
                        entity_inc.update(cx, |this, cx| {
                            this.step_projects_row_padding(PROJECTS_ROW_PADDING_STEP, cx);
                        });
                    }),
                    Box::new(move |cx: &mut App| {
                        entity_reset.update(cx, AeraApp::reset_projects_row_padding);
                    }),
                )
            }
            14 => {
                let entity_dec = app_entity.clone();
                let entity_inc = app_entity.clone();
                let entity_reset = app_entity.clone();
                stepper_row(
                    "projects-popup-row-gap",
                    "Row Gap",
                    settings.projects_row_gap,
                    MIN_PROJECTS_ROW_GAP,
                    MAX_PROJECTS_ROW_GAP,
                    DEFAULT_PROJECTS_ROW_GAP,
                    Box::new(move |cx: &mut App| {
                        entity_dec.update(cx, |this, cx| {
                            this.step_projects_row_gap(-PROJECTS_ROW_GAP_STEP, cx);
                        });
                    }),
                    Box::new(move |cx: &mut App| {
                        entity_inc.update(cx, |this, cx| {
                            this.step_projects_row_gap(PROJECTS_ROW_GAP_STEP, cx);
                        });
                    }),
                    Box::new(move |cx: &mut App| {
                        entity_reset.update(cx, AeraApp::reset_projects_row_gap);
                    }),
                )
            }
            15 => {
                let entity_dec = app_entity.clone();
                let entity_inc = app_entity.clone();
                let entity_reset = app_entity.clone();
                stepper_row(
                    "projects-popup-font-size",
                    "Font Size",
                    settings.projects_font_size,
                    MIN_PROJECTS_FONT_SIZE,
                    MAX_PROJECTS_FONT_SIZE,
                    DEFAULT_PROJECTS_FONT_SIZE,
                    Box::new(move |cx: &mut App| {
                        entity_dec.update(cx, |this, cx| {
                            this.step_projects_font_size(-PROJECTS_FONT_SIZE_STEP, cx);
                        });
                    }),
                    Box::new(move |cx: &mut App| {
                        entity_inc.update(cx, |this, cx| {
                            this.step_projects_font_size(PROJECTS_FONT_SIZE_STEP, cx);
                        });
                    }),
                    Box::new(move |cx: &mut App| {
                        entity_reset.update(cx, AeraApp::reset_projects_font_size);
                    }),
                )
            }
            16 => {
                let entity = app_entity.clone();
                toggle_row(
                    "projects-popup-status-text",
                    "Status Text",
                    settings.projects_show_status_text,
                    Box::new(move |cx: &mut App| {
                        entity.update(cx, AeraApp::toggle_projects_show_status_text);
                    }),
                )
            }
            17 => {
                let entity = app_entity.clone();
                toggle_row(
                    "projects-popup-working-label",
                    "Show Status Labels",
                    settings.projects_show_working_label,
                    Box::new(move |cx: &mut App| {
                        entity.update(cx, AeraApp::toggle_projects_show_working_label);
                    }),
                )
            }
            18 => {
                let entity = app_entity.clone();
                toggle_row(
                    "projects-popup-show-time",
                    "Show Time",
                    settings.projects_show_time,
                    Box::new(move |cx: &mut App| {
                        entity.update(cx, AeraApp::toggle_projects_show_time);
                    }),
                )
            }
            19 => {
                let entity = app_entity.clone();
                toggle_row(
                    "projects-popup-show-turn-diff",
                    "Show Turn Diff Stats",
                    settings.projects_show_turn_diff,
                    Box::new(move |cx: &mut App| {
                        entity.update(cx, AeraApp::toggle_projects_show_turn_diff);
                    }),
                )
            }
            _ => {
                let entity = app_entity.clone();
                toggle_row(
                    "projects-popup-sort-active",
                    "Pin Active Agents to Top",
                    settings.projects_sort_active_first,
                    Box::new(move |cx: &mut App| {
                        entity.update(cx, AeraApp::toggle_projects_sort_active_first);
                    }),
                )
            }
        })
        .w_full()
        .h(px(body_h));

        let card = div()
            .id("projects-settings-popup-card")
            .debug_selector(|| "projects-settings-popup-card".to_string())
            .w(px(PROJECTS_SETTINGS_POPUP_WIDTH))
            .rounded(px(8.0))
            .bg(theme.card_bg())
            .border_1()
            .border_color(border_color)
            .shadow_lg()
            .occlude()
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .h(px(30.0))
                    .px(px(10.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(border_color)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("Projects Panel"),
                    )
                    .child(
                        div()
                            .id("projects-settings-popup-close")
                            .w(px(20.0))
                            .h(px(20.0))
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::PointingHand)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_projects_settings_popup(cx);
                            }))
                            .child(crate::icons::render_icon(
                                Icon::Close,
                                12.0,
                                theme.gutter_foreground,
                            )),
                    ),
            )
            .child(div().w_full().py(px(4.0)).child(virtual_body));

        Some(
            div()
                .id("projects-settings-popup-backdrop")
                .debug_selector(|| "projects-settings-popup-backdrop".to_string())
                .absolute()
                .inset_0()
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_projects_settings_popup(cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.close_projects_settings_popup(cx);
                    }),
                )
                .child(gpui::deferred(
                    gpui::anchored()
                        .anchor(gpui::Anchor::TopLeft)
                        .position(position)
                        .snap_to_window_with_margin(px(8.0))
                        .child(card),
                ))
                .into_any_element(),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatusDotMode {
    Spinner,
    Aura,
    Ripple,
    Breathe,
    SolidLive,
    MutedDot,
    SolidError,
    SolidSaved,
}

impl StatusDotMode {
    const fn from_status(
        status: ProjectAgentStatus,
        indicator_style: ProjectsIndicatorStyle,
        idle_indicator: ProjectsIdleIndicator,
    ) -> Option<Self> {
        match status {
            ProjectAgentStatus::Streaming => match indicator_style {
                ProjectsIndicatorStyle::Dot => Some(Self::Ripple),
                ProjectsIndicatorStyle::Aura => Some(Self::Aura),
                ProjectsIndicatorStyle::Spinner | ProjectsIndicatorStyle::Avatar => {
                    Some(Self::Spinner)
                }
            },
            ProjectAgentStatus::NeedsApproval => Some(Self::Ripple),
            ProjectAgentStatus::Connecting | ProjectAgentStatus::Reconnecting(_) => {
                Some(Self::Breathe)
            }
            ProjectAgentStatus::FinishedUnread => Some(Self::SolidLive),
            ProjectAgentStatus::Live => match idle_indicator {
                ProjectsIdleIndicator::Hidden => None,
                ProjectsIdleIndicator::MutedDot => Some(Self::MutedDot),
                ProjectsIdleIndicator::GreenDot => Some(Self::SolidLive),
            },
            ProjectAgentStatus::Error => Some(Self::SolidError),
            ProjectAgentStatus::Saved => Some(Self::SolidSaved),
        }
    }
}

/// Zero-allocation status dot element for project agent rows.
///
/// Checks viewport clip intersection before requesting a tick on the shared 12 fps
/// pulse clock so off-screen streaming rows schedule zero redraws.
#[derive(Clone, Copy, Debug)]
struct ProjectStatusDotElement {
    color: gpui::Rgba,
    mode: StatusDotMode,
    size: f32,
}

fn paint_centered_circle(
    window: &mut Window,
    center: gpui::Point<gpui::Pixels>,
    diameter: f32,
    fill: gpui::Rgba,
    border_width: f32,
    border_color: gpui::Rgba,
) {
    let clamped = diameter.max(0.0);
    let r = px(clamped * 0.5);
    let d = px(clamped);
    let border_edges = if border_width > 0.0 {
        Edges::all(px(border_width))
    } else {
        Edges::default()
    };
    window.paint_quad(quad(
        Bounds::new(point(center.x - r, center.y - r), size(d, d)),
        Corners::all(r),
        fill,
        border_edges,
        border_color,
        BorderStyle::default(),
    ));
}

impl gpui::Element for ProjectStatusDotElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let dim = if self.size.is_finite() {
            self.size.max(4.0)
        } else {
            STATUS_INDICATOR_SIZE
        };
        let style = gpui::Style {
            size: gpui::Size {
                width: px(dim).into(),
                height: px(dim).into(),
            },
            flex_shrink: 0.0,
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<gpui::Pixels>,
        (): &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<gpui::Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !aera_ui::text_input::bounds_visible_in_mask(bounds, window) {
            return;
        }
        let center = point(
            bounds.origin.x + bounds.size.width * 0.5,
            bounds.origin.y + bounds.size.height * 0.5,
        );
        let dot_color = self.color;
        let dim = if self.size.is_finite() {
            self.size.max(4.0)
        } else {
            STATUS_INDICATOR_SIZE
        };
        let scale = (dim / STATUS_INDICATOR_SIZE).max(0.5);
        match self.mode {
            StatusDotMode::Aura => {}
            StatusDotMode::Spinner => {
                let delta = next_synced_pulse_delta(window, cx, Duration::from_millis(900));
                let t = if delta.is_finite() {
                    delta.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let radius = 4.8_f32 * scale;
                let stroke_f = (1.35 * scale).clamp(1.0, 3.5);
                let ring_d = radius * 2.0 + stroke_f;
                let ring_r = px(ring_d * 0.5);
                window.paint_quad(quad(
                    Bounds::new(
                        point(center.x - ring_r, center.y - ring_r),
                        size(px(ring_d), px(ring_d)),
                    ),
                    Corners::all(ring_r),
                    gpui::transparent_black(),
                    Edges::all(px(stroke_f)),
                    dot_color.alpha(0.14),
                    BorderStyle::default(),
                ));

                // Fading comet tail drawn with pure GPU circle quads (zero path allocations).
                let start_angle = t * TAU - std::f32::consts::FRAC_PI_2;
                let sweep = TAU * 0.44;
                let segments: u16 = 10;
                for seg in 0_u16..segments {
                    let frac = f32::from(seg + 1) / f32::from(segments);
                    let angle = start_angle + frac * sweep;
                    let pt = point(
                        center.x + px(radius * angle.cos()),
                        center.y + px(radius * angle.sin()),
                    );
                    let dot_dia = (stroke_f * (0.65 + 0.5 * frac)).clamp(1.0, 4.5);
                    paint_centered_circle(
                        window,
                        pt,
                        dot_dia,
                        dot_color.alpha(frac * frac),
                        0.0,
                        gpui::Rgba::default(),
                    );
                }
            }
            StatusDotMode::Ripple => {
                let delta = next_synced_pulse_delta(
                    window,
                    cx,
                    Duration::from_millis(STATUS_RIPPLE_DURATION_MS),
                );
                let t = if delta.is_finite() {
                    delta.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let breathe = 0.5 - 0.5 * (t * TAU).cos();
                let inv = 1.0 - t;
                let eased = 1.0 - inv * inv;
                let fade = inv * inv;

                if t > 0.0 {
                    let ripple_dia = (6.5 + 7.5 * eased) * scale;
                    paint_centered_circle(
                        window,
                        center,
                        ripple_dia,
                        dot_color.alpha(0.16 * fade),
                        (1.1 * scale).clamp(0.8, 3.0),
                        dot_color.alpha(0.55 * fade),
                    );
                }
                paint_centered_circle(
                    window,
                    center,
                    10.5 * scale,
                    dot_color.alpha(0.20 + 0.12 * breathe),
                    0.0,
                    gpui::Rgba::default(),
                );
                let core_dia = (6.5 + 0.7 * breathe) * scale;
                paint_centered_circle(
                    window,
                    center,
                    core_dia,
                    dot_color.alpha(0.86 + 0.14 * breathe),
                    0.0,
                    gpui::Rgba::default(),
                );
            }
            StatusDotMode::Breathe => {
                let delta = next_synced_pulse_delta(
                    window,
                    cx,
                    Duration::from_millis(AURA_BREATHE_DURATION_MS),
                );
                let t = if delta.is_finite() {
                    delta.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let breathe = 0.5 - 0.5 * (t * TAU).cos();
                paint_centered_circle(
                    window,
                    center,
                    11.0 * scale,
                    dot_color.alpha(0.14 + 0.20 * breathe),
                    0.0,
                    gpui::Rgba::default(),
                );
                paint_centered_circle(
                    window,
                    center,
                    6.5 * scale,
                    dot_color.alpha(0.65 + 0.35 * breathe),
                    0.0,
                    gpui::Rgba::default(),
                );
            }
            StatusDotMode::SolidLive | StatusDotMode::SolidError => {
                paint_centered_circle(
                    window,
                    center,
                    7.0 * scale,
                    dot_color,
                    0.0,
                    gpui::Rgba::default(),
                );
            }
            StatusDotMode::MutedDot => {
                paint_centered_circle(
                    window,
                    center,
                    5.5 * scale,
                    dot_color,
                    0.0,
                    gpui::Rgba::default(),
                );
            }
            StatusDotMode::SolidSaved => {
                paint_centered_circle(
                    window,
                    center,
                    6.5 * scale,
                    dot_color,
                    0.0,
                    gpui::Rgba::default(),
                );
            }
        }
    }
}

fn item_subagents_expanded(
    item: &ProjectAgentItem,
    expanded_subagent_parents: &HashSet<String>,
    search_query_lower: Option<&str>,
) -> bool {
    !item.subagents.is_empty()
        && (search_query_lower.is_some_and(|q| {
            item.subagents.iter().any(|sub| {
                contains_icase(&sub.title, q)
                    || sub
                        .model_label
                        .as_deref()
                        .is_some_and(|m| contains_icase(m, q))
                    || sub
                        .description
                        .as_deref()
                        .is_some_and(|d| contains_icase(d, q))
            })
        }) || expanded_subagent_parents.contains(item.pin_key.as_ref()))
}

fn sub_has_subtitle(sub: &SubagentSummary) -> bool {
    sub.model_label
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || sub
            .description
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
}

fn sync_projects_tree_list_state(
    list_state: &gpui::ListState,
    prev_keys: &[u64],
    prev_layout_fp: u64,
    prev_search_changed: bool,
    new_keys: &[u64],
    new_layout_fp: u64,
    estimated_row_height: gpui::Pixels,
) {
    let new_len = new_keys.len();
    if new_len == 0 {
        if list_state.item_count() != 0 {
            list_state.reset(0);
        }
        return;
    }

    if list_state.item_count() != prev_keys.len() || prev_keys.is_empty() || prev_search_changed {
        list_state.reset_with_uniform_height(new_len, estimated_row_height);
        return;
    }

    if prev_keys == new_keys {
        if prev_layout_fp != new_layout_fp {
            list_state.remeasure();
        }
        return;
    }

    let min_len = prev_keys.len().min(new_len);
    let mut prefix = 0;
    while prefix < min_len && prev_keys[prefix] == new_keys[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < (min_len - prefix)
        && prev_keys[prev_keys.len() - 1 - suffix] == new_keys[new_len - 1 - suffix]
    {
        suffix += 1;
    }

    let old_end = prev_keys.len() - suffix;
    let new_mid = new_len - prefix - suffix;
    if old_end - prefix == new_mid {
        if prev_layout_fp == new_layout_fp {
            list_state.remeasure_items(prefix..old_end);
        } else {
            list_state.remeasure();
        }
    } else {
        list_state.splice(prefix..old_end, new_mid);
        if prev_layout_fp != new_layout_fp {
            list_state.remeasure();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_project(key: &str, name: &str, is_current: bool) -> ProjectTreeSeed {
        ProjectTreeSeed {
            key: key.to_string(),
            name: name.to_string(),
            subtitle: key.to_string(),
            is_current,
            kind: ProjectNodeKind::Local {
                path: key.to_string(),
            },
        }
    }

    fn sample_saved_record(id: &str, cwd: &str, title: &str, updated_at: i64) -> SavedAgentSession {
        SavedAgentSession {
            id: id.to_string(),
            agent_id: "claude".to_string(),
            agent_name: "Claude".to_string(),
            profile: "Default".to_string(),
            cwd: cwd.to_string(),
            title: title.to_string(),
            message_count: 2,
            prompt_count: 1,
            items_json: String::new(),
            created_at: updated_at,
            updated_at,
            remote_host_id: None,
            last_seq: 1,
            role_id: None,
            role_name: None,
            custom_title: None,
            subagents: Vec::new(),
        }
    }

    fn saved_seeds(records: &[SavedAgentSession]) -> Vec<SavedSessionSeed<'_>> {
        records
            .iter()
            .map(|saved| SavedSessionSeed {
                saved,
                project_key: saved.cwd.clone(),
                worktree_branch: None,
                host_label: None,
            })
            .collect()
    }

    #[test]
    fn sorts_by_last_turn_dedups_and_caps_saved_at_five() {
        let proj = "/tmp/repo-a";
        let running = vec![RunningSessionSeed {
            id: 1,
            persistent_id: Some("s-7".to_string()),
            model_session_id: "s-7".to_string(),
            project_key: proj.to_string(),
            worktree_branch: None,
            agent_name: "Claude".to_string(),
            profile: None,
            role_name: Some("Performance Profiler".to_string()),
            title: "Active streaming turn".to_string(),
            status: ProjectAgentStatus::Streaming,
            is_remote: false,
            host_label: None,
            last_turn_at: 500,
            streaming_started_at: None,
            sort_at: 500,
            activity_seq: 9,
            subagents: Vec::new(),
        }];
        let saved = vec![
            sample_saved_record("s-1", proj, "Oldest 1", 100),
            sample_saved_record("s-2", proj, "Saved 2", 200),
            sample_saved_record("s-3", proj, "Saved 3", 300),
            sample_saved_record("s-4", proj, "Saved 4", 400),
            sample_saved_record("s-5", proj, "Saved 5", 450),
            sample_saved_record("s-6", proj, "Saved 6", 600),
            sample_saved_record("s-7", proj, "Duplicate of running", 500),
            sample_saved_record("s-8", proj, "Newest saved 8", 700),
        ];

        let collapsed = HashSet::new();
        let limits = HashMap::new();
        let groups = assemble_projects_tree(
            vec![sample_project(proj, "repo-a", true)],
            running,
            Vec::new(),
            saved_seeds(&saved),
            &collapsed,
            &limits,
            "",
        );

        assert_eq!(groups.len(), 1);
        let group = &groups[0];
        assert_eq!(group.agents.len(), 5);
        assert_eq!(group.remaining_saved_count, 3);
        let times: Vec<i64> = group.agents.iter().map(|a| a.last_turn_at).collect();
        assert_eq!(times, vec![700, 600, 500, 450, 400]);
        assert_eq!(group.agents[2].status, ProjectAgentStatus::Streaming);
        assert_eq!(
            group.agents[2].role_name.as_deref(),
            Some("Performance Profiler")
        );
        assert!(group.agents[2].matches_query("profiler"));
    }

    #[test]
    fn new_empty_running_session_sorts_by_creation_time_without_turn_timestamp() {
        let proj = "/tmp/repo-a";
        let running = vec![RunningSessionSeed {
            id: 1,
            persistent_id: None,
            model_session_id: "draft-1".to_string(),
            project_key: proj.to_string(),
            worktree_branch: None,
            agent_name: "Google Antigravity".to_string(),
            profile: None,
            role_name: None,
            title: "Google Antigravity #2".to_string(),
            status: ProjectAgentStatus::Live,
            is_remote: false,
            host_label: None,
            last_turn_at: 0,
            streaming_started_at: None,
            sort_at: 800,
            activity_seq: 2,
            subagents: Vec::new(),
        }];
        let saved = vec![
            sample_saved_record("s-1", proj, "Saved 1", 100),
            sample_saved_record("s-2", proj, "Saved 2", 400),
            sample_saved_record("s-3", proj, "Saved 3", 500),
            sample_saved_record("s-4", proj, "Saved 4", 600),
            sample_saved_record("s-5", proj, "Saved 5", 700),
        ];

        let groups = assemble_projects_tree(
            vec![sample_project(proj, "repo-a", true)],
            running,
            Vec::new(),
            saved_seeds(&saved),
            &HashSet::new(),
            &HashMap::new(),
            "",
        );

        let group = &groups[0];
        assert_eq!(group.agents.len(), 5);
        assert_eq!(group.remaining_saved_count, 1);
        assert_eq!(group.agents[0].title, "Google Antigravity #2");
        assert_eq!(group.agents[0].last_turn_at, 0);
        assert_eq!(group.agents[0].subtitle.as_ref(), "Google Antigravity");
        let tail_times: Vec<i64> = group.agents[1..].iter().map(|a| a.last_turn_at).collect();
        assert_eq!(tail_times, vec![700, 600, 500, 400]);

        // Once a newer turn happens in another session, it moves above the older empty chat.
        let newer_saved = vec![sample_saved_record("s-6", proj, "Newer turn", 900)];
        let after_newer_turn = assemble_projects_tree(
            vec![sample_project(proj, "repo-a", true)],
            vec![RunningSessionSeed {
                id: 1,
                persistent_id: None,
                model_session_id: "draft-1".to_string(),
                project_key: proj.to_string(),
                worktree_branch: None,
                agent_name: "Google Antigravity".to_string(),
                profile: None,
                role_name: None,
                title: "Google Antigravity #2".to_string(),
                status: ProjectAgentStatus::Live,
                is_remote: false,
                host_label: None,
                last_turn_at: 0,
                streaming_started_at: None,
                sort_at: 800,
                activity_seq: 2,
                subagents: Vec::new(),
            }],
            Vec::new(),
            saved_seeds(&newer_saved),
            &HashSet::new(),
            &HashMap::new(),
            "",
        );
        assert_eq!(after_newer_turn[0].agents[0].title, "Newer turn");
        assert_eq!(after_newer_turn[0].agents[1].title, "Google Antigravity #2");
    }

    #[test]
    fn show_more_expands_saved_limit_and_filter_matches_sessions() {
        let proj = "/tmp/repo-a";
        let saved: Vec<_> = (1..=8)
            .map(|i| sample_saved_record(&format!("s-{i}"), proj, &format!("Task {i}"), i * 10))
            .collect();

        let collapsed = HashSet::new();
        let mut limits = HashMap::new();
        limits.insert(proj.to_string(), 10);

        let expanded = assemble_projects_tree(
            vec![sample_project(proj, "repo-a", false)],
            Vec::new(),
            Vec::new(),
            saved_seeds(&saved),
            &collapsed,
            &limits,
            "",
        );
        assert_eq!(expanded[0].agents.len(), 8);
        assert_eq!(expanded[0].remaining_saved_count, 0);

        let mut collapsed_all = HashSet::new();
        collapsed_all.insert(proj.to_string());
        let collapsed_groups = assemble_projects_tree(
            vec![sample_project(proj, "repo-a", false)],
            Vec::new(),
            Vec::new(),
            saved_seeds(&saved),
            &collapsed_all,
            &HashMap::new(),
            "",
        );
        assert!(collapsed_groups[0].collapsed);
        assert!(collapsed_groups[0].agents.is_empty());

        let filtered = assemble_projects_tree(
            vec![sample_project(proj, "repo-a", false)],
            Vec::new(),
            Vec::new(),
            saved_seeds(&saved),
            &collapsed_all,
            &HashMap::new(),
            "task 2",
        );
        assert_eq!(filtered.len(), 1);
        assert!(!filtered[0].collapsed);
        assert_eq!(filtered[0].agents.len(), 1);
        assert_eq!(filtered[0].agents[0].title, "Task 2");
    }

    #[test]
    fn sorts_projects_by_latest_turn_instead_of_click_order() {
        let proj_a = "/tmp/repo-alpha";
        let proj_b = "/tmp/repo-beta";
        let proj_c = "/tmp/repo-gamma";

        let saved_initial = vec![
            sample_saved_record("s-a", proj_a, "Alpha turn", 200),
            sample_saved_record("s-b", proj_b, "Beta turn", 500),
        ];

        // Even though proj_a is first in input (MRU) and marked current, proj_b has the newest
        // turn (500 > 200) so proj_b stays on top, followed by proj_a, and proj_c (0 turns) last.
        let groups = assemble_projects_tree(
            vec![
                sample_project(proj_a, "alpha", true),
                sample_project(proj_c, "gamma", false),
                sample_project(proj_b, "beta", false),
            ],
            Vec::new(),
            Vec::new(),
            saved_seeds(&saved_initial),
            &HashSet::new(),
            &HashMap::new(),
            "",
        );
        let keys: Vec<&str> = groups.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, vec![proj_b, proj_a, proj_c]);

        let saved_updated = vec![sample_saved_record("s-b", proj_b, "Beta turn", 500)];

        // Once proj_a gets a newer turn (900 > 500), proj_a floats to the top.
        let updated = assemble_projects_tree(
            vec![
                sample_project(proj_c, "gamma", true),
                sample_project(proj_b, "beta", false),
                sample_project(proj_a, "alpha", false),
            ],
            vec![RunningSessionSeed {
                id: 1,
                persistent_id: Some("s-a-live".to_string()),
                model_session_id: "s-a-live".to_string(),
                project_key: proj_a.to_string(),
                worktree_branch: None,
                agent_name: "Claude".to_string(),
                profile: None,
                role_name: None,
                title: "New turn in alpha".to_string(),
                status: ProjectAgentStatus::Streaming,
                is_remote: false,
                host_label: None,
                last_turn_at: 900,
                streaming_started_at: None,
                sort_at: 900,
                activity_seq: 1,
                subagents: Vec::new(),
            }],
            Vec::new(),
            saved_seeds(&saved_updated),
            &HashSet::new(),
            &HashMap::new(),
            "",
        );
        let updated_keys: Vec<&str> = updated.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(updated_keys, vec![proj_a, proj_b, proj_c]);
    }

    #[test]
    fn status_badge_only_shows_pill_for_needs_approval_and_tooltips_cover_live_states() {
        assert_eq!(
            ProjectAgentStatus::NeedsApproval.badge_label(),
            Some("Needs approval")
        );
        assert_eq!(ProjectAgentStatus::Streaming.badge_label(), None);
        assert_eq!(ProjectAgentStatus::Connecting.badge_label(), None);
        assert_eq!(ProjectAgentStatus::Reconnecting(2).badge_label(), None);
        assert_eq!(ProjectAgentStatus::Live.badge_label(), None);
        assert_eq!(ProjectAgentStatus::Saved.badge_label(), None);

        assert_eq!(
            ProjectAgentStatus::Streaming.status_tooltip(),
            Some("Working…")
        );
        assert_eq!(
            ProjectAgentStatus::Connecting.status_tooltip(),
            Some("Connecting…")
        );
        assert_eq!(
            ProjectAgentStatus::Reconnecting(1).status_tooltip(),
            Some("Reconnecting…")
        );
        assert_eq!(
            ProjectAgentStatus::NeedsApproval.status_tooltip(),
            Some("Needs approval")
        );
        assert_eq!(
            ProjectAgentStatus::Live.status_tooltip(),
            Some("Live session")
        );
        assert_eq!(ProjectAgentStatus::Saved.status_tooltip(), None);
    }

    #[test]
    fn pinned_sessions_collect_across_projects_survive_collapse_cap_and_filter() {
        let proj_a = "/tmp/repo-alpha";
        let proj_b = "/tmp/repo-beta";

        let running = vec![RunningSessionSeed {
            id: 7,
            persistent_id: Some("a-live".to_string()),
            model_session_id: "a-live".to_string(),
            project_key: proj_a.to_string(),
            worktree_branch: None,
            agent_name: "Claude".to_string(),
            profile: None,
            role_name: None,
            title: "Alpha live work".to_string(),
            status: ProjectAgentStatus::Streaming,
            is_remote: false,
            host_label: None,
            last_turn_at: 900,
            streaming_started_at: None,
            sort_at: 900,
            activity_seq: 3,
            subagents: Vec::new(),
        }];
        // Project B has 7 saved sessions; `b-old` is the oldest (outside the 5-session cap).
        let saved = vec![
            sample_saved_record("a-live", proj_a, "Duplicate saved row", 900),
            sample_saved_record("b-old", proj_b, "Beta oldest pinned", 100),
            sample_saved_record("b-2", proj_b, "Beta 2", 200),
            sample_saved_record("b-3", proj_b, "Beta 3", 300),
            sample_saved_record("b-4", proj_b, "Beta 4", 400),
            sample_saved_record("b-5", proj_b, "Beta 5", 500),
            sample_saved_record("b-6", proj_b, "Beta 6", 600),
            sample_saved_record("b-7", proj_b, "Beta 7", 700),
        ];

        // Collapse project A and pin in explicit order: b-old first, then a-live.
        let mut collapsed = HashSet::new();
        collapsed.insert(proj_a.to_string());
        let pinned_ids = vec!["b-old".to_string(), "a-live".to_string()];

        let assembled = assemble_projects_tree_with_pinned(
            vec![
                sample_project(proj_a, "alpha", true),
                sample_project(proj_b, "beta", false),
            ],
            running,
            Vec::new(),
            saved_seeds(&saved),
            &collapsed,
            &HashMap::new(),
            &pinned_ids,
            &[],
            "",
            false,
        );

        // Pinned keeps exact pin order, includes collapsed project A (live, deduped) and
        // past-the-cap session `b-old` from project B.
        assert_eq!(assembled.pinned.len(), 2);
        assert_eq!(assembled.pinned[0].project_name.as_ref(), "beta");
        assert_eq!(assembled.pinned[0].item.pin_key, "b-old");
        assert!(assembled.pinned[0].item.is_pinned);
        assert_eq!(assembled.pinned[1].project_name.as_ref(), "alpha");
        assert_eq!(assembled.pinned[1].item.pin_key, "a-live");
        assert_eq!(
            assembled.pinned[1].item.status,
            ProjectAgentStatus::Streaming
        );
        assert!(assembled.pinned[1].item.is_pinned);

        // Filtering by project name narrows pinned entries to that project.
        let filtered_by_proj = assemble_projects_tree_with_pinned(
            vec![
                sample_project(proj_a, "alpha", true),
                sample_project(proj_b, "beta", false),
            ],
            Vec::new(),
            Vec::new(),
            saved_seeds(&saved),
            &collapsed,
            &HashMap::new(),
            &pinned_ids,
            &[],
            "beta",
            false,
        );
        assert_eq!(filtered_by_proj.pinned.len(), 1);
        assert_eq!(filtered_by_proj.pinned[0].item.pin_key, "b-old");
    }

    #[test]
    fn subtitle_prefix_and_relative_time_formatting() {
        let simple = build_subtitle_prefix("Claude", None, None);
        assert_eq!(simple.as_ref(), "Claude");
        assert_eq!(format_agent_subtitle(&simple, 0, 1000).as_ref(), "Claude");
        assert_eq!(
            format_agent_subtitle(&simple, 940, 1000).as_ref(),
            "Claude · 1m ago"
        );

        let full = build_subtitle_prefix("Google Antigravity", Some("work"), Some("feat/lsp"));
        assert_eq!(full.as_ref(), "Google Antigravity (work) · feat/lsp");
        assert_eq!(
            format_agent_subtitle(&full, 995, 1000).as_ref(),
            "Google Antigravity (work) · feat/lsp · just now"
        );
    }

    #[gpui::test]
    fn offscreen_pulsing_status_dot_does_not_schedule_redraw_ticks(cx: &mut gpui::TestAppContext) {
        use gpui::TestBackgroundExecutorExt as _;
        use std::cell::Cell;
        use std::rc::Rc;

        struct ClipHostView {
            offset_y: f32,
            draws: Rc<Cell<usize>>,
        }

        impl gpui::Render for ClipHostView {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                self.draws.set(self.draws.get() + 1);
                div().w(px(40.0)).h(px(40.0)).overflow_hidden().child(
                    div().mt(px(self.offset_y)).child(ProjectStatusDotElement {
                        color: gpui::rgb(0xffaa55),
                        mode: StatusDotMode::Ripple,
                        size: STATUS_INDICATOR_SIZE,
                    }),
                )
            }
        }

        let draws = Rc::new(Cell::new(0));
        let draws_clone = Rc::clone(&draws);
        let (view, mut cx) = cx.add_window_view(move |_, _| ClipHostView {
            offset_y: 200.0,
            draws: draws_clone,
        });
        let cx = &mut cx;

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let baseline_offscreen = draws.get();
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked_with_frame();
        assert_eq!(
            draws.get(),
            baseline_offscreen,
            "off-screen pulsing dot must not schedule 12 fps redraw ticks"
        );

        view.update(cx, |v, cx| {
            v.offset_y = 4.0;
            cx.notify();
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let baseline_visible = draws.get();
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked_with_frame();
        assert!(
            draws.get() > baseline_visible,
            "visible pulsing dot must advance via the shared 12 fps pulse clock"
        );
    }

    #[gpui::test]
    fn projects_panel_suppresses_hover_on_scroll_until_pointer_moves(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::app::{AeraApp, PanelContent, PanelId, init};
        use gpui::{Modifiers, MouseMoveEvent, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase};

        cx.update(init);

        let root = std::env::temp_dir().join(format!(
            "aera-projects-scroll-hover-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&root).expect("temp dir");
        let root_str = root.to_string_lossy().to_string();

        let (app, mut cx) =
            cx.add_window_view(|window, cx| AeraApp::new_for_test(root.clone(), window, cx));
        let cx = &mut cx;
        cx.run_until_parked();

        app.update(cx, |app, cx| {
            app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
            app.project_popover.recent_projects = vec![root_str.clone()];
            app.projects_panel.ui_revision += 1;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.activate_window();
            window.draw(cx).clear(cx);
        });

        let cursor = cx
            .debug_bounds("projects-tree-scroll")
            .expect("projects-tree-scroll bounds")
            .center();

        cx.simulate_event(ScrollEvent {
            position: cursor,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(app.read_with(cx, |a, _| a.projects_panel.suppress_hover_on_scroll));

        cx.simulate_event(MouseMoveEvent {
            position: point(cursor.x + px(4.0), cursor.y),
            pressed_button: None,
            modifiers: Modifiers::default(),
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(!app.read_with(cx, |a, _| a.projects_panel.suppress_hover_on_scroll));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn project_agent_item_search_matches_nested_subagent_titles() {
        let mut saved = sample_saved_record("parent-1", "/tmp/repo", "Main thread", 100);
        saved.subagents = vec![SubagentSummary {
            session_id: "sub-1".to_string(),
            parent_session_id: "parent-1".to_string(),
            depth: 0,
            title: "Why AnyDiff tests are slow".to_string(),
            description: Some("Profiles swift test build".to_string()),
            model_label: Some("6 Luna".to_string()),
            cwd: None,
            state: SubagentWorkState::Unconfirmed,
            can_cancel: false,
            has_pending_approval: false,
            tool_count: 4,
            latest_activity: None,
            order: 0,
        }];
        let seed = SavedSessionSeed {
            saved: &saved,
            project_key: "/tmp/repo".to_string(),
            worktree_branch: None,
            host_label: None,
        };
        let item = saved_seed_into_item(&seed, false);
        assert_eq!(item.subagents.len(), 1);
        assert!(item.matches_query("anydiff"));
        assert!(item.matches_query("swift test"));
        assert!(item.matches_query("6 luna"));
        assert!(!item.matches_query("unrelated-term"));

        // `saved_seed_matches_query` and full tree assembly must also match saved subagents.
        assert!(saved_seed_matches_query(&seed, "anydiff"));
        assert!(saved_seed_matches_query(&seed, "6 luna"));
        assert!(!saved_seed_matches_query(&seed, "unrelated-term"));

        let assembled = assemble_projects_tree(
            vec![sample_project("/tmp/repo", "repo", true)],
            Vec::new(),
            Vec::new(),
            vec![seed],
            &HashSet::new(),
            &HashMap::new(),
            "anydiff",
        );
        assert_eq!(assembled.len(), 1);
        assert_eq!(assembled[0].agents.len(), 1);

        // Errored subagent status must be static (no 12fps ripple) and show "Error" tooltip.
        assert_eq!(
            StatusDotMode::from_status(
                ProjectAgentStatus::Error,
                ProjectsIndicatorStyle::Spinner,
                ProjectsIdleIndicator::Hidden,
            ),
            Some(StatusDotMode::SolidError)
        );
        assert_eq!(ProjectAgentStatus::Error.status_tooltip(), Some("Error"));
    }

    #[test]
    fn indicator_modes_subtitles_and_active_first_sorting() {
        assert_eq!(
            StatusDotMode::from_status(
                ProjectAgentStatus::Streaming,
                ProjectsIndicatorStyle::Spinner,
                ProjectsIdleIndicator::Hidden,
            ),
            Some(StatusDotMode::Spinner)
        );
        assert_eq!(
            StatusDotMode::from_status(
                ProjectAgentStatus::Streaming,
                ProjectsIndicatorStyle::Dot,
                ProjectsIdleIndicator::Hidden,
            ),
            Some(StatusDotMode::Ripple)
        );
        assert_eq!(
            StatusDotMode::from_status(
                ProjectAgentStatus::Streaming,
                ProjectsIndicatorStyle::Aura,
                ProjectsIdleIndicator::Hidden,
            ),
            Some(StatusDotMode::Aura)
        );
        assert_eq!(
            StatusDotMode::from_status(
                ProjectAgentStatus::FinishedUnread,
                ProjectsIndicatorStyle::Spinner,
                ProjectsIdleIndicator::Hidden,
            ),
            Some(StatusDotMode::SolidLive)
        );
        assert_eq!(
            StatusDotMode::from_status(
                ProjectAgentStatus::Live,
                ProjectsIndicatorStyle::Spinner,
                ProjectsIdleIndicator::Hidden,
            ),
            None
        );
        assert_eq!(
            StatusDotMode::from_status(
                ProjectAgentStatus::Live,
                ProjectsIndicatorStyle::Spinner,
                ProjectsIdleIndicator::MutedDot,
            ),
            Some(StatusDotMode::MutedDot)
        );
        assert_eq!(
            StatusDotMode::from_status(
                ProjectAgentStatus::Live,
                ProjectsIndicatorStyle::Spinner,
                ProjectsIdleIndicator::GreenDot,
            ),
            Some(StatusDotMode::SolidLive)
        );

        let prefix = SharedString::from("Google Antigravity");
        assert_eq!(
            format_agent_status_subtitle(
                &prefix,
                ProjectAgentStatus::Streaming,
                1000,
                Some(820),
                1000,
                true,
                true,
                true,
            )
            .as_ref(),
            "Working · 3m"
        );
        assert_eq!(
            format_agent_status_subtitle(
                &prefix,
                ProjectAgentStatus::Streaming,
                1000,
                Some(990),
                1000,
                true,
                true,
                true,
            )
            .as_ref(),
            "Working · now"
        );
        assert_eq!(
            format_agent_status_subtitle(
                &prefix,
                ProjectAgentStatus::Streaming,
                1000,
                Some(990),
                1000,
                true,
                true,
                false,
            )
            .as_ref(),
            "Working"
        );
        assert_eq!(
            format_agent_status_subtitle(
                &prefix,
                ProjectAgentStatus::Streaming,
                1000,
                Some(990),
                1000,
                true,
                false,
                true,
            )
            .as_ref(),
            "now"
        );
        assert_eq!(
            format_agent_status_subtitle(
                &prefix,
                ProjectAgentStatus::Streaming,
                1000,
                Some(990),
                1000,
                true,
                false,
                false,
            )
            .as_ref(),
            ""
        );
        assert_eq!(
            format_agent_status_subtitle(
                &prefix,
                ProjectAgentStatus::FinishedUnread,
                940,
                None,
                1000,
                true,
                true,
                true,
            )
            .as_ref(),
            "Done · 1m"
        );
        assert_eq!(
            format_agent_status_subtitle(
                &prefix,
                ProjectAgentStatus::FinishedUnread,
                940,
                None,
                1000,
                true,
                true,
                false,
            )
            .as_ref(),
            "Done"
        );
        assert_eq!(
            format_agent_status_subtitle(
                &prefix,
                ProjectAgentStatus::FinishedUnread,
                760,
                None,
                1000,
                true,
                false,
                true,
            )
            .as_ref(),
            "4m"
        );
        assert_eq!(
            format_agent_status_subtitle(
                &prefix,
                ProjectAgentStatus::Error,
                880,
                None,
                1000,
                true,
                true,
                true,
            )
            .as_ref(),
            "Failed · 2m"
        );
        assert_eq!(
            format_agent_status_subtitle(
                &prefix,
                ProjectAgentStatus::Streaming,
                820,
                Some(820),
                1000,
                false,
                true,
                true,
            )
            .as_ref(),
            "Google Antigravity · 3m ago"
        );
        assert_eq!(
            format_agent_status_subtitle(
                &prefix,
                ProjectAgentStatus::Live,
                820,
                None,
                1000,
                true,
                true,
                false,
            )
            .as_ref(),
            "Google Antigravity"
        );

        let proj = "/tmp/repo-sort";
        let running = vec![
            RunningSessionSeed {
                id: 1,
                persistent_id: Some("idle-new".to_string()),
                model_session_id: "idle-new".to_string(),
                project_key: proj.to_string(),
                worktree_branch: None,
                agent_name: "Antigravity".to_string(),
                profile: None,
                role_name: None,
                title: "Idle newer".to_string(),
                status: ProjectAgentStatus::Live,
                is_remote: false,
                host_label: None,
                last_turn_at: 900,
                streaming_started_at: None,
                sort_at: 900,
                activity_seq: 3,
                subagents: Vec::new(),
            },
            RunningSessionSeed {
                id: 2,
                persistent_id: Some("work-old".to_string()),
                model_session_id: "work-old".to_string(),
                project_key: proj.to_string(),
                worktree_branch: None,
                agent_name: "Antigravity".to_string(),
                profile: None,
                role_name: None,
                title: "Working older".to_string(),
                status: ProjectAgentStatus::Streaming,
                is_remote: false,
                host_label: None,
                last_turn_at: 700,
                streaming_started_at: Some(700),
                sort_at: 700,
                activity_seq: 2,
                subagents: Vec::new(),
            },
            RunningSessionSeed {
                id: 3,
                persistent_id: Some("done-mid".to_string()),
                model_session_id: "done-mid".to_string(),
                project_key: proj.to_string(),
                worktree_branch: None,
                agent_name: "Antigravity".to_string(),
                profile: None,
                role_name: None,
                title: "Done unread".to_string(),
                status: ProjectAgentStatus::FinishedUnread,
                is_remote: false,
                host_label: None,
                last_turn_at: 800,
                streaming_started_at: None,
                sort_at: 800,
                activity_seq: 1,
                subagents: Vec::new(),
            },
        ];

        let mut collapsed = HashSet::new();
        let active_first = assemble_projects_tree_with_pinned(
            vec![sample_project(proj, "repo-sort", true)],
            running.clone(),
            Vec::new(),
            Vec::new(),
            &collapsed,
            &HashMap::new(),
            &[],
            &[],
            "",
            true,
        );
        let titles: Vec<&str> = active_first.groups[0]
            .agents
            .iter()
            .map(|a| a.title.as_ref())
            .collect();
        assert_eq!(titles, vec!["Working older", "Done unread", "Idle newer"]);
        assert_eq!(
            active_first.groups[0].rollup_status,
            Some(ProjectAgentStatus::Streaming)
        );

        collapsed.insert(proj.to_string());
        let collapsed_tree = assemble_projects_tree_with_pinned(
            vec![sample_project(proj, "repo-sort", true)],
            running,
            Vec::new(),
            Vec::new(),
            &collapsed,
            &HashMap::new(),
            &[],
            &[],
            "",
            true,
        );
        assert!(collapsed_tree.groups[0].collapsed);
        assert!(collapsed_tree.groups[0].agents.is_empty());
        assert_eq!(
            collapsed_tree.groups[0].rollup_status,
            Some(ProjectAgentStatus::Streaming)
        );
    }

    #[gpui::test]
    fn projects_settings_popup_lifecycle_and_mutual_dismissal(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "aera-proj-settings-popup-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::create_dir_all(&root);
        let (app, mut cx) =
            cx.add_window_view(|window, cx| AeraApp::new_for_test(root.clone(), window, cx));
        let cx = &mut cx;
        cx.run_until_parked();
        app.update(cx, |app, cx| {
            app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
            app.projects_panel.context_menu = Some(ProjectSessionContextMenu {
                project_kind: Arc::new(ProjectNodeKind::Local {
                    path: root.to_string_lossy().to_string(),
                }),
                target: ProjectContextMenuTarget::Project {
                    key: root.to_string_lossy().to_string(),
                },
                position: gpui::point(px(10.0), px(10.0)),
            });
            app.settings_ui.popup_open = true;
        });

        // Opening the Projects settings popup clears competing menus/popovers.
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.open_projects_settings_popup(
                    PanelId::Left,
                    gpui::point(px(40.0), px(30.0)),
                    window,
                    cx,
                );
                assert!(app.projects_panel.settings_popup.is_some());
                assert!(app.projects_panel.context_menu.is_none());
                assert!(!app.settings_ui.popup_open);

                // Changing preset inside keeps the popup open.
                app.apply_projects_panel_preset(ProjectsPanelPreset::Pro, cx);
                assert!(app.projects_panel.settings_popup.is_some());
                assert_eq!(
                    ProjectsPanelPreset::matching(&app.settings),
                    Some(ProjectsPanelPreset::Pro)
                );

                // Closing explicitly clears popup state.
                app.close_projects_settings_popup(cx);
                assert!(app.projects_panel.settings_popup.is_none());
            });
        });

        // Opening and then switching panel content away from Projects dismisses the popup.
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.open_projects_settings_popup(
                    PanelId::Left,
                    gpui::point(px(40.0), px(30.0)),
                    window,
                    cx,
                );
                assert!(app.projects_panel.settings_popup.is_some());
                app.handle_panel_event(PanelEvent::ClearContent(PanelId::Left), cx);
                assert!(app.projects_panel.settings_popup.is_none());
            });
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn manual_project_order_and_drag_reorder() {
        let initial = vec![
            "alpha".to_string(),
            "beta".to_string(),
            "gamma".to_string(),
            "delta".to_string(),
        ];
        // Dragging bottom project up to the top moves it before `alpha`.
        assert_eq!(
            reorder_project_keys(&initial, "delta", "alpha"),
            Some(vec![
                "delta".to_string(),
                "alpha".to_string(),
                "beta".to_string(),
                "gamma".to_string(),
            ])
        );
        // Dragging top project down onto `gamma` places it right after `gamma`.
        assert_eq!(
            reorder_project_keys(&initial, "alpha", "gamma"),
            Some(vec![
                "beta".to_string(),
                "gamma".to_string(),
                "alpha".to_string(),
                "delta".to_string(),
            ])
        );
        assert_eq!(reorder_project_keys(&initial, "beta", "beta"), None);
        assert_eq!(reorder_project_keys(&initial, "missing", "alpha"), None);

        // Manual project_order takes precedence over latest-turn timestamps.
        let saved = vec![
            sample_saved_record("s-a", "/tmp/a", "Alpha", 100),
            sample_saved_record("s-b", "/tmp/b", "Beta", 500),
            sample_saved_record("s-c", "/tmp/c", "Gamma", 300),
        ];
        let manual_order = vec!["/tmp/a".to_string(), "/tmp/c".to_string()];
        let assembled = assemble_projects_tree_with_pinned(
            vec![
                sample_project("/tmp/a", "a", false),
                sample_project("/tmp/b", "b", false),
                sample_project("/tmp/c", "c", false),
            ],
            Vec::new(),
            Vec::new(),
            saved_seeds(&saved),
            &HashSet::new(),
            &HashMap::new(),
            &[],
            &manual_order,
            "",
            false,
        );
        let keys: Vec<&str> = assembled.groups.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, vec!["/tmp/a", "/tmp/c", "/tmp/b"]);
    }

    #[gpui::test]
    fn projects_panel_virtualizes_large_project_tree_and_preserves_scroll(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::app::{AeraApp, PanelContent, PanelId, init};
        cx.update(init);

        let base = std::env::temp_dir().join(format!(
            "aera-projects-virt-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&base).expect("temp base dir");
        let mut recent = Vec::with_capacity(60);
        let mut saved = Vec::with_capacity(180);
        for i in 0..60usize {
            let p = base.join(format!("proj-{i:02}"));
            std::fs::create_dir_all(&p).expect("project dir");
            let p_str = p.to_string_lossy().to_string();
            for j in 0..3usize {
                let offset = i64::try_from(i * 10 + j).expect("small test index");
                saved.push(sample_saved_record(
                    &format!("sess-{i:02}-{j}"),
                    &p_str,
                    &format!("Session {i}-{j}"),
                    10_000 - offset,
                ));
            }
            recent.push(p_str);
        }

        let (app, mut cx) = cx
            .add_window_view(|window, cx| AeraApp::new_for_test(base.join("proj-00"), window, cx));
        let cx = &mut cx;
        cx.run_until_parked();

        app.update(cx, |app, cx| {
            app.select_panel_content(PanelId::Left, PanelContent::Projects, cx);
            app.project_popover.recent_projects = recent.clone();
            app.projects_panel.saved_sessions_loaded = true;
            app.projects_panel.saved_sessions_cache = saved;
            app.projects_panel.saved_cache_revision += 1;
            app.projects_panel.ui_revision += 1;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let total_rows = app.read_with(cx, |a, _| {
            a.projects_panel
                .tree_cache
                .as_ref()
                .map_or(0, |c| c.rows.len())
        });
        // 60 projects * (1 header + 3 agents) = 240 rows.
        assert_eq!(total_rows, 240);
        assert_eq!(
            app.read_with(cx, |a, _| a.projects_panel.tree_list_states[0].item_count()),
            240
        );

        // Top project is mounted; far-offscreen last project is NOT mounted by virtualized list.
        assert!(cx.debug_bounds("project-tree-row-0").is_some());
        assert!(cx.debug_bounds("project-tree-row-59").is_none());

        // Scroll down to row 120 and verify mid-tree project renders while top unmounts.
        app.update(cx, |app, cx| {
            app.projects_panel.tree_list_states[0].scroll_to(gpui::ListOffset {
                item_ix: 120,
                offset_in_item: px(0.0),
            });
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("project-tree-row-0").is_none());
        assert!(cx.debug_bounds("project-tree-row-30").is_some());

        // Collapsing a project below the viewport preserves the logical scroll anchor.
        let scroll_before = app.read_with(cx, |a, _| {
            a.projects_panel.tree_list_states[0]
                .logical_scroll_top()
                .item_ix
        });
        app.update(cx, |app, cx| {
            app.toggle_project_collapsed(&recent[55], cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let scroll_after = app.read_with(cx, |a, _| {
            a.projects_panel.tree_list_states[0]
                .logical_scroll_top()
                .item_ix
        });
        assert_eq!(scroll_before, scroll_after);

        let _ = std::fs::remove_dir_all(&base);
    }
}
